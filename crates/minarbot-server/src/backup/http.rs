//! `/api/backup`: what a backup holds, taking one, and clearing secrets whose
//! key is gone.
//!
//! Taking a backup has two steps so a browser can save a backup of any size
//! straight to disk: `POST /api/backup` copies the database and seals the keys,
//! then answers with a single-use link; `GET /api/backup/file/<token>` streams
//! the backup file. A link that is not fetched within ten minutes is dropped.
//!
//! A backup is taken without holding the server's database lock: `VACUUM INTO`
//! runs on its own read connection, which sees one committed moment while the
//! server keeps reading and writing. The copy is staged in the data folder and
//! streamed out with the agent folders, which are read after it.

use super::{archive, clear, folders, keys, seal};
use crate::files::{
    body, error, keys as allowed_keys, mutation, text, timestamp, valid_id, Result,
};
use crate::{web::Failure, AppState};
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{header, Method},
    response::Response,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    fs::{self, DirBuilder},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;

static BUSY: AtomicBool = AtomicBool::new(false);
/// The prepared backup waiting for its download, with the link's token.
static READY: crate::sync::Mutex<Option<(String, Prepared)>> = crate::sync::Mutex::new(None);
const FILE_NAME: &str = "minarbot-backup.tar";
const CHUNK_BYTES: usize = 256 * 1024;
const LINK_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);
pub const FILE_ROUTE: &str = "/api/backup/file/";

pub const LEAVES_OUT: [&str; 5] = [
    "The engines' own folders with their sign-ins: sign the engines in again",
    "Folders outside the data folder that agents were given",
    "Swarm working copies",
    "Push notification credentials and settings from the server's environment",
    "Downloaded memory and voice models, which download again",
];

fn data_folder(state: &AppState) -> Result<PathBuf> {
    let parent = state
        .config
        .database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::canonicalize(parent).map_err(|_| Failure::storage())
}

struct Staging {
    directory: PathBuf,
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
        BUSY.store(false, Ordering::Release);
    }
}

fn busy() -> Failure {
    error(409, "Backup is being created. Try again after it finishes.")
}

/// Copies the database as one committed moment into the staging folder,
/// through a read connection of its own, and marks the copy as a backup.
fn snapshot(database: &Path, target: &Path, created: &str) -> crate::db::Result<()> {
    let source = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    source.busy_timeout(std::time::Duration::from_secs(30))?;
    let path = target
        .to_str()
        .ok_or("The data folder's path is not valid text.")?;
    // The copy returns free pages to the disk even when the live file was
    // made before that, so a restore brings it to an older database. A file
    // that has it already passes it on as it is.
    let mode: i64 = source.pragma_query_value(None, "auto_vacuum", |row| row.get(0))?;
    if mode == 0 {
        source.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
    }
    source.execute("VACUUM INTO ?", [path])?;
    drop(source);
    let copy = Connection::open(target)?;
    copy.execute_batch("CREATE TABLE IF NOT EXISTS minarbot_backup(format TEXT NOT NULL,version INTEGER NOT NULL,created TEXT NOT NULL) STRICT;DELETE FROM minarbot_backup;")?;
    copy.execute(
        "INSERT INTO minarbot_backup VALUES(?,?,?)",
        rusqlite::params![archive::FORMAT, archive::VERSION, created],
    )?;
    Ok(())
}

fn free_bytes(folder: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(folder).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

async fn summary(state: &AppState) -> Result<Value> {
    let data = data_folder(state)?;
    let database = fs::metadata(&state.config.database)
        .map(|m| m.len())
        .unwrap_or(0);
    let agent_files =
        crate::supervisor::spawn_blocking("backup size", move || folders::measure(&data))
            .await
            .map_err(|_| Failure::storage())?
            .map_err(|_| {
                error(
                    409,
                    "The agent folders cannot be read. Check their permissions.",
                )
            })?;
    let unreadable = keys::unreadable(state)?;
    let reenter = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        clear::reentry(&guard.connection)?
    };
    Ok(json!({
        "databaseBytes": database,
        "agentFiles": {"files": agent_files.files, "bytes": agent_files.bytes, "skipped": agent_files.skipped},
        "leavesOut": LEAVES_OUT,
        "unreadable": unreadable,
        "reenter": reenter,
    }))
}

