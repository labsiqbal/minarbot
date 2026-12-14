//! The keys that decrypt stored secrets: gathered into a backup, put in place
//! by a restore, and guarded so a missing one is reported instead of replaced.
//!
//! Seven keys are files beside the database ([`FILE_KEYS`]). The Vault key and
//! the hub link's identity keys live in the system keyring, or in the data
//! folder's own keyring store (`.local-keyring.key` and `local-keyring.json`)
//! where there is no system keyring. A backup carries all of them sealed under
//! the owner's passphrase; a restore writes the file keys beside the restored
//! database and the keyring keys into the restored folder's keyring store,
//! which every host reads when its system keyring has no such entry.

use super::clear::{self, FILE_KEYS};
use crate::{operator_file, web::Failure, AppState};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub const HUB_KEYS: [&str; 3] = ["installation", "node-signing", "node-encryption"];

pub fn hub_service(installation: &str) -> String {
    format!("minarbot/installation/{installation}")
}

fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    minarbot_launcher::files::sidecar(database, suffix)
}

/// The key file's name as the owner sees it beside the database.
pub fn file_name(database: &Path, suffix: &str) -> String {
    sidecar(database, suffix)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| suffix.to_owned())
}

/// The answer when a key file is missing while secrets sealed with it exist.
pub fn missing(database: &Path, suffix: &str) -> Failure {
    let protects = clear::file_key(suffix).map_or("Stored secrets", |key| key.protects);
    Failure::new(
        409,
        "key_missing",
        format!(
            "{protects} cannot be read: the key file {} is missing. Put the file back beside the database, or clear them in Settings > Backup & restore and enter them again.",
            file_name(database, suffix)
        ),
    )
}

/// Keeps a missing-key answer and replaces any other failure with `other`.
pub fn keep_missing(failure: Failure, other: impl FnOnce() -> Failure) -> Failure {
    if failure.code == "key_missing" {
        failure
    } else {
        other()
    }
}

fn read_only(database: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

/// Called before a store makes its key file. Refuses while data sealed with
/// an earlier key exists, because a new key would leave that data unreadable
/// for good. It reads through its own connection, so callers may hold the
/// server's database lock.
pub fn may_create(database: &Path, suffix: &str) -> Result<(), Failure> {
    if sidecar(database, suffix).exists() {
        return Ok(());
    }
    let db = read_only(database).map_err(|_| Failure::storage())?;
    if clear::holds(&db, suffix).map_err(|_| Failure::storage())? {
        return Err(missing(database, suffix));
    }
    Ok(())
}

/// Whether a stored value can be decrypted at all, or its key file is gone.
pub fn present(database: &Path, suffix: &str) -> bool {
    sidecar(database, suffix).exists()
}

fn read_file_key(database: &Path, suffix: &str) -> Option<Zeroizing<Vec<u8>>> {
    let path = sidecar(database, suffix);
    let directory = operator_file::open_directory(path.parent()?).ok()?;
    let file = operator_file::file_at(&directory, path.file_name()?).ok()?;
    if !operator_file::private(&file) {
        return None;
    }
    operator_file::bounded_read(file, 32)
        .ok()
        .filter(|bytes| bytes.len() == 32)
        .map(Zeroizing::new)
}

/// What a backup carries: every key that is present, as JSON for sealing.
pub fn collect(state: &AppState) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let database = &state.config.database;
    let mut files = Map::new();
    for key in &FILE_KEYS {
        if let Some(bytes) = read_file_key(database, key.suffix) {
            files.insert(key.suffix.into(), json!(B64.encode(bytes.as_slice())));
        }
    }
    let (vault_name, hub) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        (
            clear::vault_key_name(db).map_err(|_| Failure::storage())?,
            clear::hub_installation(db).map_err(|_| Failure::storage())?,
        )
    };
    let store = &state.config.remaining_data;
    let vault = vault_name.and_then(|name| {
        let value = store.read(&name, false).ok().flatten()?;
        Some(json!({"name": name, "value": value}))
    });
    let hub = hub.map(|installation| {
        let service = hub_service(&installation);
        let entries: Map<String, Value> = HUB_KEYS
            .iter()
            .filter_map(|name| {
                let value = crate::local_keyring::get(state, &service, name)
                    .ok()
                    .flatten()?;
                Some(((*name).to_owned(), json!(value)))
            })
            .collect();
        json!({"installation": installation, "entries": entries})
    });
    let bundle = json!({"files": files, "vault": vault, "hub": hub});
    Ok(Zeroizing::new(bundle.to_string().into_bytes()))
}

