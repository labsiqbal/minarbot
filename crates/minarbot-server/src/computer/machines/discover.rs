//! Fast network discovery for nearby Tailscale and SSH machines.

use super::{environment, machine_origin, with_db};
use crate::{
    computer::ssh,
    files::{rows, text},
    AppState,
};
use futures_util::future::join_all;
use minarbot_launcher::channel::Channel;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::HashSet, io::Read, path::Path, time::Duration};
use tokio::process::Command;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiscoveredDevice {
    pub name: String,
    pub host: String,
    pub os: Option<String>,
    pub online: bool,
    pub paired: bool,
    pub sources: Vec<&'static str>,
    pub origin: Option<String>,
    pub ssh_target: Option<String>,
    pub minarbot_detected: bool,
    pub minarbot_version: Option<String>,
    pub ssh_ready: bool,
    #[serde(skip)]
    pub ips: Vec<String>,
    #[serde(skip)]
    pub dns: Option<String>,
    #[serde(skip)]
    pub is_self: bool,
}

pub(super) struct TsPeer {
    pub name: String,
    pub dns: String,
    pub ips: Vec<String>,
    pub online: bool,
    pub os: Option<String>,
}

pub(super) struct SshHost {
    pub alias: String,
    pub aliases: Vec<String>,
    pub host: String,
    pub target: String,
}

pub(super) type TsSnap = (HashSet<String>, Vec<TsPeer>);

