//! What development keeps for an agent: a home and browser profile per project.

use super::super::{error, Result};
use crate::web::Failure;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    time::{Duration, Instant},
};

/// Folder names below `agent-desktops/<agent>`. The ordinary Computer's
/// `home` and `chrome` stay apart from them. Before each project had its own
/// folder, `dev` and `dev-chrome` were directly below the agent's.
pub(super) const PROJECTS: &str = "projects";
pub(crate) const HOME: &str = "dev";
pub(crate) const PROFILE: &str = "dev-chrome";
const REMOVED: &str = "dev-removed-";
/// Commands do not start when the disk holding the storage is this full.
const RESERVE: u64 = 5 * 1024 * 1024 * 1024;
const SCAN: Duration = Duration::from_secs(20);

/// Disk use in bytes, and whether the scan finished in time.
fn measure(roots: &[&Path], deadline: Instant) -> (u64, bool) {
    let mut pending = roots
        .iter()
        .map(|path| path.to_path_buf())
        .collect::<Vec<_>>();
    let (mut bytes, mut linked) = (0, HashSet::new());
    while let Some(path) = pending.pop() {
        if Instant::now() >= deadline {
            return (bytes, false);
        }
        // Never follow a link the Computer made.
        let Ok(stat) = fs::symlink_metadata(&path) else {
            continue;
        };
        if stat.nlink() > 1 && !stat.is_dir() && !linked.insert((stat.dev(), stat.ino())) {
            continue;
        }
        bytes += stat.blocks() * 512;
        if stat.is_dir() {
            if let Ok(entries) = fs::read_dir(&path) {
                pending.extend(entries.flatten().map(|entry| entry.path()));
            }
        }
    }
    (bytes, true)
}

fn free(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|path| path.exists())?;
    let stat = rustix::fs::statvfs(existing).ok()?;
    Some(stat.f_bavail * stat.f_frsize)
}

pub(crate) fn usage(agent: &Path) -> Value {
    let (home, profile) = (agent.join(HOME), agent.join(PROFILE));
    let (bytes, complete) = measure(
        &[&home, &profile, &agent.join(PROJECTS)],
        Instant::now() + SCAN,
    );
    json!({"bytes":bytes,"complete":complete,"freeBytes":free(agent)})
}

pub(crate) fn assert_space(agent: &Path) -> Result<()> {
    if free(agent).is_some_and(|free| free < RESERVE) {
        return Err(error(
            507,
            "The disk is almost full. Ask the owner to free space or delete this agent's Computer storage.",
        ));
    }
    Ok(())
}

/// Deletes a folder the Computer wrote, including the read-only folders some
/// package managers leave. Links are removed, never followed.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    let gone = |result: io::Result<()>| match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    if gone(fs::remove_dir_all(path)).is_ok() {
        return Ok(());
    }
    let mut pending = vec![path.to_owned()];
    while let Some(path) = pending.pop() {
        if fs::symlink_metadata(&path).is_ok_and(|stat| stat.is_dir()) {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
            pending.extend(fs::read_dir(&path)?.flatten().map(|entry| entry.path()));
        }
    }
    gone(fs::remove_dir_all(path))
}

/// Empties the storage of a stopped Computer. The folders leave their place
/// first, so an interrupted deletion never leaves half a home in use.
pub(crate) fn clear(agent: &Path) -> Result<()> {
    for name in [HOME, PROFILE, PROJECTS] {
        let aside = agent.join(format!("{REMOVED}{}", uuid::Uuid::new_v4()));
        match fs::rename(agent.join(name), aside) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Failure::storage()),
        }
    }
    let Ok(entries) = fs::read_dir(agent) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(REMOVED) {
            remove(&entry.path()).map_err(|_| Failure::storage())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_is_measured_and_cleared_without_following_links() -> crate::db::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = root.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("kept"), vec![1; 1024 * 1024])?;
        let agent = root.path().join("agent");
        let locked = agent.join(HOME).join("go/pkg");
        fs::create_dir_all(&locked)?;
        fs::write(locked.join("module"), vec![1; 64 * 1024])?;
        fs::hard_link(locked.join("module"), agent.join(HOME).join("again"))?;
        std::os::unix::fs::symlink(&outside, agent.join(HOME).join("escape"))?;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500))?;
        fs::create_dir(agent.join("home"))?;

        let usage = usage(&agent);
        let bytes = usage["bytes"].as_u64().ok_or("bytes")?;
        assert!((64 * 1024..512 * 1024).contains(&bytes), "{usage}");
        assert_eq!(usage["complete"], true);

        clear(&agent).map_err(|error| error.message)?;
        assert_eq!(fs::read_dir(&agent)?.count(), 1);
        assert!(agent.join("home").is_dir());
        assert!(outside.join("kept").is_file());
        clear(&agent).map_err(|error| error.message)?;
        Ok(())
    }
}
