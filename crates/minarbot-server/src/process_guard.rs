//! Ends everything Minarbot starts for a turn when the server ends, however
//! it ends.
//!
//! Each agent engine, dev server and panel browser starts under a guard: this
//! same binary, run as `minarbot-server --process-guard <server-pid> <program>
//! <args>...`. The guard starts the program, then watches two things: the
//! program, and its own parent. When the program exits, the guard ends what
//! the program left behind and exits with its status. When the server is gone
//! (the guard's parent changes, as a killed server's children are handed to
//! another process), or the server asks with SIGTERM, the guard ends the
//! whole tree and exits.
//!
//! On Linux the guard is a child subreaper, so a process that detaches from
//! the program (a new session, a double fork) is still handed to the guard
//! when its parent exits, and the guard finds every descendant by following
//! parents. macOS has no subreaper: the guard keeps a list of the program's
//! descendants, refreshed every second, so a process that detaches and loses
//! its parent within one refresh can outlive the server there.
//!
//! The guard starts a new session, so the program has no controlling terminal
//! even when the server was started from one (a terminal, or WSL under
//! Windows). An interactive shell or a CLI that touches the terminal then
//! reads end of file instead of being stopped by SIGTTIN or SIGTTOU, which
//! would leave it and its guard stopped for good.
//!
//! A guard is never killed with SIGKILL by the server, since then it could not
//! end the tree; [`stop`] asks it with SIGTERM. Every process the guard ends
//! is matched by its start time first, so a reused process ID is left alone.

use crate::platform::{process_identity, processes};
use rustix::process::{getpid, getppid, kill_process, wait, Pid, Signal, WaitOptions};
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The argument that runs this binary as a guard.
pub(crate) const ARGUMENT: &str = "--process-guard";

/// The guard's exit status when it could not start the program.
pub(crate) const NOT_STARTED: i32 = 127;

/// How long the tree has to exit after SIGTERM before it is killed.
const GRACE: Duration = Duration::from_millis(500);

static GUARD: OnceLock<PathBuf> = OnceLock::new();

/// Starts every later [`command`] under a guard. Only the running server
/// calls this; elsewhere commands start the program directly.
pub(crate) fn enable() {
    #[cfg(target_os = "linux")]
    let path = Ok::<_, std::io::Error>(PathBuf::from("/proc/self/exe"));
    #[cfg(not(target_os = "linux"))]
    let path = std::env::current_exe();
    if let Ok(path) = path {
        let _ = GUARD.set(path);
    }
}

/// Whether commands start under a guard.
pub(crate) fn guarded() -> bool {
    GUARD.get().is_some()
}

/// A command that starts `program` under a guard when guards are enabled.
/// Arguments, environment, working directory and standard streams set on it
/// reach the program. Do not set `kill_on_drop` when [`guarded`].
pub(crate) fn command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    let Some(guard) = GUARD.get() else {
        return tokio::process::Command::new(program);
    };
    let mut command = tokio::process::Command::new(guard);
    command
        .arg(ARGUMENT)
        .arg(std::process::id().to_string())
        .arg(program.as_ref());
    command
}

/// Ends a process started with [`command`] and everything it started.
pub(crate) fn stop(child: &mut tokio::process::Child) {
    match child.id() {
        // Not yet reaped, so the ID is still this child's.
        Some(pid) if guarded() => {
            if let Some(pid) = Pid::from_raw(pid as i32) {
                let _ = kill_process(pid, Signal::TERM);
                // A stopped guard acts on SIGTERM only once it runs again.
                let _ = kill_process(pid, Signal::CONT);
            }
        }
        _ => {
            let _ = child.start_kill();
        }
    }
}

/// Runs the guard for `arguments` (the server's ID, the program and its
/// arguments) and exits with the program's status.
pub(crate) fn run(arguments: &[OsString]) -> ! {
    let parent = arguments
        .first()
        .and_then(|raw| raw.to_str()?.parse::<i32>().ok())
        .and_then(Pid::from_raw);
    let (Some(parent), Some(program)) = (parent, arguments.get(1)) else {
        eprintln!("Use {ARGUMENT} SERVER_PID PROGRAM [ARGUMENTS].");
        std::process::exit(2);
    };
    if getppid() != Some(parent) {
        std::process::exit(125);
    }
    // Fails only when the caller already made the guard a group leader.
    let _ = rustix::process::setsid();
    #[cfg(target_os = "linux")]
    let _ = rustix::process::set_child_subreaper(Some(getpid()));
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_or(1, |runtime| {
            runtime.block_on(guard(parent, program, &arguments[2..]))
        });
    std::process::exit(code)
}

