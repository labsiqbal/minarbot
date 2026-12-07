//! Minarbot CodeGraph stores per-project source extractions in SQLite.
//!
//! Stack guard adapted from colbymchenry/codegraph v1.6.2 (6560052),
//! codegraph-kernel/src/lib.rs. License: MIT (Copyright (c) 2026 Colby Mchenry).

macro_rules! stack_guard {
    () => {
        if crate::stack::exhausted() {
            return ::core::default::Default::default();
        }
    };
}

mod buffers;
#[cfg(any(feature = "c", feature = "cpp"))]
mod ccpp;
#[cfg(feature = "csharp")]
mod csharp;
#[cfg(feature = "dart")]
mod dart;
mod docstring;
mod generated;
mod go;
mod ids;
#[cfg(feature = "java")]
mod java;
#[cfg(feature = "kotlin")]
mod kotlin;
mod langs;
#[cfg(any(feature = "lua", feature = "luau"))]
mod lua;
#[cfg(feature = "php")]
mod php;
mod preparse;
mod python;
mod query;
mod resolution;
#[cfg(feature = "r")]
mod rlang;
#[cfg(feature = "ruby")]
mod ruby;
mod rustlang;
#[cfg(feature = "scala")]
mod scala;
mod scan;
pub use scan::manifest_paths;
mod stack;
mod store;
#[cfg(feature = "swift")]
mod swift;
mod textutil;
mod tsjs;

use rayon::prelude::*;
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::path::{Path, PathBuf};

const SCHEMA: &str = include_str!("../schema.sql");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path:?}: {source}")]
    Source {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("source walk: {0}")]
    Walk(#[from] ignore::Error),
    #[error("SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

type Result<T> = std::result::Result<T, Error>;

fn literal_regex(pattern: &str) -> regex::Regex {
    match regex::Regex::new(pattern) {
        Ok(regex) => regex,
        Err(error) => panic!("invalid static pattern {pattern:?}: {error}"),
    }
}

/// One project's graph. The caller chooses the location of its SQLite database.
pub struct Index {
    root: PathBuf,
    db: Connection,
}

pub use query::{mcp_tools, ExploreSession, QueryError, QueryIndex};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub unchanged: usize,
    pub issues: Vec<FileIssue>,
}

/// A source file that was recorded without symbols.
#[derive(Debug, PartialEq, Eq)]
pub struct FileIssue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

