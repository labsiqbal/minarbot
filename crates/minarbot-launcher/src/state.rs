//! The launcher's durable record of which release runs and what the last update did,
//! kept in `<data>/update-state.json`.
use crate::{launcher::Launcher, Result};
use minarbot_launcher::files::durable;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
