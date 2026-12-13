//! An update: snapshot the data, try the new release, then commit or roll back.
use crate::{
    launcher::Launcher,
    state::{timestamp, valid_request_id, Attempt},
    Result,
};
use minarbot_launcher::{
    files::{release_id, remove, select, sidecar, verify},
    DATABASE_NAME,
};
use nix::sys::statvfs::statvfs;
use serde_json::{json, Value};
use std::{fs, rc::Rc, time::Duration};
use tokio::time::sleep;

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
        select(&self.config.releases, "trial", &attempt.target)?;
        select(&self.config.releases, "current", &attempt.target)?;
        self.phase("starting", None)?;
        self.start(&attempt.target, true)?;
        self.phase("verifying", None)?;
        self.health(&attempt.target).await?;
        {
            let mut state = self.state.borrow_mut();
            state.previous = Some(attempt.from.clone());
            state.current = attempt.target;
        }
        select(&self.config.releases, "previous", &attempt.from)?;
        self.phase("done", None)?;
        remove(&self.config.releases.join("trial"))?;
        Ok(())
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
                        launcher.fatal.notify_one();
                    }
                }
            }
            launcher.busy.set(false);
        }));
        Ok(json!({"accepted":true,"id":id}))
    }
}
