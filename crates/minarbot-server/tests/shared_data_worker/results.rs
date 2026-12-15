//! What a query gives back: a page of rows, its changes, values that JSON
//! carries without loss, and a new database image only after a write.

use crate::support::{database, Reply, Request, Result, Shared};
use serde_json::{json, Value};

fn count(rows: usize, select: &str) -> String {
    format!(
        "WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c WHERE n<{rows}) {select}"
    )
}

#[test]
fn a_result_holds_200_rows_and_says_when_there_are_more() -> Result {
    let mut db = Shared::new();
    let full = db.query("a", &count(200, "SELECT n FROM c"))?;
    assert_eq!(full["rows"].as_array().map(Vec::len), Some(200));
    assert_eq!(full["truncated"], false);
    let more = db.query("a", &count(201, "SELECT n FROM c"))?;
    assert_eq!(more["rows"].as_array().map(Vec::len), Some(200));
    assert_eq!(more["rows"][199], json!([200]));
    assert_eq!(more["truncated"], true);
    assert_eq!(more["columns"], json!(["n"]));
    Ok(())
}

#[test]
fn the_worker_reads_one_row_past_the_page() -> Result {
    let mut db = Shared::new();
    let failing_at = |row: usize| {
        count(
            300,
            &format!("SELECT CASE WHEN n={row} THEN abs(-9223372036854775807-1) ELSE n END FROM c"),
        )
    };
    assert_eq!(db.refused("a", &failing_at(202))?, "integer overflow");
    assert_eq!(db.query("a", &failing_at(203))?["truncated"], true);
    let undecodable_at = |row: usize| {
        count(
            300,
            &format!("SELECT CASE WHEN n={row} THEN CAST(x'ff' AS TEXT) ELSE n END AS v FROM c"),
        )
    };
    assert_eq!(
        db.refused("a", &undecodable_at(201))?,
        "Could not decode to UTF-8 column 'v' with text '\u{fffd}'"
    );
    assert_eq!(db.query("a", &undecodable_at(202))?["truncated"], true);
    Ok(())
}

#[test]
fn text_that_is_not_utf8_names_its_column_and_text() -> Result {
    let mut db = Shared::new();
    let message = |column: &str, text: &str| {
        format!("Could not decode to UTF-8 column '{column}' with text '{text}'")
    };
    assert_eq!(
        db.refused("a", "SELECT CAST(x'41ff42' AS TEXT) AS c")?,
        message("c", "A\u{fffd}B")
    );
    // Each byte outside ASCII shows as one replacement character.
    assert_eq!(
        db.refused("a", "SELECT CAST(x'c3a9ff' AS TEXT) AS \"é\"")?,
        message("\u{fffd}\u{fffd}", "\u{fffd}\u{fffd}\u{fffd}")
    );
    // The text ends at its first NUL.
    assert_eq!(
        db.refused("a", "SELECT CAST(x'41004243ff' AS TEXT) AS c")?,
        message("c", "A")
    );
    // The message is cut at 198 bytes.
    let column = "x".repeat(300);
    let cut = message(&column, "")[..198].to_owned();
    assert_eq!(
        db.refused("a", &format!("SELECT CAST(x'ff' AS TEXT) AS {column}"))?,
        cut
    );
    Ok(())
}

#[test]
fn changes_count_the_rows_a_statement_wrote() -> Result {
    let mut db = Shared::new();
    assert_eq!(db.query("a", "CREATE TABLE t(n)")?["changes"], 0);
    assert_eq!(
        db.query("a", &count(3, "INSERT INTO t SELECT n FROM c"))?["changes"],
        3
    );
    assert_eq!(db.query("a", "UPDATE t SET n=n*10")?["changes"], 3);
    assert_eq!(db.query("a", "DELETE FROM t WHERE n>10")?["changes"], 2);
    assert_eq!(db.query("a", "SELECT n FROM t")?["changes"], 0);
    let returning = db.query(
        "a",
        &count(250, "INSERT INTO t SELECT n FROM c RETURNING n"),
    )?;
    assert_eq!(returning["changes"], 250);
    assert_eq!(returning["truncated"], true);
    assert_eq!(returning["rows"].as_array().map(Vec::len), Some(200));
    assert_eq!(db.rows("a", "SELECT count(*) FROM t")?, json!([[251]]));
    Ok(())
}

