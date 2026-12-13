//! Going back to the release that ran before the last update.
//!
//! One rule for every return: start the previous release on the database as it is.
//! Only when that release refuses the data as coming from a newer version is the
//! snapshot taken before the update restored, and the newer database is kept beside
//! it first. If the previous release still cannot start, the release that ran before
//! the return starts again on its own data.
use crate::{
    launcher::Launcher,
    state::{parse_time, timestamp, valid_request_id, Return},
    Result,
};
use minarbot_launcher::{data_format::refuses_newer_data, files::*};
use serde_json::{json, Value};
use std::{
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
            return Err("An update is running. Go back after it finishes.".into());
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
                launcher.fatal.notify_one();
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
            "Minarbot {version} stopped {} seconds after the update{error}",
            elapsed.as_secs()
        );
        self.prepare_return(&uuid::Uuid::new_v4().to_string(), Some(reason))?;
        self.spawn_return();
        Ok(())
    }
    /// Runs the recorded return. A launcher stop leaves it recorded as `returning`, and
    /// the next start runs it again: every step can repeat.
    pub(crate) async fn go_back(&self) -> Result<()> {
        let back = self
            .state
            .borrow()
            .last_return
            .clone()
            .ok_or("Invalid launcher state.")?;
        self.stop_child().await?;
        let outcome = match self.try_release(&back.to).await {
            Ok(()) => Ok("kept"),
            Err(error) if refuses_newer_data(&error) => self.restore_for_return(&back).await,
            Err(error) => Err(error),
        };
        if self.stopping.get() {
            return self.stop_child().await;
        }
        match outcome {
            Ok(data) => {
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
                    eprintln!("[minarbot-launcher] {failure}. Could not save it: {error}");
                }
                self.start(&back.from, false)
            }
        }
    }
    async fn restore_for_return(&self, back: &Return) -> std::result::Result<&'static str, String> {
        let version = &back.version;
        let snapshot = self.snapshot(&back.commit);
        if !snapshot.is_file() {
            return Err(format!(
                "Minarbot {version} cannot open data from the newer version, and the snapshot taken before the update is gone."
            ));
        }
        let aside = self
            .config
            .data
            .join(".updates")
            .join(format!("{}-newer.sqlite", back.commit));
        self.backup("set-aside", &aside, "Keeping the newer data")
            .await
            .map_err(|e| e.to_string())?;
        if let Some(record) = self.state.borrow_mut().last_return.as_mut() {
            record.set_aside = Some(aside.to_string_lossy().into_owned());
        }
        self.save().map_err(|e| e.to_string())?;
        let restored = match self.backup("restore", &snapshot, "Snapshot restore").await {
            Ok(()) => self.try_release(&back.to).await,
            Err(error) => Err(error.to_string()),
        };
        match restored {
            Ok(()) => Ok("restored"),
            Err(error) => {
                if let Some(record) = self.state.borrow_mut().last_return.as_mut() {
                    record.set_aside = None;
                }
                match self
                    .backup("reinstate", &aside, "Putting the newer data back")
                    .await
                {
                    Ok(()) => Err(error),
                    Err(reinstate) => Err(format!(
                        "{error}. {reinstate}; the newer data stays in {}",
                        aside.display()
                    )),
                }
            }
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