async fn guard(parent: Pid, program: &OsStr, arguments: &[OsString]) -> i32 {
    use tokio::signal::unix::{signal, SignalKind};
    // Listen before the program starts, so no stop request is missed.
    let (Ok(mut term), Ok(mut interrupt), Ok(mut hangup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        return 1;
    };
    let main = match std::process::Command::new(program).args(arguments).spawn() {
        Ok(child) => child.id(),
        Err(error) => {
            eprintln!("Could not start {}: {error}", program.to_string_lossy());
            return NOT_STARTED;
        }
    };
    // The program holds the streams now; the guard keeps none open, so the
    // server sees them close when the program closes them.
    if let Ok(null) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
    {
        let _ = rustix::stdio::dup2_stdin(&null);
        let _ = rustix::stdio::dup2_stdout(&null);
        let _ = rustix::stdio::dup2_stderr(&null);
    }
    let mut tree = Tree::default();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut refreshed = Instant::now();
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = interrupt.recv() => break,
            _ = hangup.recv() => break,
            _ = tick.tick() => {
                if let Some(code) = reap(main) {
                    tree.end(None);
                    return code;
                }
                if getppid() != Some(parent) {
                    tree.end(None);
                    return 137;
                }
                if cfg!(target_os = "macos") && refreshed.elapsed() >= Duration::from_secs(1) {
                    tree.refresh();
                    refreshed = Instant::now();
                }
            }
        }
    }
    tree.end(Some(GRACE));
    143
}

/// Reaps exited children, returning the program's status once it exits.
fn reap(main: u32) -> Option<i32> {
    let mut code = None;
    while let Ok(Some((pid, status))) = wait(WaitOptions::NOHANG) {
        if pid.as_raw_nonzero().get() as u32 == main {
            code = Some(
                status
                    .exit_status()
                    .or_else(|| status.terminating_signal().map(|signal| 128 + signal))
                    .unwrap_or(1),
            );
        }
    }
    code
}

/// The guard's descendants, by process ID and start time.
#[derive(Default)]
struct Tree {
    /// Descendants seen earlier, kept on macOS where one that loses its
    /// parent is no longer found by following parents.
    known: HashMap<u32, String>,
}

impl Tree {
    fn refresh(&mut self) {
        self.known = self.current();
    }

    fn current(&self) -> HashMap<u32, String> {
        let all = processes();
        let mut found = self
            .known
            .iter()
            .filter(|(pid, start)| all.get(pid).is_some_and(|(_, now)| now == *start))
            .map(|(pid, start)| (*pid, start.clone()))
            .collect::<HashMap<_, _>>();
        let mut parents = found.keys().copied().collect::<HashSet<_>>();
        parents.insert(getpid().as_raw_nonzero().get() as u32);
        loop {
            let before = parents.len();
            for (pid, (parent, start)) in &all {
                if parents.contains(parent) && parents.insert(*pid) {
                    found.insert(*pid, start.clone());
                }
            }
            if parents.len() == before {
                return found;
            }
        }
    }

    /// Ends every descendant: with SIGTERM first when `grace` is given, then
    /// with SIGKILL, until none is left.
    fn end(&mut self, grace: Option<Duration>) {
        if let Some(grace) = grace {
            let deadline = Instant::now() + grace;
            self.signal(Signal::TERM);
            while Instant::now() < deadline && !self.current().is_empty() {
                let _ = reap(0);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        for _ in 0..250 {
            if self.signal(Signal::KILL) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            let _ = reap(0);
        }
        let _ = reap(0);
    }

    /// Sends `signal` to every descendant still running, returning how many.
    fn signal(&mut self, signal: Signal) -> usize {
        let current = self.current();
        let mut sent = 0;
        for (pid, start) in &current {
            let alive = process_identity(*pid).is_some_and(|(_, now)| now == *start);
            if let Some(target) = Pid::from_raw(*pid as i32).filter(|_| alive) {
                if kill_process(target, signal).is_ok() {
                    sent += 1;
                }
            }
        }
        self.known.extend(current);
        sent
    }
}
