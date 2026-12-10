//! Automatic first-time registration of installed CLI coding harnesses so newly
//! installed engines (`pi`, `opencode`, `qwen`, `codex`, `claude`, `antigravity`)
//! appear ready-to-pick in agent creation and Settings without manual setup,
//! while respecting explicit user deletions and leaving `test_mode` untouched.

use super::{all, kind_name, string, Result, SELECT};
use crate::{harness, AppState};
use rusqlite::{params, Connection};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const SEEDED_FILE: &str = "auto-seeded-harnesses.json";
const AUTO_DETECT_ORDER: [&str; 6] = ["claude", "codex", "antigravity", "pi", "opencode", "qwen"];

fn read_seeded(path: &Path) -> BTreeSet<String> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        .into_iter()
        .flatten()
        .collect()
}

fn write_seeded(path: &Path, seeded: &BTreeSet<String>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(payload) = serde_json::to_vec(&seeded.iter().collect::<Vec<_>>()) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
    {
        if file.write_all(&payload).is_ok() {
            let _ = fs::rename(&tmp, path);
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
}

pub(super) fn auto_seed_installed(state: &AppState, db: &Connection) -> Result<()> {
    if state.config.harness.test_mode || !super::super::table(db, "provider_instances")? {
        return Ok(());
    }
    let Some(data_dir) = state.config.remaining_data.data_dir.as_ref() else {
        return Ok(());
    };
    let marker = data_dir.join(SEEDED_FILE);
    seed_with(db, &marker, &state.config.now().to_string(), |kind| {
        harness::executable(state, kind)
    })
}

fn seed_with(
    db: &Connection,
    marker: &Path,
    now: &str,
    find_exe: impl Fn(&str) -> Option<PathBuf>,
) -> Result<()> {
    let rows = all(db, &format!("{SELECT} ORDER BY rowid"), [])?;
    let mut seeded = read_seeded(marker);
    let mut dirty = false;
    let mut taken_ids: BTreeSet<String> = rows
        .iter()
        .map(|row| string(row, "id").to_owned())
        .collect();
    let existing_kinds: BTreeSet<String> = rows
        .iter()
        .map(|row| string(row, "kind").to_owned())
        .collect();

    for kind in &existing_kinds {
        if seeded.insert(kind.clone()) {
            dirty = true;
        }
    }

    for kind in AUTO_DETECT_ORDER {
        if existing_kinds.contains(kind) || seeded.contains(kind) {
            continue;
        }
        if find_exe(kind).is_none() {
            continue;
        }
        let id = (1..)
            .map(|n| {
                if n == 1 {
                    kind.to_owned()
                } else {
                    format!("{kind}-{n}")
                }
            })
            .find(|candidate| !taken_ids.contains(candidate))
            .unwrap_or_else(|| kind.to_owned());
        db.execute(
            "INSERT OR IGNORE INTO provider_instances(id,kind,display_name,enabled,created,updated) VALUES(?,?,?,1,?,?)",
            params![id, kind, kind_name(kind), now, now],
        )?;
        taken_ids.insert(id);
        seeded.insert(kind.to_owned());
        dirty = true;
    }

    if dirty {
        write_seeded(marker, &seeded);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::process::ProbeHome;

    #[test]
    fn auto_seed_registers_new_clis_once_and_respects_manual_deletion() -> crate::db::Result<()> {
        let dir = ProbeHome::new()?;
        let marker = dir.0.join(SEEDED_FILE);
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../provider-instances.sql"))?;

        // First scan finds `pi` and `qwen` installed -> creates both instances.
        seed_with(&db, &marker, "1700000000", |kind| {
            matches!(kind, "pi" | "qwen").then(|| PathBuf::from(format!("/usr/local/bin/{kind}")))
        })
        .map_err(|e| e.message)?;

        let rows = all(
            &db,
            "SELECT id,kind,display_name,enabled FROM provider_instances ORDER BY id",
            [],
        )
        .map_err(|e| e.message)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(string(&rows[0], "id"), "pi");
        assert_eq!(string(&rows[0], "display_name"), "Pi");
        assert_eq!(string(&rows[1], "id"), "qwen");
        assert_eq!(string(&rows[1], "display_name"), "Qwen Code");

        // User manually deletes `pi`; later `opencode` is installed.
        db.execute("DELETE FROM provider_instances WHERE id='pi'", [])?;
        seed_with(&db, &marker, "1700000001", |kind| {
            matches!(kind, "pi" | "qwen" | "opencode")
                .then(|| PathBuf::from(format!("/usr/local/bin/{kind}")))
        })
        .map_err(|e| e.message)?;

        let after =
            all(&db, "SELECT id FROM provider_instances ORDER BY id", []).map_err(|e| e.message)?;
        let ids: Vec<&str> = after.iter().map(|r| string(r, "id")).collect();
        // `opencode` is auto-added; deleted `pi` is NOT resurrected.
        assert_eq!(ids, vec!["opencode", "qwen"]);
        Ok(())
    }
}
