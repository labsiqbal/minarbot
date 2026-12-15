//! The limits that keep one query from taking more than its share: the
//! operating system's, SQLite's and the worker's own.

use crate::support::{database, exchange, spawn, Reply, Request, Result, Shared};
use serde_json::json;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[test]
fn operating_system_limits_hold_before_the_request_is_read() -> Result {
    const MEMORY: u64 = 256 * 1024 * 1024;
    let child = spawn()?;
    let path = format!("/proc/{}/limits", child.id());
    let limit = |limits: &str, name: &str| -> Option<(String, String)> {
        let mut values = limits
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .split_whitespace();
        Some((values.next()?.to_owned(), values.next()?.to_owned()))
    };
    let set = |soft: &str, hard: &str| Some((soft.to_owned(), hard.to_owned()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let space = loop {
        let limits = std::fs::read_to_string(&path)?;
        let space = limit(&limits, "Max address space")
            .filter(|(soft, hard)| soft == hard)
            .and_then(|(soft, _)| soft.parse::<u64>().ok());
        if limit(&limits, "Max cpu time") == set("2", "2")
            && limit(&limits, "Max file size") == set("0", "0")
        {
            if let Some(space) = space {
                break space;
            }
        }
        if Instant::now() > deadline {
            return Err(format!("limits never set:\n{limits}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // A request may take 256 MiB beyond what the worker started with.
    let status = std::fs::read_to_string(format!("/proc/{}/status", child.id()))?;
    let mapped = status
        .lines()
        .find_map(|line| line.strip_prefix("VmSize:")?.trim().strip_suffix("kB"))
        .ok_or("no size")?
        .trim()
        .parse::<u64>()?
        * 1024;
    let started = space.checked_sub(MEMORY).ok_or("limit below 256 MiB")?;
    assert!(started > 0 && started <= mapped, "{started} of {mapped}");
    // The worker is still waiting for its request.
    let reply = exchange(
        child,
        Request::query("a", "SELECT 1").0.to_string().as_bytes(),
    )?;
    assert!(
        matches!(&reply, Reply::Answer { result, .. } if result["rows"] == json!([[1]])),
        "{reply:?}"
    );
    Ok(())
}

#[test]
fn a_request_is_read_up_to_24_mib() -> Result {
    const LIMIT: usize = 24 * 1024 * 1024;
    let request = |size: usize| -> Result<Vec<u8>> {
        let base = Request::query("a", "SELECT 1").with("padding", json!(""));
        let length = base.0.to_string().len();
        let padded = base.with("padding", json!("x".repeat(size - length)));
        let bytes = padded.0.to_string().into_bytes();
        assert_eq!(bytes.len(), size);
        Ok(bytes)
    };
    let reply = exchange(spawn()?, &request(LIMIT)?)?;
    assert!(
        matches!(&reply, Reply::Answer { result, .. } if result["rows"] == json!([[1]])),
        "{reply:?}"
    );
    let reply = exchange(spawn()?, &request(LIMIT + 1)?)?;
    assert!(reply.stopped(), "{reply:?}");
    Ok(())
}

#[test]
fn sqlite_limits_bound_values_statements_and_expressions() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.rows("a", "SELECT length(zeroblob(1048576))")?,
        json!([[1048576]])
    );
    assert_eq!(
        db.refused("a", "SELECT length(zeroblob(1048577))")?,
        "string or blob too big"
    );
    let longest = format!("SELECT 1{}", " ".repeat(32000 - 8));
    assert_eq!(longest.len(), 32000);
    assert_eq!(db.rows("a", &longest)?, json!([[1]]));
    assert_eq!(
        db.refused("a", &format!("{longest} "))?,
        "query string is too large"
    );
    let columns = |n: usize| format!("SELECT {}", vec!["1"; n].join(","));
    assert_eq!(
        db.query("a", &columns(100))?["columns"]
            .as_array()
            .map(Vec::len),
        Some(100)
    );
    assert_eq!(
        db.refused("a", &columns(101))?,
        "too many columns in result set"
    );
    let parameters = |n: i64| json!((0..n).collect::<Vec<_>>());
    assert_eq!(
        db.ok(Request::query("a", "SELECT ?100").parameters(parameters(100)))?["rows"],
        json!([[99]])
    );
    assert_eq!(
        db.error(Request::query("a", "SELECT ?101").parameters(parameters(101)))?,
        "variable number must be between ?1 and ?100"
    );
    let depth = |n: usize| format!("SELECT {}1", "1+".repeat(n));
    assert_eq!(db.rows("a", &depth(99))?, json!([[100]]));
    assert_eq!(
        db.refused("a", &depth(100))?,
        "Expression tree is too large (maximum depth 100)"
    );
    assert_eq!(
        db.refused("a", "ATTACH ':memory:' AS other")?,
        "not authorized"
    );
    Ok(())
}

#[test]
fn the_database_holds_at_most_4096_pages() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE blobs(b)")?;
    let fill = |rows: usize| {
        format!(
            "WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c WHERE n<{rows}) \
             INSERT INTO blobs SELECT zeroblob(1000000) FROM c"
        )
    };
    assert_eq!(db.refused("a", &fill(17))?, "database or disk is full");
    assert_eq!(db.query("a", &fill(15))?["changes"], 15);
    Ok(())
}

#[test]
fn a_saved_schema_cannot_call_unsafe_functions() -> Result {
    let mut db = Shared::from_bytes(&database(&[
        "CREATE TABLE minarbot_owners(name TEXT PRIMARY KEY COLLATE NOCASE, owner TEXT NOT NULL)",
        "CREATE VIEW unsafe AS SELECT rtreedepth(x'0001') AS d",
        "CREATE VIEW safe AS SELECT abs(-1) AS d",
    ])?);
    assert_eq!(db.rows("a", "SELECT d FROM safe")?, json!([[1]]));
    assert_eq!(
        db.refused("a", "SELECT d FROM unsafe")?,
        "unsafe use of rtreedepth()"
    );
    Ok(())
}

#[test]
fn a_query_stops_after_one_and_a_half_seconds() -> Result {
    let started = Instant::now();
    let reply = Request::query(
        "a",
        "WITH RECURSIVE f(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM f) SELECT sum(n) FROM f",
    )
    .send()?;
    let elapsed = started.elapsed();
    assert!(
        matches!(&reply, Reply::Error(message) if message == "interrupted"),
        "{reply:?}"
    );
    assert!(elapsed >= Duration::from_millis(1500), "{elapsed:?}");
    Ok(())
}

#[test]
fn a_query_that_exhausts_memory_ends_the_worker() -> Result {
    let reply = Request::query(
        "a",
        "WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c WHERE n<400) \
         SELECT n, printf('%.1000000c', 'x') || n AS b FROM c ORDER BY b",
    )
    .send()?;
    assert!(reply.stopped(), "{reply:?}");
    Ok(())
}

#[test]
fn a_result_past_its_size_limit_is_refused_before_it_fills_memory() -> Result {
    // 450 MB of blobs, were the worker to keep every row it reads.
    let reply = Request::query(
        "a",
        "WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c WHERE n<150) \
         SELECT randomblob(1000000), randomblob(1000000), randomblob(1000000) FROM c",
    )
    .send()?;
    assert!(
        matches!(&reply, Reply::Error(message) if message.starts_with("Query result exceeds 128 KiB")),
        "{reply:?}"
    );
    Ok(())
}

#[test]
fn a_query_cannot_write_a_file() -> Result {
    let target = std::env::temp_dir().join(format!("minarbot-vacuum-{}.db", uuid::Uuid::new_v4()));
    let mut db = Shared::new();
    assert_eq!(
        db.refused("a", &format!("VACUUM INTO '{}'", target.display()))?,
        "cannot VACUUM from within a transaction"
    );
    assert!(!target.exists());
    Ok(())
}
