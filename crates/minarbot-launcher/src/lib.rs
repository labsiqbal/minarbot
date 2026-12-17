pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Shared release trust root. The server verifies GitHub manifests before handing
// staged releases to this launcher.
pub const RELEASE_PUBLIC_KEY: [u8; 32] = [
    0x91, 0x22, 0x2f, 0xf9, 0xa8, 0x13, 0xe1, 0x1b, 0x00, 0x06, 0xeb, 0x2d, 0xfc, 0xb9, 0xaf, 0x3d,
    0x58, 0xdf, 0x58, 0x3c, 0x59, 0xc4, 0xcd, 0x18, 0x28, 0xbd, 0x37, 0x82, 0xdb, 0x3f, 0x50, 0x43,
];
pub mod about;
pub mod config;
pub mod data_format;
pub mod files;

pub const DATABASE_NAME: &str = "minarbot.sqlite";
pub const DEFAULT_PORT: u16 = 4317;
pub const DATA_SUBDIR: &str = ".local/share/minarbot";
pub const CONFIG_SUBDIR: &str = ".config/minarbot";
pub const SYSTEMD_UNIT: &str = "minarbot.service";
pub const VAULT_KEYRING_SERVICE: &str = "minarbot-vault";
pub const SERVER_KEYRING_PREFIX: &str = "minarbot/server";
pub const DESKTOP_APP_ID: &str = "com.minarbot.desktop";
pub const MANIFEST_NAME: &str = "latest.json";
pub const SIGNATURE_NAME: &str = "latest.json.sig";
pub const GITHUB_RELEASE_PATH: &str = "latest/download";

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

pub fn semver_newer(candidate: &str, current: &str) -> bool {
    let (Some((cand_core, cand_pre)), Some((curr_core, curr_pre))) =
        (parse_semver(candidate), parse_semver(current))
    else {
        return false;
    };
    if cand_core != curr_core {
        return cand_core > curr_core;
    }
    cand_pre.is_none() && curr_pre.is_some()
}

#[cfg(test)]
mod semver_tests {
    use super::*;

    #[test]
    fn semver_newer_orders_releases_and_prerelease_promotions() {
        assert!(semver_newer("0.28.0", "0.27.0"));
        assert!(!semver_newer("0.27.0", "0.27.0"));
        assert!(!semver_newer("0.26.9", "0.27.0"));
        assert!(semver_newer("0.27.1", "0.27.1-rc.1"));
        assert!(!semver_newer("0.27.1-rc.1", "0.27.1"));
        assert!(!semver_newer("0.16.0-beta2", "0.16.0-beta"));
    }
}
