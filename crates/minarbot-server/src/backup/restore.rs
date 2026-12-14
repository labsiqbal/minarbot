//! Restores a backup file into an empty folder: the database, the keys (with
//! the passphrase) and the agent folders, published only after the whole file
//! has been read and its checksum matched.

use super::{
    archive::{self, Kind, Reader},
    folders, keys, seal,
};
use crate::{db, restore};
use rusqlite::{params, Connection};
use rustix::fs::{mkdirat, openat, symlinkat, Mode, OFlags, RawMode};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroizing;

pub const WRONG_PASSPHRASE: &str = "The passphrase does not open this backup. Enter the passphrase chosen when the backup was taken, or restore without it and enter the secrets again.";

/// Whether `source` is a backup file of format 2 or later, as opposed to the
/// single SQLite file earlier releases wrote.
pub fn is_archive(source: &Path) -> io::Result<bool> {
    let mut start = [0u8; 16];
    let mut file = File::open(source)?;
    let mut read = 0;
    while read < start.len() {
        match file.read(&mut start[read..])? {
            0 => break,
            count => read += count,
        }
    }
    Ok(start != *b"SQLite format 3\0")
}

fn valid_folder_path(name: &str) -> bool {
    let mut parts = name.split('/');
    parts.next() == Some(folders::ROOT)
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\0'))
}

