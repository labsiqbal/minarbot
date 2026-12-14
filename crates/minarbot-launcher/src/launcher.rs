//! The managed server process and the backup worker the launcher runs beside it.
use crate::{state::State, Result};
use minarbot_launcher::{config::Config, files::path_for, DATABASE_NAME};
use nix::{
    sys::signal::{kill, Signal},
    unistd::Pid,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt},
    process::{Child, Command},
    sync::Notify,
    task::JoinHandle,
    time::timeout,
};

pub(crate) struct Managed {
    process: Child,
    /// Last `Error: ...` line the server wrote to stderr, as its startup failure.
    failure: Rc<RefCell<Option<String>>>,
    stderr: Option<JoinHandle<()>>,
}
pub(crate) struct Launcher {
    pub(crate) config: Config,
    pub(crate) executable: PathBuf,
    pub(crate) state: RefCell<State>,
    pub(crate) child: RefCell<Option<Managed>>,
    pub(crate) busy: Cell<bool>,
    pub(crate) stopping: Cell<bool>,
    pub(crate) job: RefCell<Option<JoinHandle<()>>>,
    pub(crate) fatal: Notify,
    /// What the launcher says when it stops on `fatal`.
    pub(crate) fatal_reason: Cell<&'static str>,
}
impl Launcher {
    /// Stops the launcher from a background job that left no server running.
    pub(crate) fn fail(&self, reason: &'static str) {
        self.fatal_reason.set(reason);
        self.fatal.notify_one();
    }
    pub(crate) fn start(&self, id: &str, trial: bool) -> Result<()> {
        if self.stopping.get() {
            return Ok(());
        }
        let path = path_for(&self.config.releases, id)?;
        let binary = path.join("bin/minarbot-server");
        if !binary.is_file() {
            return Err("Release is missing bin/minarbot-server.".into());
        }
        let mut command = Command::new(&self.executable);
        command
            .arg("--run-server")
            .arg(binary)
            .arg(std::process::id().to_string());
        command
            .current_dir(path)
            .env_clear()
            .envs(&self.config.env)
            .env("MINARBOT_RELEASE_ID", id)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if trial {
            let id = self.attempt()?.id;
            command.env("MINARBOT_UPDATE_TRIAL", &id);
        }
        let mut process = command.spawn()?;
        let failure = Rc::new(RefCell::new(None));
        let stderr = process
            .stderr
            .take()
            .map(|stderr| tokio::task::spawn_local(forward_stderr(stderr, failure.clone())));
        *self.child.borrow_mut() = Some(Managed {
            process,
            failure,
            stderr,
        });
        Ok(())
    }
    pub(crate) async fn stop_child(&self) -> Result<()> {
        let child = self.child.borrow_mut().take();
        if let Some(mut child) = child {
            if child.process.try_wait()?.is_none() {
                if let Some(id) = child.process.id() {
                    match kill(Pid::from_raw(id as i32), Signal::SIGTERM) {
                        Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                match timeout(Duration::from_secs(5), child.process.wait()).await {
                    Ok(status) => {
                        status?;
                    }
                    Err(_) => child.process.kill().await?,
                }
            }
        }
        Ok(())
    }
    pub(crate) fn child_exited(&self) -> Result<bool> {
        let mut managed = self.child.borrow_mut();
        match managed.as_mut() {
            Some(child) => Ok(child.process.try_wait()?.is_some()),
            None => Ok(true),
        }
    }
    /// The last error the stopped server printed, read to the end of its stderr.
    pub(crate) async fn server_error(&self) -> Option<String> {
        let (stderr, failure) = match self.child.borrow_mut().as_mut() {
            Some(child) => (child.stderr.take(), child.failure.clone()),
            None => (None, Rc::default()),
        };
        if let Some(stderr) = stderr {
            // The pipe closes once the server has exited, so this only waits for the tail.
            let _ = timeout(Duration::from_secs(1), stderr).await;
        }
        let failure = failure.borrow().clone();
        failure
    }
    pub(crate) async fn exit_reason(&self) -> String {
        match self.server_error().await {
            Some(message) => format!("Candidate exited before becoming healthy: {message}"),
            None => "Candidate exited before becoming healthy.".into(),
        }
    }
    pub(crate) async fn worker(&self, operation: &str) -> Result<()> {
        let attempt = self.attempt()?;
        path_for(&self.config.releases, &attempt.from)?;
        let action = if operation == "snapshot" {
            "Snapshot"
        } else {
            "Snapshot restore"
        };
        self.backup(operation, &self.snapshot(&attempt.id), action)
            .await
    }
    /// The database snapshot taken before update `id`.
    pub(crate) fn snapshot(&self, id: &str) -> PathBuf {
        self.config
            .data
            .join(".updates")
            .join(id)
            .join(DATABASE_NAME)
    }
    /// Runs this executable's `--backup` mode on the live database while no server runs.
    pub(crate) async fn backup(&self, operation: &str, path: &Path, action: &str) -> Result<()> {
        let database = self.config.data.join(DATABASE_NAME);
        let mut worker = Command::new(&self.executable)
            .arg("--backup")
            .arg(operation)
            .arg(database)
            .arg(path)
            .env_clear()
            .env(
                "PATH",
                self.config
                    .env
                    .get("PATH")
                    .map(String::as_str)
                    .unwrap_or(""),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // The worker stops when this end of its standard input closes, so it never
        // outlives a launcher that is killed. Held here because waiting closes it.
        let _alive = worker.stdin.take();
        let mut stderr = worker
            .stderr
            .take()
            .ok_or("Missing backup worker stderr.")?;
        let mut diagnostic = String::new();
        let result = timeout(self.config.timeout, async {
            tokio::try_join!(worker.wait(), stderr.read_to_string(&mut diagnostic))
        })
        .await;
        let detail = match result {
            Ok(Ok((status, _))) if status.success() => return Ok(()),
            Ok(Ok((status, _))) => diagnostic
                .trim()
                .strip_prefix("[minarbot-launcher] ")
                .map_or_else(|| status.to_string(), str::to_owned),
            Ok(Err(error)) => {
                worker.kill().await?;
                error.to_string()
            }
            Err(_) => {
                worker.kill().await?;
                format!("timed out after {} ms", self.config.timeout.as_millis())
            }
        };
        Err(format!("{action} failed: {detail}").into())
    }
}
/// Copies the server's stderr to the launcher's own, so the journal keeps every line,
/// and remembers the last startup error. It reads until end of file even past invalid
/// UTF-8, because a full pipe would block the server.
async fn forward_stderr(stderr: tokio::process::ChildStderr, failure: Rc<RefCell<Option<String>>>) {
    use std::io::Write;
    let mut reader = tokio::io::BufReader::new(stderr);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
        let _ = std::io::stderr().write_all(&line);
        if let Some(message) = startup_error(&String::from_utf8_lossy(&line)) {
            *failure.borrow_mut() = Some(message);
        }
        line.clear();
    }
}
/// Reads the line Rust prints when `main` returns an error. Only the server's own
/// error message reaches the rollback reason, cut to 300 characters.
pub(crate) fn startup_error(line: &str) -> Option<String> {
    let message = line.trim_end().strip_prefix("Error: ")?;
    let message = match message.strip_prefix('"').and_then(|m| m.strip_suffix('"')) {
        Some(quoted) => quoted.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => message.to_owned(),
    };
    let message: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    (!message.is_empty()).then_some(message)
}
