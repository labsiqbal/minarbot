//! Removes update snapshots the launcher no longer needs.
use crate::{launcher::Launcher, state::valid_request_id};
use std::{fs, path::Path, path::PathBuf};

impl Launcher {
    pub(crate) fn prune_snapshots(&self) {
        let keep_id = self
            .state
            .borrow()
            .last_attempt
            .as_ref()
            .map(|a| a.id.clone());
        prune_snapshots_in(&self.config.data.join(".updates"), keep_id.as_deref());
    }
}

fn prune_snapshots_in(updates: &Path, keep_id: Option<&str>) {
    const RETAIN_PRIOR: usize = 1;
    let Ok(entries) = fs::read_dir(updates) else {
        return;
    };
    let mut prior: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let meta = entry.file_type().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let name = entry.file_name();
            let name = name.to_str()?;
            if !valid_request_id(name) || keep_id == Some(name) {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    prior.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (_, obsolete) in prior.into_iter().skip(RETAIN_PRIOR) {
        let _ = fs::remove_dir_all(obsolete);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Result;
    use minarbot_launcher::DATABASE_NAME;
    use std::time::{Duration, SystemTime};

    #[test]
    fn prunes_older_settled_snapshots_while_keeping_latest_and_recent_fallback() -> Result<()> {
        let root = std::env::temp_dir().join(format!("minarbot-prune-{}", uuid::Uuid::new_v4()));
        let updates = root.join(".updates");
        fs::create_dir_all(&updates)?;
        let id1 = "00000000-0000-4000-8000-000000000001";
        let id2 = "00000000-0000-4000-8000-000000000002";
        let id3 = "00000000-0000-4000-8000-000000000003";
        for (idx, id) in [id1, id2, id3].into_iter().enumerate() {
            let dir = updates.join(id);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join(DATABASE_NAME), b"sqlite")?;
            let t = SystemTime::now() - Duration::from_secs((10 - idx as u64) * 10);
            let f = fs::File::open(&dir)?;
            let _ = f.set_times(fs::FileTimes::new().set_modified(t));
        }
        prune_snapshots_in(&updates, Some(id3));
        assert!(
            !updates.join(id1).exists(),
            "oldest snapshot should be pruned"
        );
        assert!(
            updates.join(id2).exists(),
            "one prior snapshot should be retained"
        );
        assert!(
            updates.join(id3).exists(),
            "active/last attempt snapshot must remain"
        );
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
