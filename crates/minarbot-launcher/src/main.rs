#![forbid(unsafe_code)]
mod backup;
mod cli;
mod control;
mod health;
mod launcher;
mod prune;
mod returning;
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
use state::finished;
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::Notify,
    task::{JoinSet, LocalSet},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str =
    "Usage: minarbot-launcher --config CONFIG.json [--return | --check RELEASE] | --version";
pub(crate) use state::timestamp;

pub(crate) enum Mode {
    Serve,
    Return,
}
async fn launch(config: Config) -> Result<()> {
    mkdir(&config.data)?;
    mkdir(&config.releases)?;
    let lease = lease(
        &config.data.join(".launcher-lock.sqlite"),
        "Another launcher owns this data directory.",
    )?;
    run(config, lease, Mode::Serve).await
}
pub(crate) async fn run(
    mut config: Config,
    _lease: rusqlite::Connection,
    mode: Mode,
) -> Result<()> {
    let state = state::load(&config)?;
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
        fatal_reason: Cell::new(""),
    });
    launcher.save()?;
    if let Mode::Return = mode {
        println!("{}", cli::go_back_here(&launcher).await?);
        return Ok(());
    }
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let result = async {
        let (unfinished, returning) = {
            let state = launcher.state.borrow();
            (
                state.last_attempt.as_ref().is_some_and(|a| !finished(&a.status)),
                state.last_return.as_ref().is_some_and(|r| r.status == "returning"),
            )
        };
        if unfinished {
            launcher.busy.set(true); launcher.rollback("Launcher restarted during trial.").await?; launcher.busy.set(false);
        } else if returning {
            launcher.busy.set(true); launcher.go_back().await?; launcher.busy.set(false);
        } else {
            let current = launcher.state.borrow().current.clone(); verify(&launcher.config.releases, &current)?; select(&launcher.config.releases, "current", &current)?; launcher.start(&current, false)?;
            launcher.prune();
        }
        let mut clients = JoinSet::new(); let mut tick = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = term.recv() => break,
                _ = interrupt.recv() => break,
                _ = launcher.fatal.notified() => return Err(launcher.fatal_reason.get().into()),
                accepted = socket.listener.accept() => { let (socket, _) = accepted?; clients.spawn_local(control::control(launcher.clone(), socket)); },
                Some(_) = clients.join_next(), if !clients.is_empty() => {},
                _ = tick.tick() => {
                    if !launcher.busy.get() && launcher.child_exited()? {
                        // Soon after an update, go back instead of restarting the new release.
                        let Some(elapsed) = launcher.on_probation() else { return Err("Managed server exited.".into()) };
                        if let Err(error) = launcher.return_automatically(elapsed).await {
                            return Err(format!("Managed server exited. Could not go back: {error}").into());
                        }
                    }
                },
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
/// Every way this binary is run: by the service (`--config`), by the owner (`--config`
/// with `--return`), by an older launcher before an update (`--config` with `--check`),
/// and by the launcher itself (`--run-server`, `--backup`).
pub(crate) enum Invocation {
    RunServer(PathBuf, String),
    Backup(String, PathBuf, PathBuf),
    Config(PathBuf, Vec<String>),
}
pub(crate) enum Action {
    Serve,
    Check(String),
    Return,
}
pub(crate) fn parse(args: &[OsString]) -> Option<Invocation> {
    let text = |index: usize| args[index].to_string_lossy().into_owned();
    if args.len() == 3 && args[0] == "--run-server" {
        Some(Invocation::RunServer(PathBuf::from(&args[1]), text(2)))
    } else if args.len() == 4 && args[0] == "--backup" {
        Some(Invocation::Backup(
            text(1),
            PathBuf::from(&args[2]),
            PathBuf::from(&args[3]),
        ))
    } else if (2..=4).contains(&args.len()) && args[0] == "--config" {
        Some(Invocation::Config(
            PathBuf::from(&args[1]),
            (2..args.len()).map(text).collect(),
        ))
    } else {
        None
    }
}
/// What `--config CONFIG.json` is followed by.
pub(crate) fn action(rest: &[String]) -> Option<Action> {
    match rest {
        [] => Some(Action::Serve),
        [check, id] if check == "--check" => Some(Action::Check(id.clone())),
        [back] if back == "--return" => Some(Action::Return),
        _ => None,
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("{}", minarbot_launcher::about::current("minarbot-launcher"));
        return;
    }
    let result = match parse(&args) {
        Some(Invocation::RunServer(binary, parent)) => runtime::run_server(&binary, &parent),
        Some(Invocation::Backup(operation, database, path)) => {
            backup::follow_launcher();
            backup::run(&operation, &database, &path).map_err(backup::safe_error)
        }
        Some(Invocation::Config(path, rest)) => match (Config::load(&path), action(&rest)) {
            (Err(error), _) => Err(error),
            (Ok(config), Some(Action::Serve)) => LocalSet::new().run_until(launch(config)).await,
            (Ok(config), Some(Action::Check(id))) => cli::check(&config, &id),
            (Ok(config), Some(Action::Return)) => {
                LocalSet::new().run_until(cli::go_back(config)).await
            }
            (Ok(_), None) => Err(USAGE.into()),
        },
        None => Err(USAGE.into()),
    };
    if let Err(error) = result {
        eprintln!("[minarbot-launcher] {error}");
        std::process::exit(1);
    }
}
