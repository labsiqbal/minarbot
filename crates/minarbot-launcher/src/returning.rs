//! Going back to the release that ran before the last update.
//!
//! One rule for every return: start the previous release on the database as it is.
//! Only when that release does not start, and the data is newer than it can open (its
//! schema version is past the snapshot's, or the release says so), is the snapshot
//! taken before the update restored, and the newer database is copied beside it first.
//! If the previous release still cannot start, the copy is put back and the release
//! that ran before the return starts again on its own data.
//!
//! Each step done to the data is saved before the next one starts (see `Step`), so a
//! launcher killed at any point resumes the return after its last saved step, and the
//! recorded outcome follows from what was done to the data, not from which release
//! happened to start.
use crate::{
    launcher::Launcher,
    state::{parse_time, set_aside_path, timestamp, valid_request_id, Return, Step},
    Result,
};
use minarbot_launcher::{
    data_format::{refuses_newer_data, schema_version},
    files::*,
    DATABASE_NAME,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    path::Path,
    rc::Rc,
    time::{Duration, SystemTime},
};

/// Receipt fingerprint of a return request, so its ID cannot be reused for an update.
const RECEIPT: &str = "[\"return\"]";

pub(crate) fn version_of(id: &str) -> &str {
    id.rsplit_once('-').map_or(id, |(version, _)| version)
}

