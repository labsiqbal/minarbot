//! The shared data worker: one request against the shared database, in a
//! short-lived process of its own.
//!
//! The server starts this binary as `minarbot-server --shared-data-worker`
//! for every shared data query, listing or drop. The worker caps the memory
//! it may still take, its CPU time and its file writes first, then reads one
//! JSON request on
//! standard input: the database image, the SQL or table, and who asks. It
//! runs the request in an in-memory SQLite database and writes one JSON
//! answer on standard output: the result and, when something changed, the
//! new image; or an error for the caller. A request it cannot read, or that
//! runs into its limits, ends it with a failure status and no answer.

mod answer;
mod authorize;
mod json_size;
mod run;
mod statement;

use base64::{
    alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use rusqlite::{ffi::ErrorCode, limits::Limit, Connection, MAIN_DB};
use rustix::process::{setrlimit, Resource, Rlimit};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Read, Write},
    time::{Duration, Instant},
};

/// The argument that runs this binary as the shared data worker.
pub(crate) const ARGUMENT: &str = "--shared-data-worker";

/// The address space a request may take beyond what the worker starts with.
const MEMORY: u64 = 256 * 1024 * 1024;
const REQUEST: u64 = 24 * 1024 * 1024;
const IMAGE: usize = 16 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_millis(1500);

/// The worker's own table in the shared database: who created each table.
pub(crate) const OWNERS: &str = "CREATE TABLE IF NOT EXISTS minarbot_owners(name TEXT PRIMARY KEY COLLATE NOCASE, owner TEXT NOT NULL)";

/// How a request ends without a result.
pub(super) enum Failure {
    /// An error for the caller, in the answer.
    Answer(String),
    /// No answer: the worker exits with a failure status.
    Stop(String),
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        match &error {
            rusqlite::Error::SqliteFailure(code, message)
                if code.code != ErrorCode::OutOfMemory =>
            {
                Self::Answer(message.clone().unwrap_or_else(|| code.to_string()))
            }
            rusqlite::Error::SqlInputError {
                error: code, msg, ..
            } if code.code != ErrorCode::OutOfMemory => Self::Answer(msg.clone()),
            _ => Self::Stop(error.to_string()),
        }
    }
}

/// Runs one request from standard input to standard output.
pub(crate) fn run() -> crate::db::Result<()> {
    for (resource, limit) in [
        (Resource::As, mapped()?.saturating_add(MEMORY)),
        (Resource::Cpu, 2),
        (Resource::Fsize, 0),
    ] {
        setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    let mut request = {
        let mut input = Vec::new();
        std::io::stdin()
            .lock()
            .take(REQUEST)
            .read_to_end(&mut input)?;
        serde_json::from_slice::<Value>(&input)?
    };
    let image = match request.as_object_mut() {
        Some(fields) => fields.remove("image"),
        None => return Err("The request is not a JSON object.".into()),
    };
    let mut db = open(image)?;
    let mut out = std::io::stdout().lock();
    match respond(&mut db, &request, &mut out) {
        Ok(()) => Ok(()),
        Err(Failure::Answer(message)) => {
            let message: String = message.chars().take(500).collect();
            writeln!(out, "{}", json!({"error": message}))?;
            Ok(())
        }
        Err(Failure::Stop(message)) => Err(message.into()),
    }
}

/// The address space the worker has before it reads a request: its own
/// program and libraries, which no request should pay for.
#[cfg(target_os = "linux")]
fn mapped() -> crate::db::Result<u64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kilobytes = status
        .lines()
        .find_map(|line| line.strip_prefix("VmSize:")?.trim().strip_suffix("kB"))
        .ok_or("The worker cannot read its own size.")?;
    Ok(kilobytes.trim().parse::<u64>()?.saturating_mul(1024))
}

/// The address space the worker has before it reads a request. macOS refuses
/// a limit below what a process already has mapped, so the smallest limit it
/// accepts is that size. A system that accepts every limit counts from zero.
#[cfg(not(target_os = "linux"))]
fn mapped() -> crate::db::Result<u64> {
    let maximum = rustix::process::getrlimit(Resource::As).maximum;
    let (mut low, mut high) = (0, maximum.unwrap_or(1 << 62));
    while low < high {
        let middle = low + (high - low) / 2;
        let limit = Rlimit {
            current: Some(middle),
            maximum,
        };
        match setrlimit(Resource::As, limit) {
            Ok(()) => high = middle,
            Err(rustix::io::Errno::INVAL) => low = middle + 1,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(low)
}

/// Runs the request and writes its answer, with the new image when the
/// statement was allowed a change.
fn respond(db: &mut Connection, request: &Value, out: &mut impl Write) -> Result<(), Failure> {
    let (answer, changed) = run::answer(db, request)?;
    let image = if changed {
        Some(db.serialize(MAIN_DB)?)
    } else {
        None
    };
    let image = image.as_deref().filter(|image| !image.is_empty());
    if image.is_some_and(|image| image.len() > IMAGE) {
        return Err(Failure::Answer("Shared database limit is 16 MiB.".into()));
    }
    if let Some(message) = answer.unwritable() {
        return Err(Failure::Answer(message));
    }
    let stop = |error: std::io::Error| Failure::Stop(error.to_string());
    let mut out = std::io::BufWriter::new(out);
    answer.write(image, &mut out).map_err(stop)?;
    out.flush().map_err(stop)
}

/// The request's database with the worker's settings and limits.
fn open(image: Option<Value>) -> crate::db::Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    if authorize::truthy(image.as_ref()) {
        let Some(Value::String(image)) = image else {
            return Err("The database image is not text.".into());
        };
        load(&mut db, &image)?;
    }
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    db.execute_batch("PRAGMA temp_store=MEMORY")?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    db.execute_batch("PRAGMA max_page_count=4096")?;
    db.execute_batch(OWNERS)?;
    for (limit, value) in [
        (Limit::SQLITE_LIMIT_LENGTH, 1024 * 1024),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 32000),
        (Limit::SQLITE_LIMIT_COLUMN, 100),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 100),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_EXPR_DEPTH, 100),
    ] {
        db.set_limit(limit, value)?;
    }
    let deadline = Instant::now() + DEADLINE;
    db.progress_handler(1000, Some(move || Instant::now() > deadline))?;
    Ok(db)
}

/// Decodes the base64 image straight into SQLite's own buffer, so the
/// worker never holds a second copy of the database.
fn load(db: &mut Connection, image: &str) -> crate::db::Result<()> {
    let engine = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
    );
    if !image.len().is_multiple_of(4) {
        return Err("The database image is not base64.".into());
    }
    let padding = image.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let size = image.len() / 4 * 3 - padding;
    let mut reader = base64::read::DecoderReader::new(image.as_bytes(), &engine);
    db.deserialize_read_exact(MAIN_DB, &mut reader, size, false)?;
    if reader.read(&mut [0])? != 0 {
        return Err("The database image is not base64.".into());
    }
    Ok(())
}

/// Reads one text column of every row.
fn texts<const N: usize>(
    db: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> rusqlite::Result<Vec<[String; N]>> {
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map(parameters, |row| {
        let mut values: [String; N] = std::array::from_fn(|_| String::new());
        for (index, value) in values.iter_mut().enumerate() {
            *value = row.get(index)?;
        }
        Ok(values)
    })?;
    rows.collect()
}

/// Table owners and index tables by folded name.
fn names(db: &Connection, sql: &str) -> rusqlite::Result<HashMap<String, String>> {
    Ok(texts::<2>(db, sql, [])?
        .into_iter()
        .map(|[name, value]| (name, value))
        .collect())
}