#[test]
fn values_keep_their_type_in_json() -> Result {
    let mut db = Shared::new();
    let rows = db.rows(
        "a",
        "SELECT NULL, 1, -1.5, 'text', x'00ff', zeroblob(0), \
         9007199254740991, 9007199254740992, -9007199254740991, -9007199254740992, \
         -9223372036854775807-1, 9223372036854775807, 1e16, 1e-5, 0.0",
    )?;
    assert_eq!(
        rows,
        json!([[
            null, 1, -1.5, "text", {"base64": "AP8="}, {"base64": ""},
            9007199254740991_i64, {"integer": "9007199254740992"},
            -9007199254740991_i64, {"integer": "-9007199254740992"},
            {"integer": "-9223372036854775808"}, {"integer": "9223372036854775807"},
            1e16, 1e-5, 0.0
        ]])
    );
    let row = rows[0].as_array().ok_or("row")?;
    assert!(
        row[1].is_i64() && row[2].is_f64() && row[14].is_f64(),
        "{row:?}"
    );
    Ok(())
}

#[test]
fn infinite_numbers_fail_the_query() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE t(n)")?;
    assert_eq!(
        db.refused("a", "SELECT 1e999")?,
        "Out of range float values are not JSON compliant: inf"
    );
    assert_eq!(
        db.refused("a", "INSERT INTO t VALUES (1) RETURNING -1e999")?,
        "Out of range float values are not JSON compliant: -inf"
    );
    assert_eq!(db.rows("a", "SELECT count(*) FROM t")?, json!([[0]]));
    Ok(())
}

#[test]
fn a_result_is_at_most_128_kib_of_json() -> Result {
    const TOO_LARGE: &str = "Query result exceeds 128 KiB. Choose fewer columns or a smaller page.";
    // The JSON of a one-column, one-row result is 68 bytes around its text.
    let text = |length: usize, character: &str| {
        format!("SELECT replace(printf('%.{length}c', 'x'), 'x', '{character}') AS c")
    };
    let mut db = Shared::new();
    assert_eq!(
        db.query("a", &text(131004, "x"))?["rows"][0][0]
            .as_str()
            .map(str::len),
        Some(131004)
    );
    assert_eq!(db.refused("a", &text(131005, "x"))?, TOO_LARGE);
    // Text outside ASCII counts as its JSON escape: six bytes per character.
    db.query("a", &text(21834, "é"))?;
    assert_eq!(db.refused("a", &text(21835, "é"))?, TOO_LARGE);
    // Numbers count in their shortest form with an exponent sign: 1e16 is "1e+16".
    let numbers = |rows: usize| {
        let columns: Vec<String> = (0..100).map(|i| format!("1e16 AS c{i}")).collect();
        count(rows, &format!("SELECT {} FROM c", columns.join(", ")))
    };
    db.query("a", &numbers(180))?;
    assert_eq!(db.refused("a", &numbers(187))?, TOO_LARGE);
    // A write whose result is too large changes nothing.
    db.query("a", "CREATE TABLE t(a)")?;
    assert_eq!(
        db.refused(
            "a",
            "INSERT INTO t VALUES (1) RETURNING printf('%.131005c', 'x')"
        )?,
        TOO_LARGE
    );
    assert_eq!(db.rows("a", "SELECT count(*) FROM t")?, json!([[0]]));
    Ok(())
}

#[test]
fn a_new_image_returns_only_after_a_write() -> Result {
    let mut db = Shared::new();
    let image = |db: &mut Shared, request: Request| -> Result<Option<String>> {
        match request.image(db.image.as_deref()).send()? {
            Reply::Answer { image, .. } => Ok(image),
            other => Err(format!("{other:?}").into()),
        }
    };
    assert_eq!(image(&mut db, Request::query("a", "SELECT 1"))?, None);
    db.query("a", "CREATE TABLE t(a UNIQUE)")?;
    let created = db.image.clone();
    assert!(created.is_some());
    assert_eq!(
        image(&mut db, Request::query("a", "SELECT a FROM t"))?,
        None
    );
    assert_eq!(image(&mut db, Request::list("a"))?, None);
    assert_eq!(
        image(
            &mut db,
            Request::query("a", "SELECT a FROM t").with("readonly", json!(true))
        )?,
        None
    );
    // A statement that may write returns an image even when it wrote nothing.
    assert!(image(&mut db, Request::query("a", "DELETE FROM t WHERE 0"))?.is_some());
    db.query("a", "INSERT INTO t VALUES (1)")?;
    assert_ne!(db.image, created);
    let before = db.image.clone();
    assert_eq!(
        db.refused("a", "INSERT INTO t VALUES (1)")?,
        "UNIQUE constraint failed: t.a"
    );
    assert_eq!(db.image, before);
    Ok(())
}

