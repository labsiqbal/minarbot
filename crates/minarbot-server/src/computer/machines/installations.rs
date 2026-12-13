//! The Minarbots the owner can switch to: Stable, Nightly and Preview on this
//! machine and on the online machines of its tailnet. Each one is found through
//! its public `/api/environment`, so a phone connected to one Minarbot can open
//! the others without typing an address.

use super::{
    discover::{env_at, read_ts},
    environment,
};
use crate::{files::text, AppState};
use futures_util::future::join_all;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

/// The ports Minarbot installs listen on: HTTPS Serve's default, Stable,
/// Nightly and the development preview (`cargo xtask preview`).
const PORTS: [Option<u16>; 4] = [None, Some(4317), Some(4318), Some(4327)];
/// Online tailnet machines probed at most, beside this one.
const MACHINES: usize = 12;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Installation {
    pub id: String,
    /// The machine's name.
    pub name: String,
    /// Stable, Nightly or Preview, with the port when one machine has two.
    pub label: String,
    pub version: Option<String>,
    pub origin: String,
    /// The Minarbot answering this request.
    pub current: bool,
}

/// Names an install for the owner. Nightly builds carry it in their version;
/// Stable listens on 4317 or behind HTTPS Serve's default port; any other port
/// is a preview build.
pub(super) fn label(version: Option<&str>, origin: &str) -> &'static str {
    if version.is_some_and(|version| version.contains("-nightly")) {
        return "Nightly";
    }
    match url::Url::parse(origin).ok().map(|url| url.port()) {
        Some(None | Some(4317)) => "Stable",
        _ => "Preview",
    }
}

/// Lists this Minarbot and the others it can reach, machine by machine, with
/// Stable first. Machines are probed in parallel with a short timeout, so an
/// offline one only drops out of the list.
pub(super) async fn installations(state: &AppState) -> crate::computer::Result<Value> {
    let own = environment(state)?;
    let own_id = text(&own, "id").to_owned();
    let mut found = BTreeMap::new();
    let version = own["version"].as_str().map(str::to_owned);
    let origin = text(&own, "origin").to_owned();
    found.insert(
        own_id.clone(),
        Installation {
            id: own_id.clone(),
            name: text(&own, "name").to_owned(),
            label: label(version.as_deref(), &origin).to_owned(),
            version,
            origin,
            current: true,
        },
    );
    if !state.config.harness.test_mode {
        let mut hosts = state
            .computer
            .tailscale
            .origin()
            .and_then(|origin| {
                url::Url::parse(&origin)
                    .ok()?
                    .host_str()
                    .map(str::to_ascii_lowercase)
            })
            .into_iter()
            .collect::<Vec<_>>();
        if let Some((own, peers)) = read_ts().await {
            // This machine's MagicDNS name finds its other installs even when
            // this one has no HTTPS address of its own.
            hosts.extend(own_dns(&own));
            hosts.extend(
                peers
                    .into_iter()
                    .filter(|peer| peer.online && !peer.dns.is_empty())
                    .map(|peer| peer.dns)
                    .take(MACHINES),
            );
        }
        hosts.sort();
        hosts.dedup();
        for installation in probe(&hosts).await {
            found.entry(installation.id.clone()).or_insert(installation);
        }
    }
    let mut installations = found.into_values().collect::<Vec<_>>();
    sort(&mut installations);
    tell_apart(&mut installations);
    Ok(json!({ "installations": installations }))
}

/// This machine's MagicDNS name among its Tailscale names and addresses.
fn own_dns(own: &std::collections::HashSet<String>) -> Option<String> {
    own.iter()
        .filter(|name| name.contains('.') && name.parse::<std::net::IpAddr>().is_err())
        .max_by_key(|name| name.len())
        .cloned()
}

async fn probe(hosts: &[String]) -> Vec<Installation> {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(1200))
        .build()
    else {
        return Vec::new();
    };
    let client = &client;
    let bases = hosts.iter().flat_map(|host| {
        PORTS.iter().map(move |port| match port {
            Some(port) => format!("https://{host}:{port}"),
            None => format!("https://{host}"),
        })
    });
    join_all(bases.map(|base| env_at(client, base)))
        .await
        .into_iter()
        .flatten()
        .map(|(id, name, version, origin)| Installation {
            id,
            name,
            label: label(version.as_deref(), &origin).to_owned(),
            version,
            origin,
            current: false,
        })
        .collect()
}