fn norm(s: &str) -> String {
    s.trim().trim_end_matches('.').to_ascii_lowercase()
}
fn is_loop(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

fn add_origin(keys: &mut HashSet<String>, raw: &str) {
    let n = raw.trim().trim_end_matches('/').to_ascii_lowercase();
    if !n.is_empty() && !n.ends_with(".ssh.invalid") {
        keys.insert(n);
    }
    let h = url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    if let Some(h) = h.filter(|h| !h.ends_with(".ssh.invalid")) {
        keys.insert(h);
    }
}

fn paired_keys(state: &AppState) -> crate::computer::Result<HashSet<String>> {
    let (m, r) = with_db(state, |db| {
        Ok((
            rows(db, "SELECT name,origin FROM paired_machines WHERE state='paired'", [])?,
            rows(db, "SELECT data FROM ssh_machine_routes JOIN paired_machines USING(environment_id) WHERE state='paired'", [])?,
        ))
    })?;
    let mut keys = HashSet::new();
    for x in m {
        keys.insert(text(&x, "name").trim().to_ascii_lowercase());
        add_origin(&mut keys, text(&x, "origin"));
    }
    for x in r {
        let Ok(v) = serde_json::from_str::<Value>(text(&x, "data")) else {
            continue;
        };
        keys.extend(v["target"].as_str().map(str::to_ascii_lowercase));
        for k in ["tailscale", "advertised"] {
            if let Some(o) = v[k].as_str() {
                add_origin(&mut keys, o);
            }
        }
        for ip in v["lan"].as_array().into_iter().flatten() {
            keys.extend(ip.as_str().map(str::to_ascii_lowercase));
        }
    }
    keys.remove("");
    Ok(keys)
}

pub(super) async fn discover(state: &AppState) -> crate::computer::Result<Value> {
    if state.config.harness.test_mode {
        return Ok(json!({"tailscaleAvailable":false,"sshAvailable":false,"devices":[]}));
    }
    let own_id = text(&environment(state)?, "id").to_owned();
    let local_ts = state.computer.tailscale.origin().and_then(|o| {
        url::Url::parse(&o)
            .ok()?
            .host_str()
            .map(str::to_ascii_lowercase)
    });
    let paired = paired_keys(state)?;
    let (ts, (ssh_hosts, known, has_ssh)) = tokio::join!(read_ts(), async { read_ssh() });
    let mut devices = build_candidates(ts.as_ref(), &ssh_hosts, &known, local_ts.as_deref());
    probe_https(&mut devices, &own_id, state.config.channel).await;
    probe_ssh(&mut devices, &own_id, state.config.channel).await;
    devices.retain(|d| !d.is_self);
    for d in &mut devices {
        let hit = |s: &str| paired.contains(&s.to_ascii_lowercase());
        d.paired = match &d.origin {
            Some(origin) => hit(origin),
            None => {
                d.ssh_target.as_deref().is_some_and(hit)
                    || hit(&d.host)
                    || hit(&d.name)
                    || d.ips.iter().any(|i| paired.contains(i))
            }
        };
    }
    sort_devices(&mut devices);
    let ssh_ok = has_ssh || devices.iter().any(|d| d.ssh_target.is_some());
    Ok(json!({"tailscaleAvailable": ts.is_some(), "sshAvailable": ssh_ok, "devices": devices}))
}

pub(super) async fn read_ts() -> Option<TsSnap> {
    let mut cmd = Command::new("tailscale");
    cmd.args(["status", "--json"]);
    let out = ssh::output(cmd, &[], Duration::from_secs(2)).await.ok()?;
    parse_tailscale_status(
        &serde_json::from_slice(out.status.success().then_some(&out.stdout)?).ok()?,
    )
}

fn read_ssh() -> (Vec<SshHost>, HashSet<String>, bool) {
    let Some(home) = std::env::var_os("HOME") else {
        return Default::default();
    };
    let cap = |n: &str, l: u64| -> Option<String> {
        let mut buf = Vec::new();
        std::fs::File::open(Path::new(&home).join(".ssh").join(n))
            .ok()?
            .take(l)
            .read_to_end(&mut buf)
            .ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    };
    let (cfg, kh) = (cap("config", 64 * 1024), cap("known_hosts", 512 * 1024));
    (
        cfg.as_deref().map(parse_ssh_config).unwrap_or_default(),
        kh.as_deref().map(parse_known_hosts).unwrap_or_default(),
        cfg.is_some() || kh.is_some(),
    )
}

pub(super) fn parse_tailscale_status(raw: &Value) -> Option<TsSnap> {
    if raw["BackendState"].as_str() != Some("Running") {
        return None;
    }
    let sv = |v: &Value| v.as_str().map(norm).unwrap_or_default();
    let ips_of = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(norm)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    let mut self_addrs: HashSet<String> =
        ips_of(&raw["Self"]["TailscaleIPs"]).into_iter().collect();
    let self_dns = sv(&raw["Self"]["DNSName"]);
    if !self_dns.is_empty() {
        if let Some(short) = self_dns.split('.').next().filter(|s| !s.is_empty()) {
            self_addrs.insert(short.to_owned());
        }
        self_addrs.insert(self_dns);
    }
    let self_host = sv(&raw["Self"]["HostName"]);
    let mut peers = Vec::new();
    for (_, p) in raw["Peer"].as_object().into_iter().flatten() {
        let os = sv(&p["OS"]);
        if matches!(os.as_str(), "android" | "ios") {
            continue;
        }
        let (dns, host, ips) = (
            sv(&p["DNSName"]),
            p["HostName"].as_str().unwrap_or("").trim().to_owned(),
            ips_of(&p["TailscaleIPs"]),
        );
        let self_h =
            dns.is_empty() && !self_host.is_empty() && self_host == host.to_ascii_lowercase();
        if (!dns.is_empty() && self_addrs.contains(&dns))
            || ips.iter().any(|i| self_addrs.contains(i))
            || self_h
        {
            continue;
        }
        let name = if !host.is_empty() {
            host
        } else if !dns.is_empty() {
            dns.split('.').next().unwrap_or(&dns).to_owned()
        } else if let Some(ip) = ips.first() {
            ip.clone()
        } else {
            continue;
        };
        peers.push(TsPeer {
            name,
            dns,
            ips,
            online: p["Online"].as_bool().unwrap_or(false),
            os: (!os.is_empty()).then_some(os),
        });
    }
    if !self_host.is_empty() {
        self_addrs.insert(self_host);
    }
    Some((self_addrs, peers))
}

pub(super) fn parse_ssh_config(content: &str) -> Vec<SshHost> {
    type SshBlock = (Vec<String>, Option<String>, Option<String>, Option<String>);
    let (mut out, mut cur) = (Vec::new(), None::<SshBlock>);
    let mut push = |b: Option<SshBlock>| {
        let Some((aliases, h, u, p)) = b else { return };
        let Some(alias) = aliases.first().cloned() else {
            return;
        };
        let host = h.unwrap_or_else(|| alias.clone());
        if is_loop(&host) || is_loop(&alias) {
            return;
        }
        let port = p.and_then(|v| v.parse::<u16>().ok()).unwrap_or(22);
        let t = if ssh::target(&alias).is_ok() {
            Some(alias.clone())
        } else if port == 22 {
            ssh::target(
                &u.as_deref()
                    .map_or_else(|| host.clone(), |u| format!("{u}@{host}")),
            )
            .ok()
            .map(str::to_owned)
        } else {
            None
        };
        if let Some(target) = t {
            out.push(SshHost {
                alias,
                aliases,
                host,
                target,
            });
        }
    };
    for raw in content.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some(sep) = line.find(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let (key, rest) = (
            line[..sep].to_ascii_lowercase(),
            line[sep..].trim_start_matches(|c: char| c.is_whitespace() || c == '='),
        );
        if key == "host" || key == "match" {
            push(cur.take());
            if key == "host" {
                let a = rest
                    .split_whitespace()
                    .map(|t| t.trim_matches('"'))
                    .filter(|t| !t.is_empty() && !t.contains(['*', '?', '!']) && !is_loop(t))
                    .map(str::to_owned)
                    .collect();
                cur = Some((a, None, None, None));
            }
        } else if let Some(b) = cur.as_mut() {
            let tok = rest
                .split_whitespace()
                .next()
                .map(|t| t.trim_matches('"').to_owned());
            let slot = match key.as_str() {
                "hostname" => &mut b.1,
                "user" => &mut b.2,
                "port" => &mut b.3,
                _ => continue,
            };
            if slot.is_none() {
                *slot = tok;
            }
        }
    }
    push(cur);
    out
}

pub(super) fn parse_known_hosts(content: &str) -> HashSet<String> {
    let mut hosts = HashSet::new();
    for line in content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(['#', '@', '|']))
    {
        for tok in line
            .split_whitespace()
            .next()
            .into_iter()
            .flat_map(|f| f.split(','))
        {
            let h = if let Some(r) = tok.strip_prefix('[') {
                r.split_once("]:")
                    .filter(|(_, p)| *p == "22")
                    .map_or("", |(h, _)| h)
            } else {
                tok
            };
            if !h.is_empty() {
                hosts.insert(h.to_ascii_lowercase());
            }
        }
    }
    hosts
}