impl Launcher {
    /// Whether the owner can go back now.
    pub(crate) fn can_return(&self) -> bool {
        !self.busy.get() && !self.stopping.get() && self.state.borrow().returnable().is_some()
    }
    /// A return the owner asked for, over the control socket.
    pub(crate) fn request_return(self: &Rc<Self>, id: &str) -> Result<Value> {
        if !valid_request_id(id) {
            return Err("Invalid return request.".into());
        }
        if let Some(prior) = self.state.borrow().receipts.get(id) {
            if prior != RECEIPT {
                return Err("Request ID was already used for an update.".into());
            }
            return Ok(json!({"accepted":true,"id":id}));
        }
        self.prepare_return(id, None)?;
        self.spawn_return();
        Ok(json!({"accepted":true,"id":id}))
    }
    /// Records a return before any step of it runs, so a restart finishes it.
    pub(crate) fn prepare_return(&self, id: &str, reason: Option<String>) -> Result<()> {
        if self.busy.get() || self.stopping.get() {
            let returning = self
                .state
                .borrow()
                .last_return
                .as_ref()
                .is_some_and(|r| r.status == "returning");
            return Err(if returning {
                "Minarbot is already going back."
            } else {
                "An update is running. Go back after it finishes."
            }
            .into());
        }
        let commit = self
            .state
            .borrow()
            .returnable()
            .cloned()
            .ok_or("There is no previous version to go back to.")?;
        verify(&self.config.releases, &commit.from)
            .map_err(|_| "The previous version's files are missing or changed.")?;
        {
            let mut state = self.state.borrow_mut();
            if reason.is_none() {
                state.receipts.insert(id.into(), RECEIPT.into());
            }
            state.last_return = Some(Return {
                id: id.into(),
                commit: commit.id,
                version: version_of(&commit.from).into(),
                from: commit.target,
                to: commit.from,
                status: "returning".into(),
                automatic: reason.is_some(),
                started: timestamp()?,
                finished: None,
                reason,
                failure: None,
                data: None,
                set_aside: None,
                step: None,
            });
        }
        self.save()
    }
    pub(crate) fn spawn_return(self: &Rc<Self>) {
        self.busy.set(true);
        let launcher = self.clone();
        *self.job.borrow_mut() = Some(tokio::task::spawn_local(async move {
            if let Err(error) = launcher.go_back().await {
                eprintln!("[minarbot-launcher] {error}");
                launcher.fail("Going back to the previous version failed. Server remains stopped.");
            }
            launcher.busy.set(false);
        }));
    }
    /// How long ago the current release was committed, while a stop of its server still
    /// sends the launcher back by itself. A return already made for that update, by hand
    /// or by the launcher, ends this window, so the launcher never moves twice.
    pub(crate) fn on_probation(&self) -> Option<Duration> {
        let state = self.state.borrow();
        let commit = state.returnable()?;
        if state
            .last_return
            .as_ref()
            .is_some_and(|r| r.commit == commit.id)
        {
            return None;
        }
        let elapsed = SystemTime::now()
            .duration_since(parse_time(&commit.committed)?)
            .ok()?;
        (elapsed < self.config.probation).then_some(elapsed)
    }
    /// Goes back because the server stopped during probation.
    pub(crate) async fn return_automatically(self: &Rc<Self>, elapsed: Duration) -> Result<()> {
        let error = self
            .server_error()
            .await
            .map_or_else(String::new, |error| format!(": {error}"));
        let version = version_of(&self.state.borrow().current).to_owned();
        let reason = format!(
            "Minarbot {version} stopped {} s after the update{error}",
            elapsed.as_secs()
        );
        self.prepare_return(&uuid::Uuid::new_v4().to_string(), Some(reason))?;
        self.spawn_return();
        Ok(())
    }
    /// Runs the recorded return from its last saved step. A launcher stop leaves it
    /// recorded as `returning`, and the next start resumes it after that step.
    pub(crate) async fn go_back(&self) -> Result<()> {
        let back = self.record()?;
        self.stop_child().await?;
        let outcome = self.return_data(&back).await?;
        if self.stopping.get() {
            return self.stop_child().await;
        }
        let step = self.record()?.step;
        // Without a step the data was never replaced, and after `reinstated` the newer
        // data is live again: a copy of it is not needed, even one left by an earlier
        // run of this return that stopped before it was recorded.
        let live_is_newer = matches!(step, None | Some(Step::Reinstated));
        if live_is_newer {
            match remove(&set_aside_path(&self.config, &back.id)) {
                Ok(()) => {
                    if let Some(record) = self.state.borrow_mut().last_return.as_mut() {
                        record.set_aside = None;
                    }
                }
                Err(error) => eprintln!("[minarbot-launcher] Could not remove a copy: {error}"),
            }
        }
        match outcome {
            Ok(()) => {
                let data = if step == Some(Step::Restored) {
                    "restored"
                } else {
                    "kept"
                };
                {
                    let mut state = self.state.borrow_mut();
                    state.current = back.to.clone();
                    state.previous = None;
                    if let Some(record) = state.last_return.as_mut() {
                        record.status = "done".into();
                        record.data = Some(data.into());
                        record.finished = Some(timestamp()?);
                    }
                }
                // The state file decides which release starts next, so the symlinks
                // follow it only once it is saved.
                if let Err(error) = self.save() {
                    eprintln!("[minarbot-launcher] Could not save the return: {error}");
                    return Ok(());
                }
                let releases = &self.config.releases;
                if let Err(error) = select(releases, "current", &back.to)
                    .and_then(|()| remove(&releases.join("previous")))
                    .and_then(|()| remove(&releases.join("trial")))
                {
                    eprintln!("[minarbot-launcher] Could not select the release: {error}");
                }
                self.prune();
                Ok(())
            }
            Err(failure) => {
                if let Some(record) = self.state.borrow_mut().last_return.as_mut() {
                    record.status = "failed".into();
                    record.failure = Some(failure.clone());
                    record.finished = Some(timestamp()?);
                }
                if let Err(error) = self.save() {
                    // A resumed return would replace the data the release started here
                    // writes, unless the saved step leaves the newer data where it is.
                    if !live_is_newer {
                        return Err(format!("{failure}. Could not save it: {error}").into());
                    }
                    eprintln!("[minarbot-launcher] {failure}. Could not save it: {error}");
                }
                self.start(&back.from, false)
            }
        }
    }
    fn record(&self) -> Result<Return> {
        Ok(self
            .state
            .borrow()
            .last_return
            .clone()
            .ok_or("Invalid launcher state.")?)
    }
    /// Saves that the return reached `step`, before the next step starts. When it cannot
    /// be saved the return stops here, and the next start resumes from the saved step.
    fn reach(&self, step: Step, change: impl FnOnce(&mut Return)) -> Result<()> {
        let saved = self.record()?;
        if let Some(record) = self.state.borrow_mut().last_return.as_mut() {
            record.step = Some(step);
            change(record);
        }
        if let Err(error) = self.save() {
            self.state.borrow_mut().last_return = Some(saved);
            return Err(format!("Could not record the return: {error}").into());
        }
        Ok(())
    }
    /// Takes the data steps of the return, starting after the last one saved. `Ok(Ok)`
    /// leaves the previous release running; `Ok(Err)` is a return that did not work,
    /// with the newer data live again unless the failure says where it stays.
    async fn return_data(&self, back: &Return) -> Result<std::result::Result<(), String>> {
        loop {
            if self.stopping.get() {
                return Ok(Err("Launcher stopped while going back.".into()));
            }
            let record = self.record()?;
            match record.step {
                None => {
                    let error = match self.try_release(&back.to).await {
                        Ok(()) => return Ok(Ok(())),
                        Err(error) => error,
                    };
                    let snapshot = self.snapshot(&back.commit);
                    if self.stopping.get()
                        || !(refuses_newer_data(&error) || self.migrated_past(&snapshot))
                    {
                        return Ok(Err(error));
                    }
                    if !snapshot.is_file() {
                        return Ok(Err(format!(
                            "Minarbot {} cannot open data from the newer version, and the snapshot taken before the update is gone.",
                            back.version
                        )));
                    }
                    let aside = set_aside_path(&self.config, &back.id);
                    if let Err(error) = self
                        .backup("set-aside", &aside, "Keeping the newer data")
                        .await
                    {
                        let _ = remove(&aside);
                        return Ok(Err(error.to_string()));
                    }
                    self.reach(Step::SetAside, |record| {
                        record.set_aside = Some(aside.to_string_lossy().into_owned());
                    })?;
                }
                Some(Step::SetAside) => {
                    let snapshot = self.snapshot(&back.commit);
                    match self.backup("restore", &snapshot, "Snapshot restore").await {
                        Ok(()) => self.reach(Step::Restored, |_| {})?,
                        Err(error) => self.reach(Step::Reinstating, |record| {
                            record.failure = Some(error.to_string());
                        })?,
                    }
                }
                Some(Step::Restored) => {
                    let error = match self.try_release(&back.to).await {
                        Ok(()) => return Ok(Ok(())),
                        Err(error) => error,
                    };
                    if self.stopping.get() {
                        return Ok(Err(error));
                    }
                    self.reach(Step::Reinstating, |record| {
                        record.failure = Some(error);
                    })?;
                }
                Some(Step::Reinstating) => {
                    // Only this return's own copy is ever put back.
                    let aside = set_aside_path(&self.config, &back.id);
                    let failure = record.failure.unwrap_or_default();
                    if let Err(error) = self
                        .backup("reinstate", &aside, "Putting the newer data back")
                        .await
                    {
                        // No release starts on the snapshot, where it would carry on
                        // from the data before the update: the launcher stops, and the
                        // next start takes this step again.
                        return Err(format!(
                            "{failure}. {error}; the newer data stays in {}",
                            aside.display()
                        )
                        .into());
                    }
                    self.reach(Step::Reinstated, |_| {})?;
                }
                Some(Step::Reinstated) => return Ok(Err(record.failure.unwrap_or_default())),
            }
        }
    }
    /// Whether the live data's schema is past the one in `snapshot`, the data the
    /// previous release ran on until the update. Only the newer release can have moved
    /// it there, so the previous release does not know that schema. A database that
    /// cannot be read answers no, and the server's refusal message decides alone.
    fn migrated_past(&self, snapshot: &Path) -> bool {
        let version = |path: &Path| -> rusqlite::Result<(i64, i64)> {
            let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.busy_timeout(Duration::from_secs(5))?;
            schema_version(&db)
        };
        match (
            version(&self.config.data.join(DATABASE_NAME)),
            version(snapshot),
        ) {
            (Ok(live), Ok(before)) => live.0 > before.0 || live.1 > before.1,
            _ => false,
        }
    }
    /// Starts `id` on the data as it is and waits until it is healthy.
    async fn try_release(&self, id: &str) -> std::result::Result<(), String> {
        let version = version_of(id);
        let result = match self.start(id, false) {
            Ok(()) => self.health(id).await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        let Err(error) = result else {
            return Ok(());
        };
        let detail = self.server_error().await.unwrap_or(error);
        self.stop_child().await.map_err(|e| e.to_string())?;
        Err(format!("Minarbot {version} did not start: {detail}"))
    }
}
