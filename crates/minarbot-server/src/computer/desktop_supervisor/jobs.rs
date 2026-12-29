//! Shell commands inside a Computer in development mode. Each runs in its own process group,
//! may outlast the request that started it, and keeps a bounded output.

use super::Result;
use crate::sync::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::Notify,
    time::{sleep, timeout, Instant},
};

const RUNNING: usize = 8;
const KEPT: usize = 32;
const HEAD: usize = 16 * 1024;
const TAIL: usize = 48 * 1024;
/// Output a finished command's own background processes may still add.
const DRAIN: Duration = Duration::from_millis(300);
/// Tools the agent installs in its home come first.
const PATH: &str = "/home/desktop/.local/bin:/home/desktop/.cargo/bin:/home/desktop/.npm-global/bin:/home/desktop/micromamba/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

#[derive(Serialize, Deserialize)]
pub(crate) struct Start {
    pub command: String,
    pub cwd: String,
    pub seconds: u64,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Running,
    Done,
    Stopped,
    TimedOut,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Report {
    pub job: u64,
    pub state: State,
    pub exit: Option<i32>,
    pub seconds: u64,
    pub output: String,
    pub omitted: u64,
}

/// The first and the last part of everything a command printed.
#[derive(Default)]
struct Output {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    omitted: u64,
}
impl Output {
    fn push(&mut self, bytes: &[u8]) {
        let (head, rest) = bytes.split_at(bytes.len().min(HEAD - self.head.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(TAIL);
        self.tail.drain(..excess);
        self.omitted += excess as u64;
    }
    fn text(&self) -> String {
        let tail = self.tail.iter().copied().collect::<Vec<_>>();
        if self.omitted == 0 {
            return String::from_utf8_lossy(&[self.head.as_slice(), &tail].concat()).into_owned();
        }
        format!(
            "{}\n[{} bytes omitted]\n{}",
            String::from_utf8_lossy(&self.head),
            self.omitted,
            String::from_utf8_lossy(&tail)
        )
    }
}

struct Job {
    started: Instant,
    ended: Mutex<Option<(State, Option<i32>, u64)>>,
    output: Mutex<Output>,
    stop: Notify,
}

#[derive(Default)]
pub(super) struct Jobs {
    last: u64,
    jobs: BTreeMap<u64, Arc<Job>>,
}

impl Jobs {
    pub fn active(&self) -> usize {
        self.jobs
            .values()
            .filter(|job| job.ended.lock().is_none())
            .count()
    }

    /// `command` is a cleared `bash` with the desktop's environment.
    pub fn start(&mut self, mut command: Command, start: &Start) -> Result<u64> {
        if self.active() >= RUNNING {
            return Err("Too many commands are running. Stop one first.".into());
        }
        while self.jobs.len() >= KEPT {
            let finished = self
                .jobs
                .iter()
                .find(|(_, job)| job.ended.lock().is_some())
                .map(|(id, _)| *id);
            let Some(finished) = finished else { break };
            self.jobs.remove(&finished);
        }
        let cwd = std::path::Path::new(super::HOME).join(&start.cwd);
        if !cwd.is_dir() {
            return Err("The working directory does not exist in this Computer.".into());
        }
        let (reader, writer) = std::io::pipe()?;
        let mut output = tokio::net::unix::pipe::Receiver::from_owned_fd(reader.into())?;
        let mut child = command
            .args(["-c", &start.command])
            .current_dir(cwd)
            .env("PATH", PATH)
            .env("TERM", "dumb")
            .stdout(Stdio::from(writer.try_clone()?))
            .stderr(Stdio::from(writer))
            .spawn()?;
        // The command holds the pipe's write ends; reading ends with them.
        drop(command);
        let job = Arc::new(Job {
            started: Instant::now(),
            ended: Mutex::new(None),
            output: Mutex::default(),
            stop: Notify::new(),
        });
        let reading = job.clone();
        let mut read = crate::supervisor::spawn("Computer command", async move {
            let mut chunk = [0; 8192];
            while let Ok(size @ 1..) = output.read(&mut chunk).await {
                reading.output.lock().push(&chunk[..size]);
            }
        });
        let running = job.clone();
        let limit = Duration::from_secs(start.seconds);
        crate::supervisor::spawn("Computer command", async move {
            let ended = tokio::select! {
                status = child.wait() => {
                    use std::os::unix::process::ExitStatusExt;
                    let code = status.ok().and_then(|status| {
                        status.code().or_else(|| status.signal().map(|signal| 128 + signal))
                    });
                    (State::Done, code)
                }
                () = running.stop.notified() => { end(&mut child).await; (State::Stopped, None) }
                () = sleep(limit) => { end(&mut child).await; (State::TimedOut, None) }
            };
            let _ = timeout(DRAIN, &mut read).await;
            let seconds = running.started.elapsed().as_secs();
            *running.ended.lock() = Some((ended.0, ended.1, seconds));
        });
        self.last += 1;
        self.jobs.insert(self.last, job);
        Ok(self.last)
    }

    pub fn report(&self, id: u64, output: bool) -> Result<Report> {
        let job = self.jobs.get(&id).ok_or("This command is not known.")?;
        let ended = *job.ended.lock();
        let (state, exit, seconds) =
            ended.unwrap_or((State::Running, None, job.started.elapsed().as_secs()));
        let kept = job.output.lock();
        Ok(Report {
            job: id,
            state,
            exit,
            seconds,
            output: if output { kept.text() } else { String::new() },
            omitted: kept.omitted,
        })
    }

    pub fn stop(&self, id: u64) -> Result<Report> {
        let job = self.jobs.get(&id).ok_or("This command is not known.")?;
        job.stop.notify_one();
        self.report(id, false)
    }
}

async fn end(child: &mut Child) {
    super::signal_group(child, rustix::process::Signal::TERM);
    if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        super::signal_group(child, rustix::process::Signal::KILL);
        let _ = child.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash() -> Command {
        let mut command = Command::new("bash");
        command.stdin(Stdio::null()).kill_on_drop(true);
        std::os::unix::process::CommandExt::process_group(command.as_std_mut(), 0);
        command
    }
    fn start(command: &str, seconds: u64) -> Start {
        Start {
            command: command.into(),
            cwd: "/tmp".into(),
            seconds,
        }
    }
    async fn finished(jobs: &Jobs, id: u64) -> Result<Report> {
        for _ in 0..200 {
            let report = jobs.report(id, true)?;
            if report.state != State::Running {
                return Ok(report);
            }
            sleep(Duration::from_millis(50)).await;
        }
        Err("The command did not finish.".into())
    }

    #[tokio::test]
    async fn commands_report_output_exit_code_stop_and_time_limit() -> Result<()> {
        let mut jobs = Jobs::default();
        let failed = jobs.start(bash(), &start("echo out; echo err >&2; exit 3", 60))?;
        let report = finished(&jobs, failed).await?;
        assert!(report.state == State::Done && report.exit == Some(3));
        assert_eq!(report.output, "out\nerr\n");

        let long = jobs.start(bash(), &start("echo begun; sleep 60 & wait", 60))?;
        assert_eq!(jobs.active(), 1);
        jobs.stop(long)?;
        assert!(finished(&jobs, long).await?.state == State::Stopped);

        let limited = jobs.start(bash(), &start("sleep 60", 1))?;
        assert!(finished(&jobs, limited).await?.state == State::TimedOut);
        assert_eq!(jobs.active(), 0);

        let loud = jobs.start(bash(), &start("echo first; seq 1 60000; echo last", 60))?;
        let report = finished(&jobs, loud).await?;
        assert!(report.output.starts_with("first\n") && report.output.ends_with("last\n"));
        assert!(report.omitted > 0 && report.output.len() < HEAD + TAIL + 100);
        assert!(jobs
            .start(
                bash(),
                &Start {
                    cwd: "/missing".into(),
                    ..start("true", 1)
                }
            )
            .is_err());
        assert!(jobs.report(99, true).is_err());
        Ok(())
    }
}