pub(super) fn build_candidates(
    ts: Option<&TsSnap>,
    ssh_hosts: &[SshHost],
    known: &HashSet<String>,
    local_ts: Option<&str>,
) -> Vec<DiscoveredDevice> {
    let mut out: Vec<DiscoveredDevice> = Vec::new();
    for p in ts.into_iter().flat_map(|t| &t.1) {
        if local_ts.is_some_and(|h| !p.dns.is_empty() && p.dns == h) {
            continue;
        }
        let host = if !p.dns.is_empty() {
            p.dns.clone()
        } else {
            p.ips.first().cloned().unwrap_or_else(|| p.name.clone())
        };
        let hit = (!p.dns.is_empty() && known.contains(&p.dns))
            || known.contains(&p.name.to_ascii_lowercase())
            || p.ips.iter().any(|i| known.contains(i));
        let ssh_target = hit
            .then(|| ssh::target(if !p.dns.is_empty() { &p.dns } else { &host }).ok())
            .flatten()
            .map(str::to_owned);
        let sources = if ssh_target.is_some() {
            vec!["tailscale", "ssh"]
        } else {
            vec!["tailscale"]
        };
        out.push(DiscoveredDevice {
            name: p.name.clone(),
            host,
            os: p.os.clone(),
            online: p.online,
            sources,
            ssh_target,
            ips: p.ips.clone(),
            dns: (!p.dns.is_empty()).then(|| p.dns.clone()),
            ..Default::default()
        });
    }
    let local_short = local_ts
        .and_then(|h| h.split('.').next())
        .filter(|s| !s.is_empty());
    let is_self_name = |raw: &str| {
        let n = norm(raw);
        !n.is_empty()
            && (ts.is_some_and(|t| t.0.contains(&n))
                || local_ts == Some(n.as_str())
                || local_short == Some(n.as_str()))
    };
    for e in ssh_hosts {
        let low = e.host.to_ascii_lowercase();
        if is_self_name(&low) || e.aliases.iter().any(|a| is_self_name(a)) {
            continue;
        }
        if let Some(d) = out.iter_mut().find(|d| {
            d.host.eq_ignore_ascii_case(&e.host)
                || d.ips.contains(&low)
                || e.aliases
                    .iter()
                    .any(|a| d.name.eq_ignore_ascii_case(a) || d.host.eq_ignore_ascii_case(a))
        }) {
            if !d.sources.contains(&"ssh") {
                d.sources.push("ssh");
            }
            d.ssh_target = Some(e.target.clone());
        } else {
            out.push(DiscoveredDevice {
                name: e.alias.clone(),
                host: e.host.clone(),
                sources: vec!["ssh"],
                ssh_target: Some(e.target.clone()),
                ..Default::default()
            });
        }
    }
    out
}

