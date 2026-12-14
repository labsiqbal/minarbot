//! An update: snapshot the data, try the new release, then commit or roll back.
use crate::{
    launcher::Launcher,
    state::{timestamp, valid_request_id, Attempt, Commit},
    Result,
};
use minarbot_launcher::{
    files::{path_for, release_id, remove, select, sidecar, verify},
    DATABASE_NAME,
};
use nix::sys::statvfs::statvfs;
use serde_json::{json, Value};
use std::{fs, process::Stdio, rc::Rc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{sleep, timeout},
};

impl Launcher {
    pub(crate) async fn rollback(&self, reason: &str) -> Result<()> {
        self.stop_child().await?;
        let attempt = self.attempt()?;
        if attempt.snapshot_ready != Some(true) {
            // The candidate cannot start before the snapshot is recorded.
            // Keep serving even if storage failure prevents saving the result.
            self.start(&attempt.from, false)?;
            if let Err(error) = self.phase("rolled-back", Some(reason)) {
                eprintln!("[minarbot-launcher] {reason}. Could not save update result: {error}");
            }
            return Ok(());
        }
        self.phase("restoring", Some(reason))?;
        self.worker("restore").await?;
        select(&self.config.releases, "current", &attempt.from)?;
        remove(&self.config.releases.join("trial"))?;
        self.state.borrow_mut().current = attempt.from.clone();
        self.phase("rolled-back", Some(reason))?;
        if !self.stopping.get() {
            self.start(&attempt.from, false)?;
            self.health(&attempt.from).await?;
        }
        Ok(())
    }
    pub(crate) async fn trial(&self) -> Result<()> {
        self.stop_child().await?;
        self.phase("backing-up", None)?;
        self.worker("snapshot").await?;
        self.state
            .borrow_mut()
            .last_attempt
            .as_mut()
            .ok_or("Invalid launcher state.")?
            .snapshot_ready = Some(true);
        self.save()?;
        if self.stopping.get() {
            return Ok(());
        }
        let attempt = self.attempt()?;
        // `current` keeps naming the running release until the commit, so a restart in
        // the middle of the trial starts that release's launcher, which rolls back.
        select(&self.config.releases, "trial", &attempt.target)?;
        self.phase("starting", None)?;
        self.check_launcher(&attempt.target).await?;
        self.start(&attempt.target, true)?;
        self.phase("verifying", None)?;
        self.health(&attempt.target).await?;
        // `current` moves before the commit is saved, so a finished update always names
        // the selected release. A restart between the two finds an unfinished attempt,
        // and the new release's launcher, already checked, rolls it back.
        let releases = &self.config.releases;
        select(releases, "current", &attempt.target)?;
        select(releases, "previous", &attempt.from)?;
        {
            let mut state = self.state.borrow_mut();
            state.previous = Some(attempt.from.clone());
            state.current = attempt.target.clone();
            state.last_commit = Some(Commit {
                id: attempt.id,
                from: attempt.from.clone(),
                target: attempt.target.clone(),
                committed: timestamp()?,
            });
        }
        self.phase("done", None)?;
        if let Err(error) = remove(&releases.join("trial")) {
            eprintln!("[minarbot-launcher] Could not remove the trial selection: {error}");
        }
        self.prune();
        Ok(())
    }
    /// Runs the new release's own launcher through its start-up checks with this
    /// install's configuration, because that launcher starts the service from now on.
    async fn check_launcher(&self, id: &str) -> Result<()> {
        let launcher = path_for(&self.config.releases, id)?.join("bin/minarbot-launcher");
        let failed =
            |detail: String| format!("The new launcher failed its start-up check: {detail}");
        let mut check = Command::new(&launcher)
            .arg("--config")
            .arg(&self.config.path)
            .arg("--check")
            .arg(id)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed(error.to_string()))?;
        let mut stderr = check
            .stderr
            .take()
            .ok_or("Missing launcher check stderr.")?;
        let mut diagnostic = String::new();
        let result = timeout(self.config.timeout, async {
            tokio::try_join!(check.wait(), stderr.read_to_string(&mut diagnostic))
        })
        .await;
        match result {
            Ok(Ok((status, _))) if status.success() => Ok(()),
            Ok(Ok((status, _))) => {
                let detail: String = diagnostic
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim().trim_start_matches("[minarbot-launcher] "))
                    .unwrap_or(&status.to_string())
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect();
                Err(failed(detail).into())
            }
            Ok(Err(error)) => Err(failed(error.to_string()).into()),
            Err(_) => Err(failed("timed out".into()).into()),
        }
    }
    pub(crate) fn accept(self: &Rc<Self>, request: &Value) -> Result<Value> {
        let id = request["id"].as_str().ok_or("Invalid update request.")?;
        let target = request["target"]
            .as_str()
            .ok_or("Invalid update request.")?;
        let version = request["version"]
            .as_str()
            .ok_or("Invalid update request.")?;
        if !valid_request_id(id) || !release_id(target) {
            return Err("Invalid update request.".into());
        }
        let fingerprint = serde_json::to_string(&[target, version])?;
        if let Some(prior) = self.state.borrow().receipts.get(id) {
            if prior != &fingerprint {
                return Err("Request ID was already used for another release.".into());
            }
            return Ok(json!({"accepted":true,"id":id}));
        }
        if self.busy.get() || self.stopping.get() {
            return Err("Another update is already running.".into());
        }
        let info = verify(&self.config.releases, target)?;
        if info["version"] != version || target == self.state.borrow().current {
            return Err("Release version is not an update.".into());
        }
        let disk = statvfs(&self.config.data)?;
        let mut bytes = 0;
        let database = self.config.data.join(DATABASE_NAME);
        for suffix in ["", "-wal", "-shm"] {
            if let Ok(s) = fs::metadata(sidecar(&database, suffix)) {
                bytes += u128::from(s.len());
            }
        }
        if u128::from(disk.blocks_available()) * u128::from(disk.block_size())
            < bytes * 3 + 16 * 1024 * 1024
        {
            return Err("Insufficient disk space for update snapshot and trial.".into());
        }
        {
            let mut state = self.state.borrow_mut();
            state.receipts.insert(id.into(), fingerprint);
            state.last_attempt = Some(Attempt {
                id: id.into(),
                from: state.current.clone(),
                target: target.into(),
                version: version.into(),
                status: "accepted".into(),
                started: timestamp()?,
                finished: None,
                reason: None,
                snapshot_ready: None,
            });
        }
        self.save()?;
        self.busy.set(true);
        let launcher = self.clone();
        *self.job.borrow_mut() = Some(tokio::task::spawn_local(async move {
            sleep(Duration::from_millis(300)).await;
            if let Err(error) = launcher.trial().await {
                if !launcher.stopping.get() {
                    if let Err(error) = launcher.rollback(&error.to_string()).await {
                        eprintln!("[minarbot-launcher] {error}");
                        launcher.fail("Update rollback failed. Server remains stopped.");
                    }
                }
            }
            launcher.busy.set(false);
        }));
        Ok(json!({"accepted":true,"id":id}))
    }
}
