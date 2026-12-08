use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) enum Source {
    #[serde(rename = "GitHub")]
    Github,
    #[serde(rename = "Local feed")]
    Feed,
}

impl Source {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::Feed => "Local feed",
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Release {
    pub(super) id: String,
    pub(super) version: String,
    pub(super) notes: String,
    pub(super) created: String,
    pub(super) commit: String,
    pub(super) source: Option<Source>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Version {
    pub(super) version: String,
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Download {
    pub(super) source: Option<Source>,
    pub(super) bytes_transferred: Option<u64>,
    pub(super) total_bytes: Option<u64>,
}

impl Download {
    pub(super) fn label(&self) -> String {
        let percent = self
            .total_bytes
            .filter(|total| *total > 0)
            .map_or(0, |total| {
                (u128::from(self.bytes_transferred.unwrap_or_default()) * 100 / u128::from(total))
                    .min(100)
            });
        if percent == 0 {
            "Downloading".into()
        } else {
            format!("Downloading {percent}%")
        }
    }
}

pub(super) fn label(status: &str) -> &str {
    match status {
        "waiting" => "Waiting",
        "submitting" | "accepted" => "Preparing update",
        "downloading" => "Downloading",
        "uncertain" => "Checking status",
        "reconnecting" => "Reconnecting",
        "backing-up" => "Backing up workspace",
        "starting" => "Restarting",
        "verifying" => "Verifying server health",
        "restoring" => "Restoring workspace snapshot",
        "done" => "Updated",
        "rolled-back" => "Rolled back",
        "failed" => "Update failed",
        "unconfirmed" => "Update unconfirmed",
        _ => status,
    }
}

pub(super) fn terminal(status: &str) -> bool {
    matches!(status, "done" | "rolled-back" | "failed")
}

pub(super) fn valid_id(id: &str) -> bool {
    (1..=36).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(super) fn reconnecting(message: &str) -> bool {
    message.starts_with("Minarbot connection lost.")
        || message.starts_with("Minarbot is restarting.")
}

fn trim_num(part: &str) -> &str {
    let trimmed = part.trim_start_matches('0');
    if trimmed.is_empty() {
        "0"
    } else {
        trimmed
    }
}

fn cmp_token(a: &str, b: &str) -> Ordering {
    let a_num = !a.is_empty() && a.bytes().all(|x| x.is_ascii_digit());
    let b_num = !b.is_empty() && b.bytes().all(|x| x.is_ascii_digit());
    if a_num && b_num {
        let (ta, tb) = (trim_num(a), trim_num(b));
        (ta.len(), ta).cmp(&(tb.len(), tb))
    } else {
        a.cmp(b)
    }
}

fn parse_version(value: &str) -> Option<([&str; 3], Option<&str>)> {
    let (base, pre) = match value.split_once('-') {
        Some((base, suffix)) if !suffix.is_empty() => (base, Some(suffix)),
        Some(_) => return None,
        None => (value, None),
    };
    let mut it = base.split('.');
    let parts = [it.next()?, it.next()?, it.next()?];
    if it.next().is_some()
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((parts.map(trim_num), pre))
}

fn nightly_newer(candidate: &str, current: &str) -> bool {
    let (Some(cand_rest), Some(curr_rest)) = (
        candidate.strip_prefix("nightly."),
        current.strip_prefix("nightly."),
    ) else {
        return false;
    };
    let (mut ca, mut cu) = (cand_rest.split('.'), curr_rest.split('.'));
    loop {
        match (ca.next(), cu.next()) {
            (Some(a), Some(b)) => {
                let ord = cmp_token(a, b);
                if ord != Ordering::Equal {
                    return ord == Ordering::Greater;
                }
            }
            (Some(_), None) => return true,
            (None, _) => return false,
        }
    }
}

pub(super) fn newer(candidate: &str, current: &str) -> bool {
    let (Some((cand_core, cand_pre)), Some((curr_core, curr_pre))) =
        (parse_version(candidate), parse_version(current))
    else {
        return false;
    };
    let core_ord = cand_core
        .map(|p| (p.len(), p))
        .cmp(&curr_core.map(|p| (p.len(), p)));
    if core_ord != Ordering::Equal {
        return core_ord == Ordering::Greater;
    }
    match (cand_pre, curr_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(cp), Some(curp)) => nightly_newer(cp, curp),
    }
}
