//! The launcher's durable record of which release runs and what the last update did,
//! kept in `<data>/update-state.json`.
//!
//! Every field added after protocol 1 is optional, so a launcher from an older release
//! reads this file after a return and drops what it does not know when it saves.
use crate::{launcher::Launcher, Result};
use minarbot_launcher::{config::Config, files::*};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct State {
    pub(crate) protocol: u8,
    pub(crate) current: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) previous: Option<String>,
    pub(crate) receipts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_attempt: Option<Attempt>,
    /// The update that moved `previous` to `current`; going back undoes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_commit: Option<Commit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_return: Option<Return>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Commit {
    /// The update attempt, which names the snapshot taken before it.
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) target: String,
    pub(crate) committed: String,
}
/// A return from `from` to the release before it, asked for by the owner or made by
/// the launcher when the new server stopped soon after its update.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Return {
    pub(crate) id: String,
    /// The update this return undoes.
    pub(crate) commit: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) version: String,
    /// `returning`, `done` or `failed`.
    pub(crate) status: String,
    pub(crate) automatic: bool,
    pub(crate) started: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) finished: Option<String>,
    /// Why the launcher went back by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    /// Why going back did not work; the release it left keeps running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failure: Option<String>,
    /// `kept` when the previous release opened the data as it was, `restored` when it
    /// refused it and the snapshot from before the update was put back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) data: Option<String>,
    /// Where this return copied the newer database before restoring the snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) set_aside: Option<String>,
    /// The last step done to the data, saved before the next one starts, so a restart
    /// resumes after it. See [`Step`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) step: Option<Step>,
}
/// What a return has done to the data so far. Without a step the data is as the newer
/// release left it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Step {
    /// The live database is copied whole to `setAside`. Restoring the snapshot starts
    /// only after this is saved, so the live database is the copy or the snapshot.
    SetAside,
    /// The snapshot replaced the live database.
    Restored,
    /// The previous release did not start on the snapshot either; the copy is being put
    /// back. `failure` says why.
    Reinstating,
    /// The copy is the live database again and is removed next.
    Reinstated,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) target: String,
    pub(crate) version: String,
    pub(crate) status: String,
    pub(crate) started: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) finished: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) snapshot_ready: Option<bool>,
}
pub(crate) fn timestamp() -> Result<String> {
    Ok(
        time::OffsetDateTime::now_utc().format(&time::format_description::parse_borrowed::<2>(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
        )?)?,
    )
}
pub(crate) fn finished(status: &str) -> bool {
    ["done", "rolled-back", "failed"].contains(&status)
}
pub(crate) fn parse_time(value: &str) -> Option<SystemTime> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(SystemTime::from)
}
/// Reads and checks the state file, or starts one from the `current` symlink.
pub(crate) fn load(config: &Config) -> Result<State> {
    let path = config.data.join("update-state.json");
    let mut state = if path.exists() {
        private_file(&path)?;
        serde_json::from_value::<State>(json(&path)?).map_err(|_| "Invalid launcher state.")?
    } else {
        State {
            protocol: 1,
            current: selection(&config.releases, "current")?
                .ok_or("Select an installed release with the current symlink first.")?,
            previous: None,
            receipts: BTreeMap::new(),
            last_attempt: None,
            last_commit: None,
            last_return: None,
        }
    };
    let release = |id: &String| release_id(id);
    if state.protocol != 1
        || !release_id(&state.current)
        || state.previous.as_ref().is_some_and(|v| !release(v))
        || state
            .last_attempt
            .as_ref()
            .is_some_and(|a| !valid_request_id(&a.id) || !release(&a.from) || !release(&a.target))
        || state
            .last_commit
            .as_ref()
            .is_some_and(|c| !valid_request_id(&c.id) || !release(&c.from) || !release(&c.target))
        || state.last_return.as_ref().is_some_and(|r| {
            !valid_request_id(&r.id)
                || !valid_request_id(&r.commit)
                || !release(&r.from)
                || !release(&r.to)
                // A return puts back only its own copy.
                || r.set_aside.as_ref().is_some_and(|path| {
                    Path::new(path) != set_aside_path(config, &r.id)
                })
                || matches!(r.step, Some(Step::SetAside | Step::Restored | Step::Reinstating))
                    && r.set_aside.is_none()
        })
    {
        return Err("Invalid launcher state.".into());
    }
    // A launcher from an older release records an update only in its last attempt.
    // Keep that update as the one to go back through, so a later attempt that rolls
    // back does not hide it.
    if state.last_commit.is_none() {
        state.last_commit = state
            .last_attempt
            .as_ref()
            .filter(|a| {
                a.status == "done"
                    && state.previous.as_deref() == Some(a.from.as_str())
                    && state.current == a.target
            })
            .map(|a| Commit {
                id: a.id.clone(),
                from: a.from.clone(),
                target: a.target.clone(),
                committed: a.finished.clone().unwrap_or_else(|| a.started.clone()),
            });
    }
    Ok(state)
}
impl State {
    /// The update that going back undoes, while `previous` still names its release.
    pub(crate) fn returnable(&self) -> Option<&Commit> {
        self.last_commit.as_ref().filter(|c| {
            self.previous.as_deref() == Some(c.from.as_str()) && self.current == c.target
        })
    }
}
/// Where return `id` copies the newer database. Each return has its own copy, so a copy
/// is never taken for one made before the data changed.
pub(crate) fn set_aside_path(config: &Config, id: &str) -> PathBuf {
    config
        .data
        .join(".updates")
        .join(format!("{id}-newer.sqlite"))
}
pub(crate) fn valid_request_id(value: &str) -> bool {
    value.len() == 36
        && uuid::Uuid::parse_str(value)
            .is_ok_and(|id| id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122)
}
impl Launcher {
    pub(crate) fn save(&self) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(&*self.state.borrow())?;
        bytes.push(b'\n');
        durable(&self.config.data.join("update-state.json"), &bytes)
    }
    pub(crate) fn attempt(&self) -> Result<Attempt> {
        self.state
            .borrow()
            .last_attempt
            .clone()
            .ok_or_else(|| "Invalid launcher state.".into())
    }
    pub(crate) fn phase(&self, status: &str, reason: Option<&str>) -> Result<()> {
        {
            let mut state = self.state.borrow_mut();
            let attempt = state
                .last_attempt
                .as_mut()
                .ok_or("Invalid launcher state.")?;
            attempt.status = status.into();
            if let Some(reason) = reason {
                attempt.reason = Some(reason.into());
            }
            if finished(status) {
                attempt.finished = Some(timestamp()?);
            }
        }
        self.save()?;
        if finished(status) {
            self.prune_snapshots();
        }
        Ok(())
    }
}
