//! What a Minarbot binary says about itself with `--version`: the version the
//! update check compares, and the channel and commit of the release it came in.
//!
//! An installed binary lives at `<release>/bin/<name>`, beside the release's
//! `package.json` and `release.json`. A binary built from source has neither and
//! reports the version of the checkout it was built from.
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The version in `app/package.json` when this binary was built.
fn built_version() -> String {
    serde_json::from_str::<Value>(include_str!("../../../app/package.json"))
        .ok()
        .and_then(|value| value["version"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The release folder that holds `executable`.
fn release_of(executable: &Path) -> Option<PathBuf> {
    Some(executable.parent()?.parent()?.to_path_buf())
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The version of the release that holds `executable`, which the update check
/// compares with the versions it is offered.
pub fn version_of(executable: &Path) -> String {
    release_of(executable)
        .and_then(|release| json(&release.join("package.json")))
        .and_then(|package| package["version"].as_str().map(str::to_owned))
        .unwrap_or_else(built_version)
}

/// The `--version` line of binary `name` at `executable`.
pub fn line(name: &str, executable: &Path) -> String {
    let version = version_of(executable);
    let release = release_of(executable).and_then(|release| json(&release.join("release.json")));
    let Some(commit) = release
        .as_ref()
        .and_then(|release| release["commit"].as_str())
        .filter(|commit| commit.len() >= 12 && commit.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return format!("{name} {version}");
    };
    let channel = if version.contains("-nightly.") {
        "nightly"
    } else {
        "stable"
    };
    format!("{name} {version} ({channel}, commit {})", &commit[..12])
}

/// The `--version` line of the running binary `name`.
pub fn current(name: &str) -> String {
    std::env::current_exe().map_or_else(
        |_| format!("{name} {}", built_version()),
        |executable| line(name, &executable),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_names_the_release_its_channel_and_commit() -> crate::Result<()> {
        let release = std::env::temp_dir().join(format!("minarbot-about-{}", uuid::Uuid::new_v4()));
        let binary = release.join("bin/minarbot-server");
        std::fs::create_dir_all(release.join("bin"))?;
        let built = format!("minarbot-server {}", built_version());
        assert_eq!(line("minarbot-server", &binary), built);
        let commit = "0123456789abcdef0123456789abcdef01234567";
        for (version, channel) in [("1.2.3", "stable"), ("1.2.4-nightly.20261215.3", "nightly")] {
            std::fs::write(
                release.join("package.json"),
                serde_json::json!({"version": version}).to_string(),
            )?;
            std::fs::write(
                release.join("release.json"),
                serde_json::json!({"id": format!("{version}-01234567"), "version": version,
                    "commit": commit})
                .to_string(),
            )?;
            assert_eq!(version_of(&binary), version);
            assert_eq!(
                line("minarbot-server", &binary),
                format!("minarbot-server {version} ({channel}, commit 0123456789ab)")
            );
        }
        std::fs::remove_dir_all(&release)?;
        Ok(())
    }
}
