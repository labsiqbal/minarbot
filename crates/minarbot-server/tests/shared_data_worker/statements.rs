//! How the worker reads one statement and its parameters, and the errors it
//! gives back when a request asks for more.

use crate::support::{exchange, spawn, Reply, Request, Result, Shared};
use serde_json::json;

const ONE: &str = "You can only execute one statement at a time.";

#[test]
fn a_request_runs_exactly_one_statement() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE t(a)")?;
    for sql in [
        "INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)",
        "SELECT 1;;",
        "SELECT 1; ;",
        "SELECT 1; -- note\n;",
        "SELECT 1;\u{b}",
        "SELECT 1; garbage(",
        "SELECT 1; SELECT * FROM minarbot_owners",
    ] {
        assert_eq!(db.refused("a", sql)?, ONE, "{sql:?}");
    }
    assert_eq!(db.rows("a", "SELECT count(*) FROM t")?, json!([[0]]));
    // The first statement's own error comes first.
    assert_eq!(
        db.refused("a", "SELECT * FROM nope; SELECT 1")?,
        "no such table: nope"
    );
    assert_eq!(
        db.refused("a", "SELECT 1\u{b}")?,
        "unrecognized token: \"\u{b}\""
    );
    for sql in [
        "SELECT 1;",
        "SELECT 1; -- note",
        "SELECT 1; /* note */ ",
        "SELECT 1; /* open",
        ";SELECT 1",
        ";;SELECT 1;",
    ] {
        assert_eq!(db.rows("a", sql)?, json!([[1]]), "{sql:?}");
    }
    // Text that only looks like a second statement stays in the first.
    assert_eq!(
        db.rows("a", "SELECT 'a;b', \"a;\"")?,
        json!([["a;b", "a;"]])
    );
    assert_eq!(
        db.ok(Request::query("a", "SELECT $a(;), :b(;) ").parameters(json!([1, 2])))?,
        json!({"columns": ["$a(;)", ":b(;)"], "rows": [[1, 2]], "truncated": false, "changes": 0})
    );
    assert_eq!(db.refused("a", "SELECT [a;b]")?, "no such column: a;b");
    Ok(())
}

#[test]
fn sql_without_a_statement_returns_an_empty_result() -> Result {
    let mut db = Shared::new();
    for sql in ["-- nothing", ";", " ; ; ", "/* nothing */"] {
        let reply = Request::query("a", sql).send()?;
        assert!(
            matches!(&reply, Reply::Answer { result, image: None }
                if *result == json!({"columns": [], "rows": [], "truncated": false, "changes": 0})),
            "{sql:?}: {reply:?}"
        );
    }
    assert_eq!(
        db.query("a", "SELECT 1 -- note")?["columns"],
        json!(["1 -- note"])
    );
    Ok(())
}

#[test]
fn math_functions_are_available() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.rows("a", "SELECT sqrt(16), pow(2, 10), ln(1), floor(2.5)")?,
        json!([[4.0, 1024.0, 0.0, 2.0]])
    );
    Ok(())
}

#[test]
fn sql_with_a_nul_character_is_refused() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.refused("a", "SELECT 1\u{0}")?,
        "the query contains a null character"
    );
    assert_eq!(
        db.error(Request::drop("a\u{0}b"))?,
        "the query contains a null character"
    );
    Ok(())
}

#[test]
fn parameters_bind_in_order() -> Result {
    let mut db = Shared::new();
    let bound = |db: &mut Shared, sql: &str, parameters| {
        db.ok(Request::query("a", sql).parameters(parameters))
            .map(|result| result["rows"].clone())
    };
    assert_eq!(
        bound(
            &mut db,
            "SELECT ?, ?, ?, ?, typeof(?)",
            json!(["a", 1, 1.5, null, 2.0])
        )?,
        json!([["a", 1, 1.5, null, "real"]])
    );
    assert_eq!(
        bound(&mut db, "SELECT ?, ?", json!([true, false]))?,
        json!([[1, 0]])
    );
    assert_eq!(
        bound(&mut db, "SELECT :a, @b", json!([5, 6]))?,
        json!([[5, 6]])
    );
    assert_eq!(bound(&mut db, "SELECT ?3", json!([1, 2, 3]))?, json!([[3]]));
    let refused = |db: &mut Shared, sql: &str, parameters| {
        db.error(Request::query("a", sql).parameters(parameters))
    };
    assert_eq!(
        refused(&mut db, "SELECT ?", json!([]))?,
        "Incorrect number of bindings supplied. The current statement uses 1, and there are 0 supplied."
    );
    assert_eq!(
        refused(&mut db, "SELECT 1", json!([1]))?,
        "Incorrect number of bindings supplied. The current statement uses 0, and there are 1 supplied."
    );
    assert_eq!(
        refused(&mut db, "SELECT ?, ?", json!([1, [1]]))?,
        "Error binding parameter 2: type 'list' is not supported"
    );
    assert_eq!(
        refused(&mut db, "SELECT ?", json!([{"a": 1}]))?,
        "Error binding parameter 1: type 'dict' is not supported"
    );
    assert_eq!(
        refused(&mut db, "SELECT ?", json!([9223372036854775808_u64]))?,
        "Python int too large to convert to SQLite INTEGER"
    );
    assert_eq!(
        refused(&mut db, "SELECT ?", json!(null))?,
        "parameters are of unsupported type"
    );
    Ok(())
}

#[test]
fn a_request_the_worker_cannot_read_ends_it() -> Result {
    let stopped = |input: &[u8]| -> Result<bool> { Ok(exchange(spawn()?, input)?.stopped()) };
    assert!(stopped(b"not json")?);
    assert!(stopped(
        Request::query("a", "SELECT 1")
            .image(Some("!!!!"))
            .0
            .to_string()
            .as_bytes()
    )?);
    let not_a_database = base64_text(&[b'x'; 4096]);
    assert!(stopped(
        Request::query("a", "SELECT 1")
            .image(Some(&not_a_database))
            .0
            .to_string()
            .as_bytes()
    )?);
    let mut without_mode = Request::query("a", "SELECT 1").0;
    without_mode.as_object_mut().ok_or("object")?.remove("mode");
    assert!(stopped(without_mode.to_string().as_bytes())?);
    Ok(())
}

fn base64_text(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.encode(bytes)
}
