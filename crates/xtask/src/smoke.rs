use super::*;
use axum::{
    body::Body,
    extract::State,
    http::{header::CONTENT_TYPE, Request, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use minarbot_launcher::channel::Channel;
use nix::{
    sys::signal::{kill, Signal},
    unistd::Pid,
};
use reqwest::blocking::Client;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    process::Stdio,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use uuid::Uuid;

/// One signed release the fixture feed offers.
struct Release {
    id: String,
    version: String,
    archive: Vec<u8>,
    archive_url: String,
    manifest: String,
    signature: String,
}

struct Fixture {
    channel: Channel,
    manifest_url: String,
    signature_url: String,
    /// The release the feed offers now, then the one a later run updates to.
    releases: [Release; 2],
    offered: AtomicU8,
    mode: AtomicU8,
}

impl Fixture {
    fn offered(&self) -> &Release {
        &self.releases[usize::from(self.offered.load(Ordering::Relaxed) == 1)]
    }
}

async fn respond(State(fixture): State<Arc<Fixture>>, request: Request<Body>) -> Response {
    let mode = fixture.mode.load(Ordering::Relaxed);
    let release = fixture.offered();
    let (status, body) = match request.uri().path() {
        path if path == fixture.manifest_url => (200, release.manifest.clone().into_bytes()),
        path if path == fixture.signature_url && mode == 1 => {
            (200, STANDARD.encode([0; 64]).into_bytes())
        }
        path if path == fixture.signature_url => (200, release.signature.clone().into_bytes()),
        path if path == release.archive_url && mode == 2 => (200, vec![0; release.archive.len()]),
        path if path == release.archive_url => (200, release.archive.clone()),
        _ => (404, Vec::new()),
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

struct Service {
    home: PathBuf,
    channel: Channel,
    launch_target: Option<String>,
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(target) = &self.launch_target {
            let _ = Command::new("launchctl")
                .env("HOME", &self.home)
                .args(["bootout", target])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            return;
        }
        let pid = fs::read_to_string(self.home.join("launcher.pid"))
            .ok()
            .and_then(|pid| pid.trim().parse::<i32>().ok())
            .filter(|pid| *pid > 0);
        if let Some(pid) = pid {
            let expected = self
                .home
                .join(self.channel.data_subdir())
                .join("releases/current/bin/minarbot-launcher");
            let path = format!("/proc/{pid}/cmdline");
            if fs::read_to_string(&path).is_ok_and(|args| {
                args.split('\0')
                    .next()
                    .is_some_and(|program| Path::new(program) == expected)
            }) {
                let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
                for _ in 0..30 {
                    if fs::read_to_string(&path).map_or(true, |args| args.is_empty()) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

fn request(client: &Client, origin: &str, path: &str, body: Option<Value>) -> Result<Value> {
    let url = format!("{origin}{path}");
    let request = match body {
        Some(body) => client.post(url).header("Origin", origin).json(&body),
        None => client.get(url),
    };
    let response = request.send()?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        return Err(format!("{path}: HTTP {status}: {body}").into());
    }
    Ok(response.json()?)
}

pub fn command(root: &Path, args: &[String]) -> Result<()> {
    if args.len() > 1 {
        return Err("Usage: cargo xtask install-smoke [binary-dir]".into());
    }
    let binaries = args
        .first()
        .map_or_else(|| root.join("target/debug"), PathBuf::from);
    let scratch = scratch("minarbot-install-")?;
    let scratch = scratch.path();
    let codex = fs::canonicalize(binaries.join("fake-codex"))
        .map_err(|_| "Missing fake-codex beside the server: build minarbot-testkit first")?;
    let app = root.join("app");
    let version = release::version(&app)?;
    crate::leptos::require_build(&app)?;
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| "Cannot generate smoke-test Ed25519 key")?;
    let key =
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "Invalid smoke-test Ed25519 key")?;
    let public_key = STANDARD.encode(key.public_key().as_ref());
    let script = release::pattern(r"(?m)^PUBLIC_KEY = '.*'$");
    let original = fs::read_to_string(root.join("scripts/install.sh"))?;
    if !script.is_match(&original) {
        return Err("Installer is missing its release public key".into());
    }
    let installer = scratch.join("install.sh");
    fs::write(
        &installer,
        script
            .replace(&original, format!("PUBLIC_KEY = '{public_key}'"))
            .as_bytes(),
    )?;
    let channel = Channel::from_env()?;
    let feed = channel.github_release_path();
    let stage = |version: &str, commit: &str| {
        signed_release(&app, &binaries, scratch, &key, channel, version, commit)
    };
    let fixture = Arc::new(Fixture {
        channel,
        manifest_url: format!("/{feed}/{}", channel.manifest_name()),
        signature_url: format!("/{feed}/{}", channel.signature_name()),
        releases: [
            stage(&version, "1234567890abcdef1234567890abcdef12345678")?,
            stage(
                &following(&version)?,
                "abcdef1234567890abcdef1234567890abcdef12",
            )?,
        ],
        offered: AtomicU8::new(0),
        mode: AtomicU8::new(0),
    });
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let base = format!("http://{}", listener.local_addr()?);
    let router = Router::new().fallback(respond).with_state(fixture.clone());
    let (shutdown, stop) = tokio::sync::oneshot::channel::<()>();
    let server = thread::spawn(move || -> std::io::Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                axum::serve(listener, router)
                    .with_graceful_shutdown(async {
                        let _ = stop.await;
                    })
                    .await
            })
    });
    let result = exercise(root, scratch, &installer, &base, &fixture, &codex);
    let _ = shutdown.send(());
    server
        .join()
        .map_err(|_| "Installer fixture HTTP server panicked")??;
    result
}

/// A patch release after `version`, which the installer must take as newer.
fn following(version: &str) -> Result<String> {
    let core = version.split('-').next().unwrap_or(version);
    let (head, patch) = core.rsplit_once('.').ok_or("Invalid app version")?;
    Ok(format!("{head}.{}", patch.parse::<u64>()? + 1))
}

/// Stages this build as release `version` and signs its feed manifest with `key`.
fn signed_release(
    app: &Path,
    binaries: &Path,
    scratch: &Path,
    key: &Ed25519KeyPair,
    channel: Channel,
    version: &str,
    commit: &str,
) -> Result<Release> {
    let stage = scratch.join(format!("content-{version}"));
    fs::create_dir_all(stage.join("bin"))?;
    for name in ["minarbot-server", "minarbot-launcher"] {
        copy(&binaries.join(name), &stage.join("bin").join(name))?;
    }
    release::stage_runtime(app, &stage)?;
    let package = stage.join("package.json");
    let mut stamped = files::json(&package)?;
    stamped["version"] = json!(version);
    durable(&package, &serde_json::to_vec_pretty(&stamped)?, 0o644)?;
    let id = format!("{version}-{}", &commit[..8]);
    fs::write(
        stage.join("release.json"),
        serde_json::to_vec(&json!({"id": id, "version": version, "commit": commit,
            "notes": "Smoke release.", "created": "2026-12-01T09:00:00.000Z",
            "files": files::manifest(&stage)?}))?,
    )?;
    let name = format!(
        "minarbot-{version}-{}-{}.tar.gz",
        env::consts::OS,
        env::consts::ARCH
    );
    let archive_file = scratch.join(&name);
    archive(&stage, &archive_file)?;
    let archive = fs::read(&archive_file)?;
    let manifest = json!({"id": id, "version": version, "commit": commit, "assets": { &name: {"sha256": sha256(&archive_file)?, "size": archive.len() }}}).to_string();
    Ok(Release {
        signature: STANDARD.encode(key.sign(manifest.as_bytes()).as_ref()),
        archive_url: format!("/download/{}/{name}", channel.github_archive_tag(version)),
        id,
        version: version.to_owned(),
        archive,
        manifest,
    })
}

fn exercise(
    root: &Path,
    scratch: &Path,
    installer: &Path,
    base: &str,
    fixture: &Fixture,
    codex: &Path,
) -> Result<()> {
    let Release { id, version, .. } = &fixture.releases[0];
    let mac = cfg!(target_os = "macos");
    let channel = fixture.channel;
    let launch_target = if mac {
        let user = output(Command::new("id").arg("-u"))?;
        let mut domain = format!("gui/{}", user.trim());
        if output(Command::new("launchctl").args(["print", &domain])).is_err() {
            domain = format!("user/{}", user.trim());
        }
        let label = match channel {
            Channel::Stable => "com.minarbot.server",
            Channel::Nightly => "com.minarbot.server.nightly",
        };
        let target = format!("{domain}/{label}");
        if output(Command::new("launchctl").args(["print", &target])).is_ok() {
            return Err("Smoke test requires an unused Minarbot launchd label.".into());
        }
        Some(target)
    } else {
        None
    };
    let bin = scratch.join("path");
    files::mkdir(&bin)?;
    durable(
        &bin.join(if mac { "open" } else { "xdg-open" }),
        b"#!/bin/sh\nprintf '%s\\n' \"$1\" > \"$HOME/opened-url\"\n",
        0o700,
    )?;
    let systemctl = format!(
        r#"#!/bin/sh
set -eu
start() {{
  nohup "$HOME/{data}/releases/current/bin/minarbot-launcher" --config "$HOME/{config}/launcher.json" >>"$HOME/server.log" 2>&1 </dev/null &
  echo "$!" > "$HOME/launcher.pid"
}}
case "$*" in
  '--user daemon-reload') ;;
  '--user enable --now {unit}')
    test -s "$HOME/.config/systemd/user/{unit}"
    [ -f "$HOME/launcher.pid" ] || start ;;
  '--user restart {unit}')
    pid=$(cat "$HOME/launcher.pid")
    kill "$pid"
    while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done
    start ;;
  *) exit 1 ;;