/// Machine by machine, by name; on each, Stable, Nightly, then Preview.
pub(super) fn sort(installations: &mut [Installation]) {
    let rank = |label: &str| match label {
        "Stable" => 0,
        "Nightly" => 1,
        _ => 2,
    };
    installations.sort_by(|a, b| {
        (a.name.to_ascii_lowercase(), rank(&a.label), &a.origin).cmp(&(
            b.name.to_ascii_lowercase(),
            rank(&b.label),
            &b.origin,
        ))
    });
}

/// Two installs of one kind on one machine, such as two previews, show their
/// ports, so the owner can tell which is which.
pub(super) fn tell_apart(installations: &mut [Installation]) {
    let key = |install: &Installation| (install.name.to_ascii_lowercase(), install.label.clone());
    let keys = installations.iter().map(key).collect::<Vec<_>>();
    for (install, own) in installations.iter_mut().zip(&keys) {
        if keys.iter().filter(|other| *other == own).count() < 2 {
            continue;
        }
        if let Some(port) = url::Url::parse(&install.origin)
            .ok()
            .and_then(|url| url.port_or_known_default())
        {
            install.label = format!("{} · {port}", install.label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(name: &str, label: &str, origin: &str) -> Installation {
        Installation {
            id: origin.to_owned(),
            name: name.to_owned(),
            label: label.to_owned(),
            version: None,
            origin: origin.to_owned(),
            current: false,
        }
    }

    #[test]
    fn installs_are_named_by_version_and_port() {
        let nuc = "https://nuc.example.ts.net";
        assert_eq!(label(Some("0.33.3"), &format!("{nuc}:4317")), "Stable");
        assert_eq!(label(Some("0.33.3"), nuc), "Stable");
        assert_eq!(
            label(Some("0.33.3-nightly.20261212.74"), &format!("{nuc}:4318")),
            "Nightly"
        );
        // A nightly build stays Nightly on any port.
        assert_eq!(
            label(Some("0.33.3-nightly.1"), &format!("{nuc}:4317")),
            "Nightly"
        );
        assert_eq!(label(Some("0.33.3"), &format!("{nuc}:4327")), "Preview");
        assert_eq!(label(None, &format!("{nuc}:4400")), "Preview");
    }

    #[test]
    fn this_machine_is_found_by_its_magicdns_name() {
        let own = [
            "nuc",
            "nuc.example.ts.net",
            "100.64.0.1",
            "fd7a:115c:a1e0::1",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect();
        assert_eq!(own_dns(&own).as_deref(), Some("nuc.example.ts.net"));
        let bare = ["nuc", "100.64.0.1"]
            .map(str::to_owned)
            .into_iter()
            .collect();
        assert_eq!(own_dns(&bare), None);
    }

    #[test]
    fn installs_group_by_machine_with_stable_first() {
        let mut list = vec![
            install("omarchy", "Stable", "https://omarchy:4317"),
            install("LINC", "Preview", "https://nuc:4327"),
            install("LINC", "Nightly", "https://nuc:4318"),
            install("LINC", "Stable", "https://nuc:4317"),
        ];
        sort(&mut list);
        let order = list
            .iter()
            .map(|install| install.origin.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                "https://nuc:4317",
                "https://nuc:4318",
                "https://nuc:4327",
                "https://omarchy:4317"
            ]
        );
    }

    #[test]
    fn two_installs_of_one_kind_show_their_ports() {
        let mut list = vec![
            install("LINC", "Stable", "https://nuc:4317"),
            install("LINC", "Preview", "https://nuc:4327"),
            install("linc", "Preview", "http://127.0.0.1:4391"),
            install("omarchy", "Preview", "https://omarchy:4327"),
        ];
        tell_apart(&mut list);
        let labels = list
            .iter()
            .map(|install| install.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["Stable", "Preview · 4327", "Preview · 4391", "Preview"]
        );
    }
}