/// The identity a Minarbot at `base` publishes: id, machine name, version and
/// its HTTPS origin (`base` when it names none).
pub(super) async fn env_at(
    client: &reqwest::Client,
    base: String,
) -> Option<(String, String, Option<String>, String)> {
    let r = client
        .get(format!("{base}/api/environment"))
        .send()
        .await
        .ok()?;
    if !r.status().is_success() || r.content_length().is_some_and(|n| n > 8192) {
        return None;
    }
    let val: Value =
        serde_json::from_slice(&r.bytes().await.ok().filter(|b| b.len() <= 8192)?).ok()?;
    let id = val["id"].as_str().filter(|s| !s.is_empty())?.to_owned();
    let name = val["name"].as_str().filter(|s| !s.is_empty())?.to_owned();
    let ver = val["version"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let orig = val["origin"]
        .as_str()
        .and_then(|o| machine_origin(o).ok())
        .filter(|o| o.starts_with("https://"))
        .unwrap_or(base);
    Some((id, name, ver, orig))
}

fn discovery_addresses(dns: &str, channel: Channel) -> [String; 2] {
    [
        format!("https://{dns}:{}", channel.default_port()),
        format!("https://{dns}"),
    ]
}

fn matches_channel(version: Option<&str>, channel: Channel) -> bool {
    version.is_some_and(|v| v.contains("-nightly.")) == (channel == Channel::Nightly)
}

async fn probe_https(devs: &mut [DiscoveredDevice], own_id: &str, channel: Channel) {
    let Ok(c) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(1200))
        .build()
    else {
        return;
    };
    let targets: Vec<_> = devs
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            d.online
                .then_some(())
                .and(d.dns.as_ref())
                .map(|n| (i, n.clone()))
        })
        .take(12)
        .collect();
    let futs = targets.into_iter().map(|(i, dns)| {
        let c = &c;
        async move {
            let [dedicated, shared] = discovery_addresses(&dns, channel);
            (i, tokio::join!(env_at(c, dedicated), env_at(c, shared)))
        }
    });
    for (i, (a, b)) in join_all(futs).await {
        let Some((id, _, ver, orig)) = [a, b]
            .into_iter()
            .flatten()
            .find(|(_, _, version, _)| matches_channel(version.as_deref(), channel))
        else {
            continue;
        };
        if id == own_id {
            devs[i].is_self = true;
        } else {
            (
                devs[i].minarbot_detected,
                devs[i].minarbot_version,
                devs[i].origin,
            ) = (true, ver, Some(orig));
        }
    }
}

