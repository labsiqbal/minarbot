use super::*;
use axum::body::{Body, Bytes};
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::io::AsyncReadExt;

static BUSY: AtomicBool = AtomicBool::new(false);
const CHUNK_BYTES: usize = 64 * 1024;

struct Snapshot {
    directory: PathBuf,
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
        BUSY.store(false, Ordering::Release);
    }
}

pub async fn handle(state: &AppState, req: Request) -> Result<Response> {
    if req.method() != Method::POST {
        return Err(error(404, "Route not found."));
    }
    mutation(state, &req)?;
    let input = body(req, 64000).await?;
    if !input.is_object() {
        return Err(error(400, "JSON object is required."));
    }
    if !valid_id(text(&input, "id")) {
        return Err(error(400, "Invalid request ID."));
    }
    if !keys(&input, &["id", "confirmed"]) || input["confirmed"] != true {
        return Err(error(
            400,
            "Confirmation is required for sensitive backup data.",
        ));
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(error(
            409,
            "Backup is being created. Try again after it finishes.",
        ));
    }
    let snapshot = Snapshot {
        directory: std::env::temp_dir().join(format!("minarbot-backup-{}", uuid::Uuid::new_v4())),
    };
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&snapshot.directory)
        .map_err(|_| Failure::storage())?;
    let file = snapshot.directory.join(minarbot_launcher::DATABASE_NAME);
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)
        .map_err(|_| Failure::storage())?;

    let database = state.database.clone();
    let now = state.config.now();
    let destination = file.clone();
    crate::supervisor::spawn_blocking("backup", move || -> Result<()> {
        let db = database.lock().map_err(|_| Failure::storage())?;
        db.connection
            .backup(rusqlite::MAIN_DB, &destination, None::<fn(rusqlite::backup::Progress)>)?;
        let backup = Connection::open(&destination)?;
        backup.execute_batch("CREATE TABLE IF NOT EXISTS minarbot_backup(format TEXT NOT NULL,version INTEGER NOT NULL,created TEXT NOT NULL) STRICT;DELETE FROM minarbot_backup;")?;
        let (format, version) = minarbot_launcher::data_format::WORKSPACE_BACKUP;
        backup.execute(
            "INSERT INTO minarbot_backup VALUES(?,?,?)",
            rusqlite::params![format, version, timestamp(&backup, now)?],
        )?;
        Ok(())
    })
    .await
    .map_err(|_| Failure::storage())??;

    let length = tokio::fs::metadata(&file)
        .await
        .map_err(|_| Failure::storage())?
        .len();
    let reader = tokio::fs::File::open(&file)
        .await
        .map_err(|_| Failure::storage())?;
    let stream =
        futures_util::stream::try_unfold((reader, snapshot), |(mut reader, snapshot)| async move {
            let mut chunk = vec![0u8; CHUNK_BYTES];
            let read = reader.read(&mut chunk).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            chunk.truncate(read);
            Ok(Some((Bytes::from(chunk), (reader, snapshot))))
        });

    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/vnd.sqlite3")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"minarbot-workspace.sqlite\"",
        )
        .header(header::CONTENT_LENGTH, length.to_string())
        .body(Body::from_stream(stream))
        .map_err(|_| Failure::storage())
}
