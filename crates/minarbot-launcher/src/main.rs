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
const USAGE: &str = "Usage: minarbot-launcher --config CONFIG.json [--return | --check RELEASE]";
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
    } else if (2..=4).contains(&args.len()) && args[0] == "--config" {
        let rest: Vec<_> = args[2..].iter().map(|arg| arg.to_string_lossy()).collect();
        match (Config::load(Path::new(&args[1])), rest.as_slice()) {
            (Err(error), _) => Err(error),
            (Ok(config), []) => LocalSet::new().run_until(launch(config)).await,
            (Ok(config), [check, id]) if check == "--check" => cli::check(&config, id),
            (Ok(config), [back]) if back == "--return" => {
                LocalSet::new().run_until(cli::go_back(config)).await
            }
            _ => Err(USAGE.into()),
        }
    } else {
        Err(USAGE.into())
    };
    if let Err(error) = result {
        eprintln!("[minarbot-launcher] {error}");
        std::process::exit(1);
    }
}
