//! The launcher's command-line modes besides running the service.
use crate::{
    launcher::Launcher,
    runtime::{ControlSocket, POINTER},
    state, Invocation, Result,
};
use minarbot_launcher::{config::Config, files::*};
use nix::unistd::{getuid, mkdtemp};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{sleep, timeout, Instant},
};

/// `--check RELEASE`: what the service's start needs, without touching the live install.
/// An update runs the new release's launcher this way before it commits. It loads the
/// configuration and the state file and verifies the release; it parses every argument
/// form the service and the launcher run this binary with; and it binds a control socket
/// in a private temporary directory, which it removes. It does not take the data lease,
/// bind the install's own socket, write the state file or start a server.
pub(crate) fn check(config: &Config, id: &str) -> Result<()> {
    state::load(config)?;
    verify(&config.releases, id)?;
    let path = config.path.to_string_lossy();
    let forms = |args: &[&str]| -> Vec<OsString> { args.iter().map(OsString::from).collect() };
    let config_forms = [
        (vec![], "the service's"),
        (vec!["--return"], "--return"),
        (vec!["--check", id], "--check"),
    ];
    for (rest, form) in config_forms {
        let args = forms(&[&["--config", path.as_ref()], rest.as_slice()].concat());
        let accepted = match crate::parse(&args) {
            Some(Invocation::Config(_, rest)) => crate::action(&rest).is_some(),
            _ => false,
        };
        if !accepted {
            return Err(format!("This launcher does not accept {form} arguments.").into());
        }
    }
    let server = crate::parse(&forms(&["--run-server", "minarbot-server", "1"]));
    let backups = crate::backup::OPERATIONS.iter().all(|operation| {
        matches!(
            crate::parse(&forms(&["--backup", operation, "a", "b"])),
            Some(Invocation::Backup(..))
        )
    });
    if !matches!(server, Some(Invocation::RunServer(..))) || !backups {
        return Err("This launcher does not accept its own server or backup arguments.".into());
    }
    let bound = (|| -> Result<()> {
        let directory = mkdtemp(&std::env::temp_dir().join("minarbot-check-XXXXXX"))?;
        let bound = ControlSocket::bind(&directory).and_then(|socket| Ok(socket.executable()?));
        std::fs::remove_dir_all(&directory)?;
        bound.map(drop)
    })();
    bound.map_err(|error| format!("Could not create a control socket: {error}").into())
}

/// `--return`: goes back to the previous release when the app does not open. A running
/// launcher is asked over its control socket; otherwise this process takes the data
/// lease and goes back itself, leaving the service to start the release it selected.
pub(crate) async fn go_back(config: Config) -> Result<()> {
    mkdir(&config.data)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(lease) = lease(&config.data.join(".launcher-lock.sqlite"), "busy") {
            return crate::run(config, lease, crate::Mode::Return).await;
        }
        match ask(&config).await {
            Ok(message) => {
                println!("{message}");
                return Ok(());
            }
            Err(Asked::Failed(message)) => return Err(message.into()),
            Err(Asked::Unreachable) => {
                // A launcher holds the lease but does not answer: at start-up it finishes
                // a rollback or a return before it reads its socket.
                if let Some(busy) = busy(&config) {
                    return Err(busy.into());
                }
                if Instant::now() < deadline {
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
                return Err("Another launcher owns this data directory and does not answer. Stop the Minarbot service and run this command again.".into());
            }
        }
    }
}

/// What the saved state says a launcher is busy with, if anything.
fn busy(config: &Config) -> Option<&'static str> {
    let state = state::load(config).ok()?;
    if state
        .last_attempt
        .as_ref()
        .is_some_and(|a| !state::finished(&a.status))
    {
        return Some("Minarbot is rolling back an update that did not finish. Run this command again if it does not open afterwards.");
    }
    state
        .last_return
        .as_ref()
        .is_some_and(|r| r.status == "returning")
        .then_some("Minarbot is already going back to the previous version. Check Settings > Updates when it opens.")
}

/// Goes back in this process, which holds the data lease, then stops the server.
pub(crate) async fn go_back_here(launcher: &Rc<Launcher>) -> Result<String> {
    let unfinished = launcher
        .state
        .borrow()
        .last_attempt
        .as_ref()
        .is_some_and(|a| !state::finished(&a.status));
    if unfinished {
        return Err("An update did not finish. Start Minarbot, which rolls it back, then run this command again.".into());
    }
    let resume = launcher
        .state
        .borrow()
        .last_return
        .as_ref()
        .is_some_and(|r| r.status == "returning");
    if !resume {
        launcher.prepare_return(&uuid::Uuid::new_v4().to_string(), None)?;
    }
    launcher.busy.set(true);
    let result = launcher.go_back().await;
    launcher.stopping.set(true);
    launcher.stop_child().await?;
    result?;
    let back = serde_json::to_value(&launcher.state.borrow().last_return)?;
    describe(&back)
}

enum Asked {
    Unreachable,
    Failed(String),
}

async fn ask(config: &Config) -> std::result::Result<String, Asked> {
    let socket = socket(config).ok_or(Asked::Unreachable)?;
    let id = uuid::Uuid::new_v4().to_string();
    let accepted = control(&socket, &json!({"type":"return","id":id})).await?;
    if let Some(error) = accepted["error"].as_str() {
        return Err(Asked::Failed(error.into()));
    }
    let deadline = Instant::now() + config.timeout * 3 + Duration::from_secs(30);
    while Instant::now() < deadline {
        sleep(Duration::from_millis(500)).await;
        let status = control(&socket, &json!({"type":"status"}))
            .await
            .map_err(|_| {
                Asked::Failed(
                    "The launcher stopped while going back. Run this command again.".into(),
                )
            })?;
        let back = &status["lastReturn"];
        if back["id"] == id.as_str() && back["status"] != "returning" {
            return describe(back).map_err(|e| Asked::Failed(e.to_string()));
        }
    }
    Err(Asked::Failed(
        "The launcher did not finish going back in time. Check Settings > Updates.".into(),
    ))
}

/// The control socket a running launcher named, if it is this user's private socket.
fn socket(config: &Config) -> Option<PathBuf> {
    let path = PathBuf::from(std::fs::read_to_string(config.data.join(POINTER)).ok()?);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    (metadata.file_type().is_socket()
        && metadata.uid() == getuid().as_raw()
        && metadata.mode() & 0o077 == 0)
        .then_some(path)
}

async fn control(socket: &PathBuf, request: &Value) -> std::result::Result<Value, Asked> {
    timeout(Duration::from_secs(5), async {
        let mut stream = UnixStream::connect(socket).await.ok()?;
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .ok()?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()
    })
    .await
    .ok()
    .flatten()
    .ok_or(Asked::Unreachable)
}

/// What a finished return did, for the owner.
pub(crate) fn describe(back: &Value) -> Result<String> {
    let version = back["version"].as_str().unwrap_or_default();
    match (back["status"].as_str(), back["data"].as_str()) {
        (Some("done"), Some("restored")) => Ok(format!(
            "Minarbot is back on {version}. It could not open data from the newer version, so the data from before the update was restored. The newer data is kept in {}.",
            back["setAside"].as_str().unwrap_or("the .updates folder")
        )),
        (Some("done"), _) => Ok(format!(
            "Minarbot is back on {version}. Its data was kept as it was."
        )),
        _ => Err(format!(
            "Could not go back to Minarbot {version}: {}",
            back["failure"].as_str().unwrap_or("unknown failure")
        )
        .into()),
    }
}
