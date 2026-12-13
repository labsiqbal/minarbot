#![forbid(unsafe_code)]
mod backup;
mod control;
mod health;
mod launcher;
mod prune;
mod runtime;
mod state;
#[cfg(test)]
mod tests;
mod trial;

use launcher::Launcher;
use minarbot_launcher::{
    config::Config,
    files::{self, *},
};
use state::{finished, valid_request_id, State};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::Notify,
    task::{JoinSet, LocalSet},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) use state::timestamp;

async fn launch(mut config: Config) -> Result<()> {
    mkdir(&config.data)?;
    mkdir(&config.releases)?;
    let _lease = lease(
        &config.data.join(".launcher-lock.sqlite"),
        "Another launcher owns this data directory.",
    )?;
    let state_path = config.data.join("update-state.json");
    let state = if state_path.exists() {
        private_file(&state_path)?;
        serde_json::from_value::<State>(json(&state_path)?)
            .map_err(|_| "Invalid launcher state.")?
    } else {
        State {
            protocol: 1,
            current: selection(&config.releases, "current")?
                .ok_or("Select an installed release with the current symlink first.")?,
            previous: None,
            receipts: BTreeMap::new(),
            last_attempt: None,
        }
    };
    if state.protocol != 1
        || !release_id(&state.current)
        || state.previous.as_ref().is_some_and(|v| !release_id(v))
        || state.last_attempt.as_ref().is_some_and(|a| {
            !valid_request_id(&a.id) || !release_id(&a.from) || !release_id(&a.target)
        })
    {
        return Err("Invalid launcher state.".into());
    }
    let socket = runtime::ControlSocket::bind(&config.data)?;
    config.env.insert(
        "MINARBOT_LAUNCHER_SOCKET".into(),
        socket.path().to_string_lossy().into_owned(),
    );
    let launcher = Rc::new(Launcher {
        config,
        executable: socket.executable()?,
        state: RefCell::new(state),
        child: RefCell::new(None),
        busy: Cell::new(false),
        stopping: Cell::new(false),
        job: RefCell::new(None),
        fatal: Notify::new(),
    });
    launcher.save()?;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let result = async {
        if launcher.state.borrow().last_attempt.as_ref().is_some_and(|a| !finished(&a.status)) {
            launcher.busy.set(true); launcher.rollback("Launcher restarted during trial.").await?; launcher.busy.set(false);
        } else {
            let current = launcher.state.borrow().current.clone(); verify(&launcher.config.releases, &current)?; select(&launcher.config.releases, "current", &current)?; launcher.start(&current, false)?;
        }
        let mut clients = JoinSet::new(); let mut tick = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = term.recv() => break,
                _ = interrupt.recv() => break,
                _ = launcher.fatal.notified() => return Err("Update rollback failed. Server remains stopped.".into()),
                accepted = socket.listener.accept() => { let (socket, _) = accepted?; clients.spawn_local(control::control(launcher.clone(), socket)); },
                Some(_) = clients.join_next(), if !clients.is_empty() => {},
                _ = tick.tick() => { if !launcher.busy.get() && launcher.child_exited()? { return Err("Managed server exited.".into()); } },
            }
        }
        Ok(())
    }.await;
    launcher.stopping.set(true);
    let stopped = launcher.stop_child().await;
    let job = launcher.job.borrow_mut().take();
    if let Some(job) = job {
        job.await?;
    }
    stopped?;
    result
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = if args.len() == 3 && args[0] == "--run-server" {
        runtime::run_server(Path::new(&args[1]), &args[2].to_string_lossy())
    } else if args.len() == 4 && args[0] == "--backup" {
        backup::run(
            &args[1].to_string_lossy(),
            Path::new(&args[2]),
            Path::new(&args[3]),
        )
        .map_err(backup::safe_error)
    } else if args.len() == 2 && args[0] == "--config" {
        match Config::load(Path::new(&args[1])) {
            Ok(config) => LocalSet::new().run_until(launch(config)).await,
            Err(error) => Err(error),
        }
    } else {
        Err("Usage: minarbot-launcher --config CONFIG.json".into())
    };
    if let Err(error) = result {
        eprintln!("[minarbot-launcher] {error}");
        std::process::exit(1);
    }
}
