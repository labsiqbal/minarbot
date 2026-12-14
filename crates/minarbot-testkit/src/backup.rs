//! Workspace backups through `POST /api/backup` and restores through
//! `minarbot-server restore workspace`.

use crate::{server::server_binary, Result, Server, TestRoot};
use serde_json::{json, Value};
use std::{path::Path, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

/// The passphrase the kit's backups are sealed with.
pub const PASSPHRASE: &str = "kit backup passphrase";

/// Download a confirmed workspace backup sealed with [`PASSPHRASE`].
pub async fn download(app: &Server) -> Result<Vec<u8>> {
    download_with(app, PASSPHRASE).await
}

/// Download a confirmed workspace backup sealed with `passphrase`: the server
/// prepares it and answers with a single-use link, which streams the file.
pub async fn download_with(app: &Server, passphrase: &str) -> Result<Vec<u8>> {
    let response = app
        .request(reqwest::Method::POST, "/api/backup")?
        .header("Content-Type", "application/json")
        .body(
            json!({"id": crate::new_id(), "confirmed": true, "passphrase": passphrase}).to_string(),
        )
        .send()
        .await?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await?.to_vec();
    if status != 200 {
        return Err(format!(
            "POST /api/backup: HTTP {status}: {}",
            String::from_utf8_lossy(&bytes)
        )
        .into());
    }
    let prepared: Value = serde_json::from_slice(&bytes)?;
    let link = prepared["download"]
        .as_str()
        .ok_or_else(|| format!("POST /api/backup: no download link in {prepared}"))?;
    let response = app.client()?.get(app.url(link)).send().await?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await?.to_vec();
    if status != 200 {
        return Err(format!(
            "GET {link}: HTTP {status}: {}",
            String::from_utf8_lossy(&bytes)
        )
        .into());
    }
    Ok(bytes)
}

/// How a restore is given the passphrase.
#[derive(Clone, Copy)]
pub enum Passphrase<'a> {
    /// Written to the restore's standard input.
    Given(&'a str),
    /// `--without-passphrase`: the secrets are cleared for re-entry.
    Without,
}

/// Runs `minarbot-server restore workspace <backup> --db <destination>` and
/// returns its exit status and JSON result, whatever they are.
pub async fn restore_attempt(
    backup: &Path,
    destination: &Path,
    passphrase: Passphrase<'_>,
) -> Result<(i32, Value)> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut command = Command::new(server_binary(None)?);
    command
        .arg("restore")
        .arg("workspace")
        .arg(backup)
        .arg("--db")
        .arg(destination);
    if let Passphrase::Without = passphrase {
        command.arg("--without-passphrase");
    }
    let mut child = command
        .env_clear()
        .env("PATH", crate::server::HERMETIC_PATH)
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Passphrase::Given(passphrase) = passphrase {
            // A restore of an old backup reads no passphrase and may exit first.
            crate::input_written(stdin.write_all(format!("{passphrase}\n").as_bytes()).await)?;
        }
    }
    let output = child.wait_with_output().await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(stdout.trim()).map_err(|error| {
        format!(
            "restore printed no JSON ({error}): {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })?;
    let code = output.status.code().unwrap_or(-1);
    if value["exitCode"] != code {
        return Err(format!("restore exit status {code} differs from {value}").into());
    }
    Ok((code, value))
}

/// `minarbot-server restore workspace <backup> --db <destination>` with the
/// kit's [`PASSPHRASE`]; it must succeed.
pub async fn restore_workspace(backup: &Path, destination: &Path) -> Result<Value> {
    restore_with(backup, destination, Passphrase::Given(PASSPHRASE)).await
}

/// A restore that must succeed.
pub async fn restore_with(
    backup: &Path,
    destination: &Path,
    passphrase: Passphrase<'_>,
) -> Result<Value> {
    let (code, value) = restore_attempt(backup, destination, passphrase).await?;
    if code != 0 {
        return Err(format!("restore failed with status {code}: {value}").into());
    }
    Ok(value)
}

/// Back up `app` and restore the backup into the database of a fresh root.
pub async fn restore_into_new_root(app: &Server) -> Result<TestRoot> {
    let bytes = download(app).await?;
    let root = TestRoot::new()?;
    let file = root.path().join("backup.tar");
    std::fs::write(&file, bytes)?;
    restore_workspace(&file, &root.database()).await?;
    Ok(root)
}

/// Snapshot a stopped server's database into `file` the way the former
/// `workspaceSnapshot` did: an SQLite copy stamped as a workspace backup
/// (canonical schemas also record their authority generation and owner).
pub fn workspace_snapshot(source: &Path, file: &Path) -> Result<()> {
    let database = crate::db::Fixture::open(source)?;
    database.execute("VACUUM INTO ?", [file.to_string_lossy()])?;
    drop(database);
    let snapshot = crate::db::Fixture::open(file)?;
    snapshot.execute_batch(
        "CREATE TABLE IF NOT EXISTS minarbot_backup (format TEXT NOT NULL,version INTEGER NOT NULL,created TEXT NOT NULL) STRICT;
        DELETE FROM minarbot_backup;",
    )?;
    snapshot.execute(
        "INSERT INTO minarbot_backup VALUES ('minarbot-workspace',1,'2026-11-25T00:00:00.000Z')",
        [],
    )?;
    let migrations: i64 = snapshot.scalar(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='schema_migrations'",
        [],
    )?;
    let version: i64 = if migrations == 0 {
        0
    } else {
        snapshot.scalar("SELECT coalesce(max(version),0) FROM schema_migrations", [])?
    };
    if version > 0 {
        let generation: String =
            snapshot.scalar("SELECT generation FROM authority_state WHERE id=1", [])?;
        snapshot.execute_batch(
            "UPDATE minarbot_backup SET format='minarbot-canonical-v6',version=6;
            CREATE TABLE IF NOT EXISTS minarbot_backup_authority(generation TEXT NOT NULL,owner_account TEXT REFERENCES accounts(id)) STRICT;",
        )?;
        let owners = snapshot.rows("SELECT DISTINCT account FROM projects", [])?;
        let owner = match owners.as_slice() {
            [one] => one["account"].as_str().map(str::to_owned),
            [] => None,
            _ => return Err("Canonical backup requires its recorded owner".into()),
        };
        snapshot.execute_batch("DELETE FROM minarbot_backup_authority")?;
        snapshot.execute(
            "INSERT INTO minarbot_backup_authority VALUES (?,?)",
            (generation, owner),
        )?;
    }
    Ok(())
}