impl Index {
    /// Open or initialize a database. Its parent directory must already exist.
    pub fn open(root: impl AsRef<Path>, database: impl AsRef<Path>) -> Result<Self> {
        let root = std::fs::canonicalize(root.as_ref()).map_err(|source| Error::Source {
            path: root.as_ref().to_path_buf(),
            source,
        })?;
        if !root.is_dir() {
            return Err(Error::Source {
                path: root,
                source: std::io::Error::other("project root is not a directory"),
            });
        }
        let mut db = Connection::open(database)?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        let _: String = db.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;

        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'schema_versions')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            transaction.execute_batch(SCHEMA)?;
        }
        transaction.commit()?;
        Ok(Self { root, db })
    }

    /// Open an existing Minarbot or CodeGraph v1.6.2 database for queries only.
    pub fn open_read_only(root: impl AsRef<Path>, database: impl AsRef<Path>) -> Result<Self> {
        let root = root
            .as_ref()
            .canonicalize()
            .map_err(|source| Error::Source {
                path: root.as_ref().to_owned(),
                source,
            })?;
        let db_path = database.as_ref();
        let db = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let db = if db
            .query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
                row.get::<_, i64>(0)
            })
            .is_ok()
        {
            db
        } else {
            let encoded = db_path
                .to_string_lossy()
                .replace("%", "%25")
                .replace("?", "%3f")
                .replace("#", "%23")
                .replace(" ", "%20");
            Connection::open_with_flags(
                format!("file:{encoded}?immutable=1"),
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?
        };
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "trusted_schema", false)?;
        Ok(Self { root, db })
    }

    /// Hash visible sources, extract changed files in parallel, and commit the
    /// new graph as one transaction. I/O or database failures leave the previous
    /// graph intact. Parse failures are stored in `files.errors`.
    pub fn sync(&mut self) -> Result<SyncStats> {
        // Acquire the writer before reading the previous snapshot. Two handles
        // opening the same database cannot reconcile against a stale snapshot.
        let transaction = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut previous = store::file_hashes(&transaction)?;
        let mut stats = SyncStats::default();
        let mut changes = resolution::Changes::default();
        let now = store::timestamp(std::time::SystemTime::now());
        let paths = scan::discover(&self.root)?;
        // ponytail: bounded batches keep extraction memory independent of repo
        // size. Use a bounded queue if overlapping parse and writes is needed.
        for batch in paths.chunks(32) {
            let results: Result<Vec<_>> = batch
                .par_iter()
                .map(|file| scan::extract(&self.root, file, previous.get(&file.path), now))
                .collect();
            for (file, result) in batch.iter().zip(results?) {
                match result {
                    scan::Outcome::Missing => continue,
                    scan::Outcome::Unchanged => stats.unchanged += 1,
                    scan::Outcome::Changed(source) => {
                        let added = !previous.contains_key(&file.path);
                        if !added {
                            changes.removing(&transaction, &file.path)?;
                            store::delete_file(&transaction, &file.path)?;
                            stats.updated += 1;
                        } else {
                            stats.added += 1;
                        }
                        store::insert_file(&transaction, file, &source, now)?;
                        changes.inserted(&source, added);
                        stats.issues.extend(source.issue);
                    }
                }
                previous.remove(&file.path);
            }
        }
        stats.deleted = previous.len();
        for path in previous.keys() {
            changes.removing(&transaction, path)?;
            store::delete_file(&transaction, path)?;
        }
        resolution::resolve(&transaction, &self.root, &changes)?;
        transaction.execute(
            "INSERT INTO project_metadata (key,value,updated_at) VALUES ('minarbot_last_sync',?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
            params![serde_json::json!({"added":stats.added,"modified":stats.updated,"removed":stats.deleted}).to_string(), now],
        )?;
        transaction.commit()?;
        let _ = self
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(stats)
    }

    /// Read-only query view over this index.
    pub fn query(&self) -> QueryIndex<'_> {
        QueryIndex::new(&self.root, &self.db)
    }
}

#[cfg(test)]
mod performance_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn wal_and_mtime_size_fast_path_preserve_racy_edits(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        std::fs::create_dir(&root)?;
        let aged = root.join("aged.rs");
        let racy = root.join("racy.rs");
        std::fs::write(&aged, "pub fn aged_symbol() -> i32 { 1 }\n")?;
        std::fs::write(&racy, "pub fn racy_symbol() -> i32 { 1 }\n")?;

        let past = SystemTime::now() - Duration::from_secs(60);
        let file = std::fs::OpenOptions::new().write(true).open(&aged)?;
        file.set_times(std::fs::FileTimes::new().set_modified(past))?;
        drop(file);

        let db_path = temp.path().join("index").join("codegraph.db");
        std::fs::create_dir_all(db_path.parent().ok_or("missing parent")?)?;
        let mut index = Index::open(&root, &db_path)?;
        let mode: String = index
            .db
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        assert_eq!(mode.to_lowercase(), "wal");

        let first = index.sync()?;
        assert_eq!(first.added, 2);

        // Same-size immediate rewrite inside the racy timestamp window must still be caught.
        std::fs::write(&racy, "pub fn racy_symbol() -> i32 { 2 }\n")?;
        let second = index.sync()?;
        assert_eq!(second.unchanged, 1);
        assert_eq!(second.updated, 1);

        // Aged unchanged file hits the metadata fast-path without re-indexing.
        let past_racy = SystemTime::now() - Duration::from_secs(30);
        let rfile = std::fs::OpenOptions::new().write(true).open(&racy)?;
        rfile.set_times(std::fs::FileTimes::new().set_modified(past_racy))?;
        drop(rfile);
        // Sync once to record the aged mtime, then verify the next sync skips reading both.
        let _ = index.sync()?;
        let fourth = index.sync()?;
        assert_eq!(fourth.unchanged, 2);
        assert_eq!(fourth.updated, 0);

        let reader = Index::open_read_only(&root, &db_path)?;
        let stats = reader.query().stats()?;
        assert!(stats.to_string().contains("2"));
        Ok(())
    }
}