esac
"#,
        unit = channel.systemd_unit(),
        data = channel.data_subdir(),
        config = channel.config_subdir()
    );
    durable(&bin.join("systemctl"), systemctl.as_bytes(), 0o700)?;
    // Records each call; lingering is refused while `linger-denied` exists.
    durable(
        &bin.join("loginctl"),
        br#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/loginctl.log"
case "$1" in
  show-user) if [ -f "$HOME/lingering" ]; then echo yes; else echo no; fi ;;
  --no-ask-password) [ ! -f "$HOME/linger-denied" ] && : > "$HOME/lingering" ;;
  *) exit 1 ;;
esac
"#,
        0o700,
    )?;
    let path = env::join_paths(
        std::iter::once(bin).chain(
            env::var_os("PATH")
                .as_deref()
                .into_iter()
                .flat_map(env::split_paths),
        ),
    )?;
    let home = scratch.join("home");
    let service = Service {
        home: home.clone(),
        channel,
        launch_target,
    };
    let config = home.join(channel.config_subdir());
    files::mkdir(&config)?;
    let env_file = config.join("launcher.env");
    let config_file = config.join("launcher.json");
    let current = home.join(channel.data_subdir()).join("releases/current");
    let port = gates::free_port()?;
    let launch = |home: &Path, port: u16| {
        let mut command = Command::new("sh");
        command
            .env_clear()
            .env("PATH", &path)
            .env("HOME", home)
            .env("MINARBOT_RELEASE_BASE", base)
            .arg(installer)
            .args(["--channel", channel.as_str(), "--port", &port.to_string()]);
        command
    };
    for (mode, expected) in [
        (1, "Invalid GitHub release signature"),
        (2, "SHA-256 mismatch"),
    ] {
        fixture.mode.store(mode, Ordering::Relaxed);
        let result = launch(&home, port).output()?;
        if result.status.success()
            || !String::from_utf8_lossy(&result.stderr).contains(expected)
            || config_file.exists()
            || current.exists()
        {
            return Err(format!(
                "Installer did not reject invalid release ({expected}): {}",
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
    }
    fixture.mode.store(0, Ordering::Relaxed);
    let environment = "MINARBOT_SMOKE_CONFIG=private\n";
    durable(&env_file, environment.as_bytes(), 0o600)?;
    let linger_denied = home.join("linger-denied");
    durable(&linger_denied, b"", 0o600)?;
    let stdout = output(&mut launch(&home, port))?;
    if !stdout.contains("is ready at") {
        return Err("Installer did not report readiness".into());
    }
    let hint = "run: sudo loginctl enable-linger";
    if !mac && stdout.matches(hint).count() != 1 {
        return Err(format!(
            "Installer did not say once how to keep Minarbot running after logout: {stdout}"
        )
        .into());
    }
    fs::remove_file(&linger_denied)?;
    let origin = format!("http://127.0.0.1:{port}");
    let opened = home.join("opened-url");
    for _ in 0..30 {
        if opened.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if fs::read_to_string(&opened)?.trim() != origin
        || fs::read_link(&current)? != Path::new(id)
        || files::json(&config_file)?["channel"] != channel.as_str()
        || fs::metadata(&config_file)?.permissions().mode() & 0o777 != 0o600
        || fs::read_to_string(&env_file)? != environment
    {
        return Err(
            "Installer did not retain private config, select the release and open the origin"
                .into(),
        );
    }
    if !mac {
        let mut expected = fs::read_to_string(root.join("scripts/minarbot.service"))?;
        if channel == Channel::Nightly {
            expected = expected
                .replace("Minarbot Rust", "Minarbot Nightly Rust")
                .replace("/minarbot/", "/minarbot-nightly/");
        }
        let unit = home
            .join(".config/systemd/user")
            .join(channel.systemd_unit());
        if fs::read_to_string(unit)? != expected {
            return Err("Installer wrote a different systemd unit".into());
        }
    }
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    if request(&client, &origin, "/api/environment", None)?["version"] != version.as_str() {
        return Err("Installed version mismatch".into());
    }
    let html = client.get(&origin).send()?.error_for_status()?.text()?;
    if !html.contains("id=\"leptos-root\"") {
        return Err("Installed UI did not select Leptos by default".into());
    }
    let legacy_query = client
        .get(format!("{origin}/?ui=react"))
        .send()?
        .error_for_status()?
        .text()?;
    if !legacy_query.contains("id=\"leptos-root\"") {
        return Err("Installed UI did not ignore the retired query override".into());
    }
    served::command(std::slice::from_ref(&origin))?;
    // Turns run through a provider CLI (#87). The kit's fake Codex is signed
    // in when its home holds auth.json and replies "finished".
    let codex_home = scratch.join("codex-home");
    files::mkdir(&codex_home)?;
    durable(&codex_home.join("auth.json"), b"{}", 0o600)?;
    request(
        &client,
        &origin,
        "/api/provider-instances",
        Some(
            json!({"id": Uuid::new_v4(), "instanceId": "smoke-codex", "kind": "codex",
            "displayName": "Smoke Codex", "enabled": true, "binaryPath": codex,
            "homePath": codex_home}),
        ),
    )?;
    let agent = Uuid::new_v4();
    let turn = Uuid::new_v4().to_string();
    let turns = format!("/api/agents/{agent}/turns");
    request(
        &client,
        &origin,
        "/api/agents",
        Some(
            json!({"id": agent, "name": "Smoke", "instructions": "Answer.", "model": "fixture", "providerInstance": "smoke-codex"}),
        ),
    )?;
    if mac {
        let result = request(
            &client,
            &origin,
            &format!("/api/agents/{agent}/computer"),
            None,
        )?;
        if result["available"] != false
            || result["reason"] != "Computer is unavailable on this platform."
        {
            return Err("Installed macOS runtime should report Computer unavailable".into());
        }
    }
    request(
        &client,
        &origin,
        &turns,
        Some(json!({"id": turn, "text": "Reply."})),
    )?;
    let mut ready = false;
    let mut last = Value::Null;
    for _ in 0..300 {
        let rows = request(&client, &origin, &turns, None)?;
        if let Some(row) = rows
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == turn))
        {
            if row["status"] == "failed" {
                return Err(format!("Installed provider turn failed: {}", row["error"]).into());
            }
            last = row.clone();
            if row["status"] == "done" {
                ready = row["reply"] == "finished";
                break;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !ready {
        return Err(
            format!("Installed provider turn did not return the fixture reply: {last}").into(),
        );
    }
    let rerun = output(&mut launch(&home, port))?;
    let lingered = |calls: usize| -> Result<()> {
        let log = fs::read_to_string(home.join("loginctl.log"))?;
        if log.matches("enable-linger").count() != calls {
            return Err(
                format!("Installer asked to linger other than {calls} times: {log}").into(),
            );
        }
        Ok(())
    };
    if !mac {
        lingered(2)?;
        if rerun.contains(hint) {
            return Err("Installer printed how to linger although lingering worked".into());
        }
    }
    updates_in_place(&client, &home, &origin, fixture, agent, || {
        output(&mut launch(&home, port))
    })?;
    if !mac {
        lingered(2)?;
        let response = request(
            &client,
            &origin,
            "/api/install/tokens",
            Some(json!({"id": Uuid::new_v4()})),
        )?;
        let token = response["token"]
            .as_str()
            .ok_or("Missing smoke-test pairing token")?;
        let peer = Service {
            home: scratch.join("peer"),
            channel,
            launch_target: None,
        };
        files::mkdir(&peer.home)?;
        let port = gates::free_port()?;
        output(launch(&peer.home, port).args([
            "--no-open",
            "--source",
            &origin,
            "--token",
            token,
        ]))?;
        let peer_origin = format!("http://127.0.0.1:{port}");
        for (local, other) in [(&origin, &peer_origin), (&peer_origin, &origin)] {
            let response = request(&client, local, "/api/machines", None)?;
            if !response["machines"].as_array().is_some_and(|machines| {
                machines.iter().any(|machine| {
                    machine["origin"] == *other && machine["pairingState"] == "paired"
                })
            }) {
                return Err("Installer peer did not pair on both machines".into());
            }
        }
    }
    drop(service);
    println!("Installer smoke passed for {}: signature, digest, private config, service, UI, fake provider turn, rerun, update in place{}",
        channel.as_str(), if mac { "." } else { ", lingering, pairing." });
    Ok(())
}

/// Running the installer again when a newer release is out updates the running
/// install through its launcher and keeps its data, port, channel, settings and
/// service.
fn updates_in_place(
    client: &Client,
    home: &Path,
    origin: &str,
    fixture: &Fixture,
    agent: Uuid,
    rerun: impl FnOnce() -> Result<String>,
) -> Result<()> {
    let channel = fixture.channel;
    let config = home.join(channel.config_subdir());
    let kept = |name: &str| fs::read(config.join(name));
    let unit = home
        .join(".config/systemd/user")
        .join(channel.systemd_unit());
    let before = (
        kept("launcher.json")?,
        kept("launcher.env")?,
        fs::read(&unit).ok(),
    );
    let (old, new) = (&fixture.releases[0], &fixture.releases[1]);
    fixture.offered.store(1, Ordering::Relaxed);
    let stdout = rerun()?;
    let data = home.join(channel.data_subdir());
    let state = files::json(&data.join("data/update-state.json"))?;
    let agents = request(client, origin, "/api/agents", None)?.to_string();
    if !stdout.contains(&format!("Minarbot {} is ready at {origin}", new.id))
        || request(client, origin, "/api/environment", None)?["version"] != new.version
        || state["current"] != new.id
        || state["previous"] != old.id
        || fs::read_link(data.join("releases/current"))? != Path::new(&new.id)
        || (
            kept("launcher.json")?,
            kept("launcher.env")?,
            fs::read(&unit).ok(),
        ) != before
        || !agents.contains(&agent.to_string())
    {
        return Err(format!(
            "Installer did not update {} to {} in place: {stdout}\nlauncher state: {state}",
            old.id, new.id
        )
        .into());
    }
    Ok(())
}