/// Sends what the backup writer produces to the response in bounded chunks.
struct Channel {
    sender: mpsc::Sender<io::Result<Bytes>>,
    buffer: Vec<u8>,
}
impl Write for Channel {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() >= CHUNK_BYTES {
            self.flush()?;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::take(&mut self.buffer));
        self.sender
            .blocking_send(Ok(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "The download stopped."))
    }
}

struct Prepared {
    staging: Staging,
    manifest: Vec<u8>,
    keys: Vec<u8>,
    data: PathBuf,
}

fn produce(prepared: Prepared, sender: mpsc::Sender<io::Result<Bytes>>) {
    let Prepared {
        staging,
        manifest,
        keys,
        data,
    } = prepared;
    let channel = Channel {
        sender: sender.clone(),
        buffer: Vec::with_capacity(CHUNK_BYTES),
    };
    let result = (|| -> io::Result<()> {
        let mut writer = archive::Writer::new(channel);
        writer.bytes(archive::MANIFEST, &manifest)?;
        writer.bytes(archive::KEYS, &keys)?;
        let database = fs::File::open(staging.directory.join(archive::DATABASE))?;
        let size = database.metadata()?.len();
        writer.file(archive::DATABASE, 0o600, 0, size, database)?;
        folders::write(&data, &mut writer)?;
        let mut channel = writer.finish()?;
        channel.flush()
    })();
    if let Err(failure) = result {
        eprintln!("[backup] The backup stopped: {failure}");
        let _ = sender.blocking_send(Err(failure));
    }
    drop(staging);
}

async fn prepare(state: &AppState, input: &Value) -> Result<Value> {
    let passphrase = text(input, "passphrase");
    if !seal::valid_passphrase(passphrase) {
        return Err(error(400, "Choose a passphrase of at least 8 characters."));
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(busy());
    }
    let data = data_folder(state).inspect_err(|_| BUSY.store(false, Ordering::Release))?;
    let staging = Staging {
        directory: data.join(format!(".minarbot-backup-{}", uuid::Uuid::new_v4())),
    };
    DirBuilder::new()
        .mode(0o700)
        .create(&staging.directory)
        .map_err(|_| Failure::storage())?;
    let needed = fs::metadata(&state.config.database)
        .map(|m| m.len())
        .unwrap_or(0);
    if free_bytes(&data).is_some_and(|free| free < needed) {
        return Err(error(
            507,
            "There is not enough free space in the data folder to take a backup. Free space at least the size of the database and try again.",
        ));
    }
    let created = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        timestamp(&guard.connection, state.config.now())?
    };
    let manifest = json!({
        "format": archive::FORMAT, "version": archive::VERSION, "created": created,
        "dataFolder": data, "keys": "sealed", "leavesOut": LEAVES_OUT,
    })
    .to_string()
    .into_bytes();
    let bundle = keys::collect(state)?;
    let database = state.config.database.clone();
    let target = staging.directory.join(archive::DATABASE);
    let passphrase = zeroize::Zeroizing::new(passphrase.to_owned());
    let context = manifest.clone();
    let sealed =
        crate::supervisor::spawn_blocking("backup", move || -> crate::db::Result<Vec<u8>> {
            snapshot(&database, &target, &created)?;
            let sealed =
                seal::seal(&passphrase, &context, &bundle).map_err(|_| "Sealing failed.")?;
            Ok(sealed.to_string().into_bytes())
        })
        .await
        .map_err(|_| Failure::storage())?
        .map_err(|failure| {
            eprintln!("[backup] The database copy failed: {failure}");
            Failure::storage()
        })?;
    let prepared = Prepared {
        staging,
        manifest,
        keys: sealed,
        data,
    };
    let mut token = [0u8; 32];
    getrandom::getrandom(&mut token).map_err(|_| Failure::storage())?;
    let token = archive::hex(&token);
    *READY.lock() = Some((token.clone(), prepared));
    let expiring = token.clone();
    crate::supervisor::spawn("backup link", async move {
        tokio::time::sleep(LINK_LIFETIME).await;
        let mut ready = READY.lock();
        if ready.as_ref().is_some_and(|(token, _)| *token == expiring) {
            *ready = None;
        }
    });
    Ok(json!({"download": format!("{FILE_ROUTE}{token}"), "name": FILE_NAME}))
}