async fn probe_ssh(devs: &mut [DiscoveredDevice], own_id: &str, channel: Channel) {
    let opts = "-T -oBatchMode=yes -oConnectTimeout=2 -oStrictHostKeyChecking=yes -oUpdateHostKeys=no -oControlMaster=no -oControlPath=none -oPermitLocalCommand=no -oForwardAgent=no -oForwardX11=no -oClearAllForwardings=yes";
    let remote = format!(
        "curl -fsS --max-time 1 http://127.0.0.1:{}/api/environment 2>/dev/null || true",
        channel.default_port()
    );
    let remote = remote.as_str();
    let ok_cand = |d: &DiscoveredDevice| {
        !d.is_self
            && !d.minarbot_detected
            && d.ssh_target.is_some()
            && (!d.sources.contains(&"tailscale") || d.online)
    };
    let targets: Vec<_> = devs
        .iter()
        .enumerate()
        .filter(|(_, d)| ok_cand(d))
        .filter_map(|(i, d)| d.ssh_target.as_ref().map(|t| (i, t.clone())))
        .take(6)
        .collect();
    let futs = targets.into_iter().map(|(i, t)| async move {
        let mut cmd = Command::new("ssh");
        cmd.args(opts.split(' '))
            .args(["--", &t, remote])
            .env("LC_ALL", "C");
        (
            i,
            ssh::output(cmd, &[], Duration::from_millis(2500))
                .await
                .ok(),
        )
    });
    for (i, out) in join_all(futs).await {
        let Some(out) = out.filter(|o| o.status.success()) else {
            continue;
        };
        (devs[i].ssh_ready, devs[i].online) = (true, true);
        let Ok(val) = serde_json::from_slice::<Value>(&out.stdout) else {
            continue;
        };
        if val["name"].as_str().is_none_or(str::is_empty)
            || !matches_channel(val["version"].as_str(), channel)
        {
            continue;
        }
        if val["id"].as_str() == Some(own_id) {
            devs[i].is_self = true;
        } else {
            (devs[i].minarbot_detected, devs[i].minarbot_version) = (
                true,
                val["version"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
    }
}

pub(super) fn sort_devices(devices: &mut [DiscoveredDevice]) {
    devices.sort_by_key(|d| {
        (
            d.paired,
            !d.minarbot_detected,
            !d.online,
            !d.ssh_ready,
            d.name.to_ascii_lowercase(),
            d.host.to_ascii_lowercase(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_prefers_the_matching_channel_over_the_shared_port() -> crate::computer::Result<()>
    {
        let nightly = Some("0.33.3-nightly.20261212.74");
        let stable = Some("0.33.3");
        assert!(matches_channel(nightly, Channel::Nightly));
        assert!(matches_channel(stable, Channel::Stable));
        assert!(!matches_channel(nightly, Channel::Stable));
        assert!(!matches_channel(stable, Channel::Nightly));
        assert!(!matches_channel(None, Channel::Nightly));
        assert_eq!(
            discovery_addresses("home", Channel::Nightly),
            ["https://home:4318", "https://home"]
        );
        assert_eq!(
            discovery_addresses("home", Channel::Stable),
            ["https://home:4317", "https://home"]
        );
        Ok(())
    }

    #[test]
    fn tailscale_status_excludes_self_and_mobile_and_trims_dns(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let raw: Value = serde_json::from_str(
            r#"{"BackendState":"Running","Self":{"HostName":"laptop","DNSName":"laptop.tailnet.ts.net.","TailscaleIPs":["100.64.0.1"]},"Peer":{"n1":{"HostName":"laptop","DNSName":"laptop.tailnet.ts.net.","TailscaleIPs":["100.64.0.1"],"Online":true,"OS":"linux"},"n2":{"HostName":"pixel","DNSName":"pixel.tailnet.ts.net.","TailscaleIPs":["100.64.0.2"],"Online":true,"OS":"android"},"n3":{"HostName":"iphone","DNSName":"iphone.tailnet.ts.net.","TailscaleIPs":["100.64.0.3"],"Online":true,"OS":"iOS"},"n4":{"HostName":"omarchy","DNSName":"omarchy.tailnet.ts.net.","TailscaleIPs":["100.64.0.4"],"Online":true,"OS":"linux"},"n5":{"HostName":"macmini","DNSName":"macmini.tailnet.ts.net.","TailscaleIPs":["100.64.0.5"],"Online":false,"OS":"macOS"}}}"#,
        )?;
        let (_, peers) = parse_tailscale_status(&raw).ok_or("missing")?;
        assert_eq!(peers.len(), 2);
        assert!(peers
            .iter()
            .any(|p| p.name == "omarchy" && p.dns == "omarchy.tailnet.ts.net" && p.online));
        assert!(peers
            .iter()
            .any(|p| p.name == "macmini" && p.os.as_deref() == Some("macos") && !p.online));
        Ok(())
    }

    #[test]
    fn ssh_config_skips_wildcards_loopback_and_match_blocks() {
        let hosts = parse_ssh_config("# c\nHost *\n User def\n Port 2222\nHost localhost 127.0.0.1 ::1\n User root\nMatch host *.int\n User x\nHost omarchy omarchy-box\n HostName 100.64.0.4\n User iqbal\nHost nuc\n HostName 192.168.1.50\n Port 2222\n");
        assert_eq!(hosts.len(), 2);
        assert_eq!(
            (&*hosts[0].alias, &*hosts[0].host, &*hosts[0].target),
            ("omarchy", "100.64.0.4", "omarchy")
        );
        assert_eq!((&*hosts[1].alias, &*hosts[1].target), ("nuc", "nuc"));
    }

    #[test]
    fn merge_deduplicates_tailscale_ssh_and_sorts_priority(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let raw: Value = serde_json::from_str(
            r#"{"BackendState":"Running","Self":{"HostName":"laptop","DNSName":"laptop.tailnet.ts.net.","TailscaleIPs":["100.64.0.1"]},"Peer":{"n1":{"HostName":"omarchy","DNSName":"omarchy.tailnet.ts.net.","TailscaleIPs":["100.64.0.4"],"Online":true,"OS":"linux"},"n2":{"HostName":"macmini","DNSName":"macmini.tailnet.ts.net.","TailscaleIPs":["100.64.0.5"],"Online":true,"OS":"macOS"}}}"#,
        )?;
        let ts = parse_tailscale_status(&raw).ok_or("missing")?;
        let ssh = parse_ssh_config(
            "Host omarchy\n HostName 100.64.0.4\nHost nuc\n HostName 192.168.1.50\n",
        );
        let known = parse_known_hosts("macmini.tailnet.ts.net ssh-ed25519 AAAA\n");
        let mut devs = build_candidates(Some(&ts), &ssh, &known, Some("laptop.tailnet.ts.net"));
        assert_eq!(devs.len(), 3);
        (
            devs[0].minarbot_detected,
            devs[1].paired,
            devs[2].ssh_ready,
            devs[2].online,
        ) = (true, true, true, true);
        sort_devices(&mut devs);
        assert_eq!(
            (&*devs[0].name, &devs[0].sources),
            ("omarchy", &vec!["tailscale", "ssh"])
        );
        assert_eq!(devs[1].name, "nuc");
        assert_eq!(
            (
                &*devs[2].name,
                devs[2].paired,
                devs[2].ssh_target.as_deref()
            ),
            ("macmini", true, Some("macmini.tailnet.ts.net"))
        );
        Ok(())
    }

    #[test]
    fn ssh_self_alias_matching_tailscale_dns_label_is_excluded(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let raw: Value = serde_json::from_str(
            r#"{"BackendState":"Running","Self":{"HostName":"LINC","DNSName":"nuc.tailcf7779.ts.net.","TailscaleIPs":["100.105.150.35"]},"Peer":{"n1":{"HostName":"omarchy","DNSName":"omarchy.tailcf7779.ts.net.","TailscaleIPs":["100.105.150.40"],"Online":true,"OS":"linux"}}}"#,
        )?;
        let ts = parse_tailscale_status(&raw).ok_or("missing")?;
        let ssh = parse_ssh_config(
            "Host nuc nuc.tailcf7779.ts.net\n  StrictHostKeyChecking accept-new\nHost omarchy\n  HostName omarchy.tailcf7779.ts.net\n",
        );
        let devs = build_candidates(
            Some(&ts),
            &ssh,
            &HashSet::new(),
            Some("nuc.tailcf7779.ts.net"),
        );
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "omarchy");
        Ok(())
    }
}
