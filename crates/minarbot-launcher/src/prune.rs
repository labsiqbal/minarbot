//! Keeps only what the install needs on disk: the releases that run or can run next,
//! the snapshots a rollback or a return needs, and no stale download folders.
//!
//! Pruning never follows a symlink and only removes entries directly inside the releases
//! and snapshot directories. A failure to prune leaves files behind and nothing else.
use crate::{
    launcher::Launcher,
    state::{finished, valid_request_id, State},
};
use minarbot_launcher::{
    channel::Channel,
    files::{json, release_id, selection},
};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

/// Download and packaging folders older than this belong to no running transfer.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);

impl Launcher {
    pub(crate) fn prune(&self) {
        self.prune_snapshots();
        let state = self.state.borrow();
        prune_releases(
            &self.config.releases,
            &releases_kept(&state),
            self.config.channel,
        );
    }
    pub(crate) fn prune_snapshots(&self) {
        let state = self.state.borrow();
        let mut keep = BTreeSet::new();
        keep.extend(state.last_attempt.as_ref().map(|a| a.id.clone()));
        keep.extend(state.returnable().map(|c| c.id.clone()));
        keep.extend(
            state
                .last_return
                .as_ref()
                .filter(|r| r.status == "returning")
                .map(|r| r.commit.clone()),
        );
        prune_snapshots_in(&self.config.data.join(".updates"), &keep);
    }
}

fn releases_kept(state: &State) -> BTreeSet<String> {
    let mut keep = BTreeSet::from([state.current.clone()]);
    keep.extend(state.previous.clone());
    if let Some(attempt) = state.last_attempt.as_ref().filter(|a| !finished(&a.status)) {
        keep.extend([attempt.from.clone(), attempt.target.clone()]);
    }
    if let Some(back) = state
        .last_return
        .as_ref()
        .filter(|r| r.status == "returning")
    {
        keep.extend([back.from.clone(), back.to.clone()]);
    }
    keep
}

/// Removes snapshot folders `.updates/<id>` other than `keep`. A database set aside by
/// a return is a file beside them and is never removed.
fn prune_snapshots_in(updates: &Path, keep: &BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(updates) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if valid_request_id(name)
            && !keep.contains(name)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Removes release folders other than `keep`, the releases the `current`, `previous` and
/// `trial` symlinks and the local release feed name, and stale transfer folders.
fn prune_releases(releases: &Path, keep: &BTreeSet<String>, channel: Channel) {
    let mut keep = keep.clone();
    for name in ["current", "previous", "trial"] {
        keep.extend(selection(releases, name).ok().flatten());
    }
    for feed in [channel.manifest_name(), "latest.json"] {
        if let Some(id) = json(&releases.join("feed").join(feed))
            .ok()
            .and_then(|value| value["id"].as_str().map(str::to_owned))
        {
            keep.insert(id);
        }
    }
    let Ok(entries) = fs::read_dir(releases) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let stale = || {
            metadata
                .modified()
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age > STALE)
        };
        let release = release_id(name) && !keep.contains(name);
        let removed = if metadata.is_dir() && (release || transfer_folder(name) && stale()) {
            fs::remove_dir_all(entry.path())
        } else if partial_download(name) && metadata.is_file() && stale() {
            fs::remove_file(entry.path())
        } else {
            continue;
        };
        match removed {
            Ok(()) => eprintln!("[minarbot-launcher] Removed {name} from the releases folder."),
            Err(error) => eprintln!("[minarbot-launcher] Could not remove {name}: {error}"),
        }
    }
}

/// `.download-<uuid>` and `.archive-<uuid>`, where the server unpacks and packs releases.
fn transfer_folder(name: &str) -> bool {
    [".download-", ".archive-"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok() && id.len() == 36)
    })
}

/// A resumable release download from a paired machine.
fn partial_download(name: &str) -> bool {
    name.strip_prefix(".peer-release-partial-")
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Result;
    use minarbot_launcher::files::select;
    use std::os::unix::fs::symlink;

    fn scratch() -> Result<std::path::PathBuf> {
        let root = std::env::temp_dir().join(format!("minarbot-prune-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root)?;
        Ok(root)
    }

    #[test]
    fn snapshots_keep_the_last_attempt_and_the_update_a_return_needs() -> Result<()> {
        let root = scratch()?;
        let updates = root.join(".updates");
        let ids = [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        ];
        for id in ids {
            fs::create_dir_all(updates.join(id))?;
        }
        let aside = updates.join(format!("{}-newer.sqlite", ids[0]));
        fs::write(&aside, b"newer")?;
        prune_snapshots_in(&updates, &BTreeSet::from([ids[1].into(), ids[2].into()]));
        assert!(!updates.join(ids[0]).exists());
        assert!(updates.join(ids[1]).exists() && updates.join(ids[2]).exists());
        assert!(aside.exists(), "set-aside data is never pruned");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn releases_keep_selected_and_feed_releases_and_never_follow_symlinks() -> Result<()> {
        let root = scratch()?;
        let releases = root.join("releases");
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("kept"))?;
        for id in [
            "1.0.0-12345678",
            "1.0.1-12345678",
            "1.0.2-12345678",
            "1.0.3-12345678",
            "1.0.4-12345678",
        ] {
            fs::create_dir_all(releases.join(id).join("bin"))?;
        }
        // A release folder that is a symlink out of the releases folder stays untouched.
        symlink(&outside, releases.join("0.9.0-12345678"))?;
        symlink(&outside, releases.join("1.0.4-12345678/bin/escape"))?;
        select(&releases, "trial", "1.0.2-12345678")?;
        fs::create_dir_all(releases.join("feed"))?;
        fs::write(
            releases.join("feed/latest.json"),
            br#"{"id":"1.0.3-12345678"}"#,
        )?;
        let stale = releases.join(format!(".download-{}", uuid::Uuid::new_v4()));
        let fresh = releases.join(format!(".archive-{}", uuid::Uuid::new_v4()));
        let partial = releases.join(format!(".peer-release-partial-{}", "a".repeat(64)));
        let unrelated = releases.join(".install-abc");
        for folder in [&stale, &fresh, &unrelated] {
            fs::create_dir_all(folder)?;
        }
        fs::write(&partial, b"partial")?;
        let old = SystemTime::now() - STALE - Duration::from_secs(60);
        for path in [&stale, &partial] {
            fs::File::open(path)?.set_modified(old)?;
        }
        let keep = BTreeSet::from(["1.0.0-12345678".into(), "1.0.1-12345678".into()]);
        prune_releases(&releases, &keep, Channel::Stable);
        for kept in [
            "1.0.0-12345678",
            "1.0.1-12345678",
            "1.0.2-12345678",
            "1.0.3-12345678",
        ] {
            assert!(releases.join(kept).is_dir(), "{kept}");
        }
        assert!(!releases.join("1.0.4-12345678").exists());
        assert!(fs::symlink_metadata(releases.join("0.9.0-12345678")).is_ok());
        assert!(outside.join("kept").is_dir(), "never follows a symlink");
        assert!(!stale.exists() && !partial.exists());
        assert!(fresh.exists() && unrelated.exists());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