/// Streams the prepared backup behind `token`, once.
fn stream(token: &str) -> Result<Response> {
    let prepared = {
        let mut ready = READY.lock();
        match ready.take() {
            Some((expected, prepared)) if expected == token => prepared,
            other => {
                *ready = other;
                return Err(error(
                    404,
                    "This backup link has expired. Create the backup again.",
                ));
            }
        }
    };
    let (sender, receiver) = mpsc::channel::<io::Result<Bytes>>(4);
    crate::supervisor::spawn_blocking("backup", move || produce(prepared, sender));
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    });
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/x-tar")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{FILE_NAME}\""),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .map_err(|_| Failure::storage())
}

pub async fn handle(state: &AppState, req: Request) -> Result<Response> {
    let path = req.uri().path().to_owned();
    if req.method() == Method::GET && path == "/api/backup" {
        crate::files::origin(state, &req)?;
        return Ok(crate::json_response(200, summary(state).await?));
    }
    if let Some(token) = path.strip_prefix(FILE_ROUTE) {
        if req.method() != Method::GET {
            return Err(error(404, "Route not found."));
        }
        crate::files::origin(state, &req)?;
        return stream(token);
    }
    if req.method() != Method::POST {
        return Err(error(404, "Route not found."));
    }
    mutation(state, &req)?;
    let input = body(req, 64000).await?;
    if !input.is_object() || !valid_id(text(&input, "id")) {
        return Err(error(400, "Invalid request ID."));
    }
    match path.as_str() {
        "/api/backup" => {
            if !allowed_keys(&input, &["id", "confirmed", "passphrase"])
                || input["confirmed"] != true
            {
                return Err(error(
                    400,
                    "Confirmation is required for sensitive backup data.",
                ));
            }
            Ok(crate::json_response(200, prepare(state, &input).await?))
        }
        "/api/backup/clear" => {
            if !allowed_keys(&input, &["id", "confirmed"]) || input["confirmed"] != true {
                return Err(error(400, "Confirmation is required to clear secrets."));
            }
            keys::clear_unreadable(state)?;
            Ok(crate::json_response(200, summary(state).await?))
        }
        "/api/backup/dismiss" => {
            if !allowed_keys(&input, &["id"]) {
                return Err(error(400, "Invalid request."));
            }
            {
                let guard = state.database.lock().map_err(|_| Failure::storage())?;
                clear::dismiss(&guard.connection)?;
            }
            Ok(crate::json_response(200, summary(state).await?))
        }
        _ => Err(error(404, "Route not found.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_returns_free_pages_to_the_disk_whatever_the_file_it_copies() -> crate::db::Result<()>
    {
        let folder = std::env::temp_dir().join(format!("minarbot-backup-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&folder)?;
        for (name, mode) in [("before", 0), ("current", 2)] {
            let live = folder.join(format!("{name}.sqlite"));
            {
                let db = Connection::open(&live)?;
                db.execute_batch(&format!(
                    "PRAGMA auto_vacuum={mode}; PRAGMA journal_mode=WAL; CREATE TABLE kept(value TEXT); INSERT INTO kept VALUES('saved')"
                ))?;
            }
            let copy = folder.join(format!("{name}-backup.sqlite"));
            snapshot(&live, &copy, "2026-12-15T00:00:00Z")?;
            let copied = Connection::open(&copy)?;
            let mode: i64 = copied.pragma_query_value(None, "auto_vacuum", |row| row.get(0))?;
            assert_eq!(mode, 2, "{name}");
            let kept: String = copied.query_row("SELECT value FROM kept", [], |row| row.get(0))?;
            assert_eq!(kept, "saved");
        }
        fs::remove_dir_all(folder)?;
        Ok(())
    }
}
