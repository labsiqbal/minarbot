//! Identifies SQLite files that hold data in the current Minarbot format.
use rusqlite::Connection;

/// SQLite `application_id` stamped on every Minarbot database ("MNR1").
pub const APPLICATION_ID: i64 = 0x4d4e5231;
/// `minarbot_backup` format and version of a workspace backup.
pub const WORKSPACE_BACKUP: (&str, i64) = ("minarbot-workspace", 1);
/// `minarbot_backup` format and version of a canonical backup.
pub const CANONICAL_BACKUP: (&str, i64) = ("minarbot-canonical-v6", 6);
/// Shown when a database lacks the marker. Without it the file could come from
/// Minarbot 0.14.0 or earlier, or from another program, so the message names both.
pub const UNMARKED: &str = "This database does not carry the Minarbot data marker. It was made by Minarbot 0.14.0 or earlier, or by another program. Install fresh: https://github.com/labsiqbal/minarbot#install";

/// What a server says when its database was migrated by a newer Minarbot. Going back,
/// the launcher reads a refusal from the schema version first (see [`schema_version`])
/// and from these messages second, because releases before them failed on newer data
/// with whatever SQLite error their own migrations met first.
pub const NEWER_LOCAL: &str = "Unsupported local database version";
pub const NEWER_CANONICAL: &str = "Database schema is newer than this server";

pub fn refuses_newer_data(message: &str) -> bool {
    [NEWER_LOCAL, NEWER_CANONICAL]
        .iter()
        .any(|refusal| message.contains(refusal))
}

/// How far a database's schema was migrated, in the server's own terms: `user_version`
/// for local data and the highest `schema_migrations` entry for canonical data. Both
/// only grow, and a server refuses data whose version is above the one it knows.
pub fn schema_version(db: &Connection) -> rusqlite::Result<(i64, i64)> {
    let local = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let canonical = db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='schema_migrations'")?
        .exists([])?;
    let canonical = if canonical {
        db.query_row(
            "SELECT coalesce(max(version),0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?
    } else {
        0
    };
    Ok((local, canonical))
}

pub fn is_marked(db: &Connection) -> rusqlite::Result<bool> {
    let id: i64 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    Ok(id == APPLICATION_ID)
}

pub fn mark(db: &Connection) -> rusqlite::Result<()> {
    db.pragma_update(None, "application_id", APPLICATION_ID)
}

/// Marks a new, empty database and reports whether the database carries the marker.
/// Callers refuse a database that holds data without it.
pub fn adopt(db: &Connection) -> rusqlite::Result<bool> {
    if is_marked(db)? {
        return Ok(true);
    }
    let pages: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
    if pages != 0 {
        return Ok(false);
    }
    mark(db)?;
    Ok(true)
}

pub fn is_backup(format: &str, version: i64) -> bool {
    [WORKSPACE_BACKUP, CANONICAL_BACKUP].contains(&(format, version))
}