/// The keys a restore put in place.
#[derive(Default)]
pub struct Installed {
    pub files: BTreeSet<String>,
    pub vault: bool,
    pub hub: bool,
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Writes the keys of an opened bundle into `folder`, beside the database file
/// named `database`, for the Vault service of this host's `channel`.
pub fn install(
    bundle: &[u8],
    folder: &Path,
    database: &std::ffi::OsStr,
    channel: minarbot_launcher::channel::Channel,
) -> crate::db::Result<Installed> {
    let bundle: Value =
        serde_json::from_slice(bundle).map_err(|_| "The backup's keys are damaged.")?;
    let mut installed = Installed::default();
    let target = folder.join(database);
    if let Some(files) = bundle["files"].as_object() {
        for (suffix, value) in files {
            if clear::file_key(suffix).is_none() {
                continue;
            }
            let bytes = Zeroizing::new(
                value
                    .as_str()
                    .and_then(|v| B64.decode(v).ok())
                    .filter(|b| b.len() == 32)
                    .ok_or("The backup's keys are damaged.")?,
            );
            write_private(&sidecar(&target, suffix), &bytes)?;
            installed.files.insert(suffix.clone());
        }
    }
    if let (Some(name), Some(value)) = (
        bundle["vault"]["name"].as_str(),
        bundle["vault"]["value"].as_str(),
    ) {
        crate::local_keyring::write(folder, channel.vault_keyring_service(), name, value)?;
        installed.vault = true;
    }
    if let (Some(installation), Some(entries)) = (
        bundle["hub"]["installation"].as_str(),
        bundle["hub"]["entries"].as_object(),
    ) {
        let service = hub_service(installation);
        for (name, value) in entries {
            if let (true, Some(value)) = (HUB_KEYS.contains(&name.as_str()), value.as_str()) {
                crate::local_keyring::write(folder, &service, name, value)?;
            }
        }
        installed.hub = HUB_KEYS.iter().all(|name| entries.contains_key(*name));
    }
    Ok(installed)
}

/// Clears every secret whose key is not in `installed`.
pub fn clear_missing(db: &Connection, installed: &Installed) -> rusqlite::Result<()> {
    for key in &FILE_KEYS {
        if !installed.files.contains(key.suffix) && clear::holds(db, key.suffix)? {
            clear::clear(db, key.suffix)?;
        }
    }
    if !installed.vault && clear::holds_vault(db)? {
        clear::clear_vault(db)?;
    }
    if !installed.hub && clear::holds_hub(db)? {
        clear::clear_hub(db)?;
    }
    Ok(())
}

/// The keys this server is missing while it holds secrets sealed with them.
/// A Vault key that is only locked away (the system keyring is locked) is not
/// missing.
pub fn unreadable(state: &AppState) -> Result<Vec<Value>, Failure> {
    let database = &state.config.database;
    let (held, vault_name, vault_held) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let held = FILE_KEYS
            .iter()
            .filter(|key| !present(database, key.suffix))
            .filter_map(|key| match clear::holds(db, key.suffix) {
                Ok(true) => Some(Ok(key)),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<rusqlite::Result<Vec<_>>>()?;
        (held, clear::vault_key_name(db)?, clear::holds_vault(db)?)
    };
    let mut missing: Vec<Value> = held
        .into_iter()
        .map(|key| json!({"key": key.suffix, "file": file_name(database, key.suffix), "protects": key.protects}))
        .collect();
    if vault_held {
        let gone = match vault_name {
            Some(name) => matches!(state.config.remaining_data.read(&name, false), Ok(None)),
            None => true,
        };
        if gone {
            missing.push(json!({"key": "vault", "protects": clear::VAULT}));
        }
    }
    Ok(missing)
}

/// Clears the secrets of every key [`unreadable`] reports.
pub fn clear_unreadable(state: &AppState) -> Result<(), Failure> {
    let keys = unreadable(state)?;
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let tx = db.unchecked_transaction()?;
    for key in &keys {
        match key["key"].as_str() {
            Some("vault") => clear::clear_vault(&tx)?,
            Some(suffix) => clear::clear(&tx, suffix)?,
            None => {}
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
