use crate::Result;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

impl Channel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "stable" => Some(Self::Stable),
            "nightly" => Some(Self::Nightly),
            _ => None,
        }
    }

    pub fn from_env() -> std::result::Result<Self, String> {
        match std::env::var("MINARBOT_CHANNEL") {
            Ok(raw) if !raw.trim().is_empty() => Self::parse(&raw)
                .ok_or_else(|| "MINARBOT_CHANNEL must be 'stable' or 'nightly'.".to_owned()),
            _ => Ok(Self::Stable),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }

    pub const fn default_port(self) -> u16 {
        match self {
            Self::Stable => 4317,
            Self::Nightly => 4318,
        }
    }

    pub const fn data_subdir(self) -> &'static str {
        match self {
            Self::Stable => ".local/share/minarbot",
            Self::Nightly => ".local/share/minarbot-nightly",
        }
    }

    pub const fn config_subdir(self) -> &'static str {
        match self {
            Self::Stable => ".config/minarbot",
            Self::Nightly => ".config/minarbot-nightly",
        }
    }

    pub const fn systemd_unit(self) -> &'static str {
        match self {
            Self::Stable => "minarbot.service",
            Self::Nightly => "minarbot-nightly.service",
        }
    }

    pub const fn vault_keyring_service(self) -> &'static str {
        match self {
            Self::Stable => "minarbot-vault",
            Self::Nightly => "minarbot-nightly-vault",
        }
    }

    pub const fn server_keyring_prefix(self) -> &'static str {
        match self {
            Self::Stable => "minarbot/server",
            Self::Nightly => "minarbot-nightly/server",
        }
    }

    pub const fn desktop_app_id(self) -> &'static str {
        match self {
            Self::Stable => "com.minarbot.desktop",
            Self::Nightly => "com.minarbot.desktop.nightly",
        }
    }

    pub const fn manifest_name(self) -> &'static str {
        match self {
            Self::Stable => "latest.json",
            Self::Nightly => "nightly.json",
        }
    }

    pub const fn signature_name(self) -> &'static str {
        match self {
            Self::Stable => "latest.json.sig",
            Self::Nightly => "nightly.json.sig",
        }
    }

    pub const fn github_release_path(self) -> &'static str {
        match self {
            Self::Stable => "latest/download",
            Self::Nightly => "download/nightly",
        }
    }

    pub fn github_archive_tag(self, version: &str) -> String {
        match self {
            Self::Stable => format!("v{version}"),
            Self::Nightly => "nightly".into(),
        }
    }
}

fn parse_semver(value: &str) -> Option<([u64; 3], Option<&str>)> {
    let (base, pre) = match value.split_once('-') {
        Some((base, suffix)) if !suffix.is_empty() => (base, Some(suffix)),
        Some(_) => return None,
        None => (value, None),
    };
    if pre.is_some_and(|p| {
        !p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    }) {
        return None;
    }
    let mut parts = base.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(([major, minor, patch], pre))
}

fn compare_nightly_prerelease(candidate: &str, current: &str) -> bool {
    let (Some(cand_rest), Some(curr_rest)) = (
        candidate.strip_prefix("nightly."),
        current.strip_prefix("nightly."),
    ) else {
        return false;
    };
    let cand_parts: Vec<&str> = cand_rest.split('.').collect();
    let curr_parts: Vec<&str> = curr_rest.split('.').collect();
    for (a, b) in cand_parts.iter().zip(curr_parts.iter()) {
        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(an), Ok(bn)) => an.cmp(&bn),
            _ => a.cmp(b),
        };
        if ord != Ordering::Equal {
            return ord == Ordering::Greater;
        }
    }
    cand_parts.len() > curr_parts.len()
}

pub fn semver_newer(candidate: &str, current: &str) -> bool {
    let (Some((cand_core, cand_pre)), Some((curr_core, curr_pre))) =
        (parse_semver(candidate), parse_semver(current))
    else {
        return false;
    };
    if cand_core != curr_core {
        return cand_core > curr_core;
    }
    match (cand_pre, curr_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(cp), Some(curp)) => compare_nightly_prerelease(cp, curp),
    }
}

pub fn parse_launcher_channel(raw: Option<&str>) -> Result<Channel> {
    match raw {
        Some(value) => Channel::parse(value).ok_or_else(|| "Invalid launcher channel.".into()),
        None => Channel::from_env().map_err(Into::into),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_and_nightly_channels_never_collide() {
        let s = Channel::Stable;
        let n = Channel::Nightly;
        assert_ne!(s.default_port(), n.default_port());
        assert_ne!(s.data_subdir(), n.data_subdir());
        assert_ne!(s.config_subdir(), n.config_subdir());
        assert_ne!(s.systemd_unit(), n.systemd_unit());
        assert_ne!(s.vault_keyring_service(), n.vault_keyring_service());
        assert_ne!(s.desktop_app_id(), n.desktop_app_id());
        assert_ne!(s.manifest_name(), n.manifest_name());
        assert_eq!(s.default_port(), 4317);
        assert_eq!(n.default_port(), 4318);
    }

    #[test]
    fn semver_newer_orders_nightly_prereleases_and_stable_promotions() {
        assert!(semver_newer("0.28.0", "0.27.0"));
        assert!(semver_newer("0.27.1", "0.27.1-nightly.20261209.1"));
        assert!(!semver_newer("0.27.1-nightly.20261209.1", "0.27.1"));
        assert!(semver_newer(
            "0.27.1-nightly.20261209.1",
            "0.27.1-nightly.20261208.9"
        ));
        assert!(semver_newer(
            "0.27.1-nightly.20261208.10",
            "0.27.1-nightly.20261208.2"
        ));
        assert!(!semver_newer("0.16.0-beta2", "0.16.0-beta"));
    }
}