/// Opens (creating as needed) each parent directory of `name` under `root`
/// without following a link, and returns it with the last component.
fn parent<'a>(root: &File, name: &'a str) -> io::Result<(File, &'a str)> {
    let (directories, last) = name.rsplit_once('/').unwrap_or(("", name));
    let mut current = root.try_clone()?;
    for part in directories.split('/').filter(|p| !p.is_empty()) {
        match mkdirat(&current, part, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        current = openat(
            &current,
            part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into();
    }
    Ok((current, last))
}

/// The owner's permission bits of an archive entry, and never fewer than
/// `least`. The archive records a mode as `u32`; the platform's own mode type
/// is narrower on macOS.
fn owner(mode: u32, least: Mode) -> Mode {
    Mode::from_bits_truncate((mode & 0o700) as RawMode) | least
}

fn extract(
    root: &File,
    entry: &mut (impl Read + ?Sized),
    name: &str,
    kind: Kind,
    mode: u32,
    link: &[u8],
) -> io::Result<()> {
    let (directory, last) = parent(root, name)?;
    match kind {
        Kind::Directory => match mkdirat(&directory, last, owner(mode, Mode::RWXU)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => Ok(()),
            Err(error) => Err(error.into()),
        },
        Kind::File => {
            let mut file: File = openat(
                &directory,
                last,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                owner(mode, Mode::RUSR | Mode::WUSR),
            )?
            .into();
            io::copy(entry, &mut file)?;
            Ok(())
        }
        Kind::Link => {
            let target = std::str::from_utf8(link).map_err(|_| archive::invalid())?;
            symlinkat(target, &directory, last)?;
            Ok(())
        }
    }
}

/// Rewrites paths stored under the backup's data folder to the restored one.
fn move_paths(db: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    if old.is_empty() || old == new {
        return Ok(());
    }
    for (table, column) in [
        ("workspace_checkpoints", "directory"),
        ("agent_delete_checkpoints", "directory"),
        ("provider_instances", "home_path"),
        ("provider_instances", "shadow_home_path"),
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
            [table],
            |row| row.get(0),
        )?;
        if exists {
            db.execute(
                &format!("UPDATE {table} SET {column}=?2||substr({column},length(?1)+1) WHERE {column}=?1 OR substr({column},1,length(?1)+1)=?1||'/'"),
                params![old, new],
            )?;
        }
    }
    Ok(())
}

/// Restores `source` into the new database `target`. Without a passphrase the
/// keys stay in the file and every secret they protect is cleared.
pub fn archive(
    source: &Path,
    target: &Path,
    passphrase: Option<Zeroizing<String>>,
) -> db::Result<Value> {
    let folder = restore::check_target(target)?;
    let folder = fs::canonicalize(&folder)?;
    let target_name = target
        .file_name()
        .ok_or("Restore target needs a file name.")?;
    let staging = restore::staging(&folder)?;
    let root: File = openat(
        rustix::fs::CWD,
        &staging.0,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into();
    let mut reader = Reader::new(BufReader::with_capacity(1 << 20, File::open(source)?));
    let mut walk = reader.walk()?;
    let manifest_bytes = {
        let mut entry = walk.next()?.ok_or_else(archive::invalid)?;
        if entry.name != archive::MANIFEST {
            return Err(archive::invalid().into());
        }
        entry.small()?
    };
    let manifest: Value =
        serde_json::from_slice(&manifest_bytes).map_err(|_| archive::invalid())?;
    let version = manifest["version"].as_i64().unwrap_or(0);
    if manifest["format"] != archive::FORMAT {
        return Err("This file is not a Minarbot backup.".into());
    }
    if version > archive::VERSION {
        return Err(format!("This backup was made by a newer Minarbot (backup format {version}). Update Minarbot, then restore it.").into());
    }
    if version != archive::VERSION {
        return Err("Unsupported Minarbot backup format.".into());
    }
    let sealed = {
        let mut entry = walk.next()?.ok_or_else(archive::invalid)?;
        if entry.name != archive::KEYS {
            return Err(archive::invalid().into());
        }
        entry.small()?
    };
    let bundle = match &passphrase {
        Some(passphrase) => {
            let section: Value = serde_json::from_slice(&sealed).map_err(|_| archive::invalid())?;
            match seal::open(passphrase, &manifest_bytes, &section) {
                Ok(bundle) => Some(bundle),
                Err(seal::OpenError::WrongPassphrase) => {
                    // The keys fail to open the same way when their bytes are
                    // damaged: only a whole, unchanged file means a wrong passphrase.
                    while walk.next()?.is_some() {}
                    return Err(WRONG_PASSPHRASE.into());
                }
                Err(seal::OpenError::Invalid) => return Err(archive::invalid().into()),
            }
        }
        None => None,
    };
    let staged = staging.0.join("backup.sqlite");
    {
        let mut entry = walk.next()?.ok_or_else(archive::invalid)?;
        if entry.name != archive::DATABASE || entry.kind != Kind::File {
            return Err(archive::invalid().into());
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)?;
        io::copy(&mut entry, &mut file)?;
        file.sync_all()?;
    }
    let mut agent_folders = false;
    while let Some(mut entry) = walk.next()? {
        if !valid_folder_path(&entry.name) {
            return Err(archive::invalid().into());
        }
        agent_folders = true;
        let (name, kind, mode, link) = (
            entry.name.clone(),
            entry.kind,
            entry.mode,
            entry.link.clone(),
        );
        extract(&root, &mut entry, &name, kind, mode, &link)?;
    }
    let installed = match &bundle {
        Some(bundle) => keys::install(
            bundle,
            &staging.0,
            target_name,
            minarbot_launcher::channel::Channel::from_env()?,
        )?,
        None => keys::Installed::default(),
    };
    let connection = Connection::open(&staged)?;
    if restore::verify(&connection, false, archive::VERSION)? {
        return Err("Unsupported Minarbot backup format.".into());
    }
    let reenter = {
        let tx = connection.unchecked_transaction()?;
        restore::settle_local(&tx, &installed)?;
        move_paths(
            &tx,
            manifest["dataFolder"].as_str().unwrap_or_default(),
            &folder.to_string_lossy(),
        )?;
        let reenter = super::clear::reentry(&tx)?;
        tx.commit()?;
        reenter
    };
    drop(connection);
    let mut moved = Vec::new();
    for key in &super::clear::FILE_KEYS {
        if installed.files.contains(key.suffix) {
            moved.push(minarbot_launcher::files::sidecar(
                Path::new(target_name),
                key.suffix,
            ));
        }
    }
    for name in [".local-keyring.key", "local-keyring.json"] {
        if staging.0.join(name).exists() {
            moved.push(name.into());
        }
    }
    if agent_folders {
        moved.push(folders::ROOT.into());
    }
    for name in &moved {
        fs::rename(staging.0.join(name), folder.join(name))?;
    }
    restore::publish(&staged, target, &folder)?;
    drop(staging);
    Ok(json!({
        "state": "restored",
        "keys": if bundle.is_some() { "restored" } else { "left out" },
        "reenter": reenter,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_inside_the_agent_folders_are_restored() {
        assert!(valid_folder_path("agent-workspaces/a/b.txt"));
        assert!(!valid_folder_path("agent-workspaces/../secret"));
        assert!(!valid_folder_path("/etc/passwd"));
        assert!(!valid_folder_path("database.sqlite"));
        assert!(!valid_folder_path("agent-workspaces//b"));
        assert!(!valid_folder_path("agent-workspaces/./b"));
    }
}
