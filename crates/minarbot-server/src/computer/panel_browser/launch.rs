//! Starts an agent's Browser panel Chrome: headless, with a fresh profile that
//! is deleted when it stops, and behind a proxy that reaches only the public web
//! and the agent's own dev servers.

use super::super::{
    browser_preview::find_browser,
    desktop_supervisor::{
        browser::Browser, capture_diagnostics, cdp::Connection, sandbox_failure, Diagnostics,
    },
    error,
    proxy::{self, Policy},
    Result,
};
use crate::AppState;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, sync::watch};

const START_TIMEOUT: Duration = Duration::from_secs(20);

/// The Chrome process and its profile folder, both gone when this drops.
pub(super) struct Chrome {
    child: tokio::process::Child,
    profile: PathBuf,
}

impl Chrome {
    pub(super) fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = fs::remove_dir_all(&self.profile);
    }
}

/// Stops the agent browser's proxy when dropped.
pub(super) struct Proxy(watch::Sender<bool>);

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

fn profile() -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "minarbot-agent-browser-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    Ok(path)
}

fn spawn(
    binary: &str,
    profile: &Path,
    proxy: u16,
    no_sandbox: bool,
) -> std::io::Result<(Chrome, Connection, Diagnostics)> {
    let mut command = Command::new("/bin/sh");
    let connection = Connection::configure(&mut command, binary)?;
    command
        .args([
            "--headless=new",
            &format!("--user-data-dir={}", profile.display()),
            "--window-size=1280,800",
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--disable-features=Signin,MediaRouter",
            "--mute-audio",
            &format!("--proxy-server=http://127.0.0.1:{proxy}"),
            "--proxy-bypass-list=<-loopback>",
            "--disable-quic",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ])
        .args(no_sandbox.then_some("--no-sandbox"))
        .arg("about:blank")
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let diagnostics = capture_diagnostics(child.stderr.take().ok_or(std::io::ErrorKind::Other)?);
    Ok((
        Chrome {
            child,
            profile: profile.to_path_buf(),
        },
        connection,
        diagnostics,
    ))
}

pub(super) async fn launch(state: &AppState, agent: &str) -> Result<(Chrome, Proxy, Browser)> {
    let binary = find_browser()
        .and_then(|path| path.to_str().map(str::to_owned))
        .ok_or_else(|| {
            error(
                503,
                "Chromium or Google Chrome is not installed on this host.",
            )
        })?;
    let unavailable = || error(503, "The Browser panel could not start Chrome.");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| unavailable())?;
    let port = listener.local_addr().map_err(|_| unavailable())?.port();
    let servers = state.turns.dev_servers.clone();
    let owner = agent.to_owned();
    let policy = Policy {
        fixture: state
            .config
            .computer
            .desktop
            .as_ref()
            .and_then(|desktop| desktop.test_only_proxy_target.clone()),
        loopback: Some(Arc::new(move |port| servers.ports(&owner).contains(&port))),
    };
    let (stop, stopped) = watch::channel(false);
    proxy::serve_tcp(listener, policy, stopped);
    let proxy = Proxy(stop);
    let sandbox_choices: &[bool] = if rustix::process::geteuid().is_root() {
        &[true]
    } else {
        &[false, true]
    };
    for &no_sandbox in sandbox_choices {
        let Ok(profile) = profile() else {
            continue;
        };
        let (chrome, mut connection, diagnostics) = match spawn(&binary, &profile, port, no_sandbox)
        {
            Ok(started) => started,
            Err(_) => {
                let _ = fs::remove_dir_all(&profile);
                continue;
            }
        };
        let tabs = profile.join("minarbot-tabs.json");
        // A cold Chrome can take longer to answer than any command's own
        // deadline, so the start bounds its first reply. A sandbox that cannot
        // start leaves Chrome running without a page, so it ends the wait.
        let started = tokio::time::timeout(START_TIMEOUT, async {
            connection.ready(START_TIMEOUT).await?;
            Browser::start(connection, tabs).await
        });
        let unsandboxable = async {
            while !diagnostics
                .lock()
                .is_ok_and(|bytes| sandbox_failure(&bytes))
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            started = started => if let Ok(Ok(engine)) = started {
                return Ok((chrome, proxy, engine));
            },
            () = unsandboxable, if !no_sandbox => {}
        }
    }
    Err(unavailable())
}
