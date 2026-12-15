//! `minarbot-server --agent-sandbox <engine> <args>`: the first program in a
//! Sandboxed agent's sandbox.
//!
//! It relays a loopback port to each socket the server mounted in (see
//! [`super::network`]), then runs the engine with the proxy environment and
//! its own standard streams, passes on the signals that stop it, and exits as
//! it did. The relays listen before the engine starts, so its first request
//! finds them.

use super::network::{environment, MINARBOT_PORT, MINARBOT_SOCKET, PROXY_PORT, PROXY_SOCKET};
use crate::computer::desktop_supervisor::forward;
use rustix::process::{kill_process, Pid, Signal};
use std::{os::unix::process::ExitStatusExt, path::Path};
use tokio::{
    net::TcpListener,
    process::Command,
    signal::unix::{signal, SignalKind},
};

pub(crate) const ARGUMENT: &str = "--agent-sandbox";

pub(crate) async fn run() -> crate::db::Result<()> {
    let mut args = std::env::args_os().skip(2);
    let engine = args.next().ok_or("Name the engine to run.")?;
    if ![PROXY_SOCKET, MINARBOT_SOCKET]
        .iter()
        .all(|socket| Path::new(socket).exists())
    {
        return Err("The agent sandbox supervisor runs only inside its sandbox.".into());
    }
    for (port, socket) in [(PROXY_PORT, PROXY_SOCKET), (MINARBOT_PORT, MINARBOT_SOCKET)] {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        crate::supervisor::spawn("agent sandbox relay", forward(listener, socket));
    }
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut child = Command::new(engine)
        .args(args)
        .envs(environment())
        .spawn()?;
    let pid = child
        .id()
        .and_then(|pid| Pid::from_raw(i32::try_from(pid).ok()?));
    let status = loop {
        let received = tokio::select! {
            status = child.wait() => break status?,
            _ = term.recv() => Signal::TERM,
            _ = interrupt.recv() => Signal::INT,
            _ = hangup.recv() => Signal::HUP,
        };
        if let Some(pid) = pid {
            let _ = kill_process(pid, received);
        }
    };
    std::process::exit(
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1),
    )
}