#[test]
fn the_shared_database_is_at_most_16_mib() -> Result {
    // Larger pages let the page limit pass 16 MiB, so the size check shows.
    let mut db = Shared::from_bytes(&database(&[
        "PRAGMA page_size=8192",
        "CREATE TABLE minarbot_owners(name TEXT PRIMARY KEY COLLATE NOCASE, owner TEXT NOT NULL)",
    ])?);
    db.query("a", "CREATE TABLE blobs(b)")?;
    let fill = |rows: usize| count(rows, "INSERT INTO blobs SELECT zeroblob(1000000) FROM c");
    assert_eq!(
        db.refused("a", &fill(17))?,
        "Shared database limit is 16 MiB."
    );
    assert_eq!(db.query("a", &fill(15))?["changes"], 15);
    Ok(())
}

#[test]
fn error_texts_are_cut_to_500_characters() -> Result {
    let mut db = Shared::new();
    let name = "é".repeat(600);
    let message = db.refused("a", &format!("SELECT * FROM \"{name}\""))?;
    assert_eq!(message.chars().count(), 500);
    assert_eq!(message, format!("no such table: {}", "é".repeat(485)));
    Ok(())
}

#[test]
fn a_listing_shows_each_tables_owner_and_columns() -> Result {
    let mut db = Shared::new();
    db.query(
        "a",
        "CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT NOT NULL, extra)",
    )?;
    db.query("b", "CREATE TABLE \"Alpha\"(a)")?;
    let column = |name: &str, kind: &str, notnull: bool, key: bool| json!({"name": name, "type": kind, "notnull": notnull, "primary_key": key});
    assert_eq!(
        db.ok(Request::list("c"))?,
        json!({
            "tables": [
                {"name": "Alpha", "owner": "b", "columns": [column("a", "", false, false)]},
                {"name": "notes", "owner": "a", "columns": [
                    column("id", "INTEGER", false, true),
                    column("text", "TEXT", true, false),
                    column("extra", "", false, false),
                ]},
            ],
            "next_after": null,
        })
    );
    Ok(())
}

#[test]
fn a_listing_pages_by_20_tables_in_name_order() -> Result {
    let mut db = Shared::new();
    for i in 0..21 {
        db.query("a", &format!("CREATE TABLE t{i:02}(a)"))?;
    }
    let names = |listing: &Value| -> Vec<String> {
        listing["tables"]
            .as_array()
            .map(|tables| {
                tables
                    .iter()
                    .filter_map(|table| table["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let first = db.ok(Request::list("a")
        .with("owner", Value::Null)
        .with("readonly", json!(true)))?;
    assert_eq!(
        names(&first),
        (0..20).map(|i| format!("t{i:02}")).collect::<Vec<_>>()
    );
    assert_eq!(first["next_after"], "t19");
    let second = db.ok(Request::list("a").with("after", json!("t19")))?;
    assert_eq!(names(&second), ["t20"]);
    assert_eq!(second["next_after"], Value::Null);
    // The 120 KiB cut: 100 columns of 12-character names make each table
    // about 7 KiB of JSON.
    let mut wide = Shared::new();
    for i in 0..20 {
        let columns: Vec<String> = (0..100).map(|c| format!("column_{c:03}_x")).collect();
        wide.query(
            "a",
            &format!("CREATE TABLE w{i:02}({})", columns.join(", ")),
        )?;
    }
    let cut = wide.ok(Request::list("a"))?;
    let listed = names(&cut);
    assert_eq!(
        listed,
        (0..15).map(|i| format!("w{i:02}")).collect::<Vec<_>>()
    );
    assert_eq!(cut["next_after"], "w14");
    let rest = wide.ok(Request::list("a").with("after", json!("w14")))?;
    assert_eq!(names(&rest), ["w15", "w16", "w17", "w18", "w19"]);
    Ok(())
}

#[test]
fn a_table_too_wide_to_list_fails_the_listing() -> Result {
    let mut db = Shared::new();
    // Each control character in a name is a six-byte JSON escape, so five
    // names of 6000 make 180 000 bytes from 30 000 bytes of SQL.
    let columns: Vec<String> = (0..5)
        .map(|c| format!("\"{c}{}\"", "\u{1}".repeat(6000)))
        .collect();
    db.query("a", &format!("CREATE TABLE wide({})", columns.join(", ")))?;
    assert_eq!(
        db.error(Request::list("a"))?,
        "Table metadata exceeds the result limit."
    );
    Ok(())
}
