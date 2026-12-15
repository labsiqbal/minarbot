//! Which statements a caller may run against the shared database: rows are
//! everyone's, a table's shape belongs to the agent that created it, and
//! Minarbot's own tables and anything outside the main database are closed.

use crate::support::{Request, Result, Shared};
use serde_json::{json, Value};

/// Each table in the listing with its owner.
fn owners(db: &mut Shared) -> Result<Vec<(String, Value)>> {
    let listing = db.ok(Request::list("a"))?;
    Ok(listing["tables"]
        .as_array()
        .ok_or("tables")?
        .iter()
        .map(|table| {
            (
                table["name"].as_str().unwrap_or_default().to_owned(),
                table["owner"].clone(),
            )
        })
        .collect())
}

#[test]
fn minarbot_tables_are_closed_to_every_caller() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.refused("a", "SELECT * FROM minarbot_owners")?,
        "access to minarbot_owners.name is prohibited"
    );
    assert_eq!(
        db.refused("a", "SELECT owner FROM MINARBOT_OWNERS")?,
        "access to minarbot_owners.owner is prohibited"
    );
    for sql in [
        "INSERT INTO minarbot_owners VALUES ('t', 'a')",
        "UPDATE minarbot_owners SET owner='a'",
        "DELETE FROM minarbot_owners",
        "DROP TABLE minarbot_owners",
        "CREATE TABLE minarbot_notes(a)",
        "CREATE TABLE MinarBot_Notes(a)",
        "CREATE INDEX owners_by_owner ON minarbot_owners(owner)",
    ] {
        assert_eq!(db.refused("a", sql)?, "not authorized", "{sql}");
    }
    assert_eq!(
        db.error(Request::drop("minarbot_owners"))?,
        "not authorized"
    );
    assert_eq!(
        db.error(
            Request::query("a", "SELECT * FROM minarbot_owners").with("readonly", json!(true))
        )?,
        "access to minarbot_owners.name is prohibited"
    );
    Ok(())
}

#[test]
fn sqlite_names_stay_reserved() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.refused("a", "CREATE TABLE sqlite_notes(a)")?,
        "object name reserved for internal use: sqlite_notes"
    );
    assert_eq!(
        db.refused("a", "CREATE TABLE SQLite_Notes(a)")?,
        "object name reserved for internal use: SQLite_Notes"
    );
    Ok(())
}

#[test]
fn table_names_hold_at_most_128_characters() -> Result {
    let mut db = Shared::new();
    let longest = "é".repeat(128);
    db.query("a", &format!("CREATE TABLE \"{longest}\"(a)"))?;
    assert_eq!(
        db.refused("a", &format!("CREATE TABLE \"{}\"(a)", "é".repeat(129)))?,
        "not authorized"
    );
    db.query("a", "CREATE TABLE notes(a)")?;
    for name in [
        "é".repeat(129),
        "minarbot_notes".to_owned(),
        "MINARBOT_x".to_owned(),
    ] {
        assert_eq!(
            db.refused("a", &format!("ALTER TABLE notes RENAME TO \"{name}\""))?,
            "Table name is protected or exceeds 128 characters.",
            "{name}"
        );
    }
    assert_eq!(
        owners(&mut db)?,
        [("notes".to_owned(), json!("a")), (longest, json!("a"))]
    );
    Ok(())
}

#[test]
fn only_the_creator_changes_a_tables_shape() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE notes(text TEXT)")?;
    assert_eq!(
        db.query("b", "INSERT INTO notes VALUES ('from b')")?["changes"],
        1
    );
    assert_eq!(
        db.query("b", "UPDATE notes SET text='again'")?["changes"],
        1
    );
    assert_eq!(db.rows("b", "SELECT text FROM notes")?, json!([["again"]]));
    for sql in [
        "DROP TABLE notes",
        "ALTER TABLE notes ADD COLUMN extra",
        "ALTER TABLE notes RENAME TO other",
        "CREATE INDEX by_text ON notes(text)",
    ] {
        assert_eq!(db.refused("b", sql)?, "not authorized", "{sql}");
    }
    db.query("a", "CREATE INDEX by_text ON notes(text)")?;
    for sql in ["DROP INDEX by_text", "REINDEX by_text"] {
        assert_eq!(db.refused("b", sql)?, "not authorized", "{sql}");
    }
    // REINDEX without a name reaches Minarbot's own index too.
    assert_eq!(db.refused("a", "REINDEX")?, "not authorized");
    db.query("a", "REINDEX by_text")?;
    db.query("a", "DROP INDEX by_text")?;
    db.query("a", "ALTER TABLE notes ADD COLUMN extra")?;
    db.query("a", "ALTER TABLE notes RENAME TO kept")?;
    assert_eq!(owners(&mut db)?, [("kept".to_owned(), json!("a"))]);
    assert_eq!(db.query("b", "DELETE FROM kept")?["changes"], 1);
    db.query("a", "DROP TABLE kept")?;
    assert_eq!(owners(&mut db)?, []);
    // A dropped table's name is free for anyone.
    db.query("b", "CREATE TABLE kept(a)")?;
    assert_eq!(owners(&mut db)?, [("kept".to_owned(), json!("b"))]);
    Ok(())
}

#[test]
fn a_new_table_may_be_indexed_by_the_statement_that_creates_it() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE other(a)")?;
    db.query("b", "CREATE TABLE tags(name TEXT UNIQUE)")?;
    db.query("b", "CREATE TABLE codes(code TEXT PRIMARY KEY)")?;
    assert_eq!(
        owners(&mut db)?,
        [
            ("codes".to_owned(), json!("b")),
            ("other".to_owned(), json!("a")),
            ("tags".to_owned(), json!("b"))
        ]
    );
    Ok(())
}

#[test]
fn names_fold_ascii_letters_only() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE k(x)")?;
    // The Kelvin sign is a different name to SQLite, so a different table.
    db.query("b", "CREATE TABLE \"\u{212a}\"(x)")?;
    db.query("b", "CREATE TABLE \"m\u{0130}narbot_notes\"(x)")?;
    assert_eq!(
        owners(&mut db)?,
        [
            ("k".to_owned(), json!("a")),
            ("m\u{0130}narbot_notes".to_owned(), json!("b")),
            ("\u{212a}".to_owned(), json!("b"))
        ]
    );
    assert_eq!(db.refused("b", "DROP TABLE k")?, "not authorized");
    assert_eq!(
        db.refused("a", "DROP TABLE \"\u{212a}\"")?,
        "not authorized"
    );
    db.query("b", "DROP TABLE \"\u{212a}\"")?;
    db.query("a", "DROP TABLE K")?;
    Ok(())
}

#[test]
fn the_owner_drops_any_table_from_the_data_page() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE notes(a)")?;
    db.query("a", "CREATE TABLE \"we\"\"ird\"(a)")?;
    assert_eq!(
        db.error(Request::drop("notes").with("admin", json!(false)))?,
        "not authorized"
    );
    assert_eq!(
        db.ok(Request::drop("notes"))?,
        json!({"columns": [], "rows": [], "truncated": false, "changes": 0})
    );
    db.ok(Request::drop("we\"ird"))?;
    assert_eq!(owners(&mut db)?, []);
    assert_eq!(db.error(Request::drop("gone"))?, "no such table: gone");
    Ok(())
}

#[test]
fn a_read_only_caller_only_reads() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE notes(a)")?;
    db.query("a", "INSERT INTO notes VALUES (1)")?;
    let read = |sql: &str| Request::query("a", sql).with("readonly", json!(true));
    assert_eq!(db.ok(read("SELECT a FROM notes"))?["rows"], json!([[1]]));
    for sql in [
        "INSERT INTO notes VALUES (2)",
        "UPDATE notes SET a=2",
        "DELETE FROM notes",
        "CREATE TABLE other(a)",
        "DROP TABLE notes",
    ] {
        assert_eq!(db.error(read(sql))?, "not authorized", "{sql}");
    }
    Ok(())
}

#[test]
fn extensions_cannot_load() -> Result {
    let mut db = Shared::new();
    assert_eq!(
        db.refused("a", "SELECT load_extension('x')")?,
        "not authorized to use function: load_extension"
    );
    assert_eq!(
        db.refused("a", "SELECT LOAD_EXTENSION('x', 'y')")?,
        "not authorized to use function: LOAD_EXTENSION"
    );
    Ok(())
}

#[test]
fn only_the_main_database_is_open() -> Result {
    let mut db = Shared::new();
    for sql in [
        "CREATE TEMP TABLE scratch(a)",
        "ATTACH ':memory:' AS other",
        "DETACH other",
    ] {
        assert_eq!(db.refused("a", sql)?, "not authorized", "{sql}");
    }
    // Reading the temporary schema's columns is the one way into `temp`.
    assert_eq!(
        db.rows("a", "SELECT name FROM temp.sqlite_master")?,
        json!([])
    );
    assert_eq!(
        db.rows("a", "SELECT count(*) FROM sqlite_temp_master")?,
        json!([[0]])
    );
    assert_eq!(
        db.refused("a", "SELECT count(*) FROM temp.sqlite_master")?,
        "not authorized"
    );
    assert_eq!(
        db.refused("a", "SELECT count(*) FROM temp.sqlite_sequence")?,
        "no such table: temp.sqlite_sequence"
    );
    Ok(())
}

#[test]
fn statements_beyond_rows_tables_and_indexes_are_refused() -> Result {
    let mut db = Shared::new();
    db.query("a", "CREATE TABLE notes(a)")?;
    for sql in [
        "PRAGMA user_version",
        "PRAGMA user_version=1",
        "SELECT * FROM pragma_table_info('notes')",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT s",
        "RELEASE s",
        "CREATE VIEW v AS SELECT 1",
        "CREATE TRIGGER g AFTER INSERT ON notes BEGIN SELECT 1; END",
        "CREATE VIRTUAL TABLE words USING fts5(a)",
        "ANALYZE",
    ] {
        assert_eq!(db.refused("a", sql)?, "not authorized", "{sql}");
    }
    assert_eq!(
        db.rows(
            "b",
            "WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c WHERE n<3) \
             SELECT abs(-n) FROM c"
        )?,
        json!([[1], [2], [3]])
    );
    assert_eq!(
        db.query("b", "INSERT INTO notes VALUES (1), (2)")?["changes"],
        2
    );
    assert_eq!(db.query("b", "UPDATE notes SET a=a+1")?["changes"], 2);
    assert_eq!(db.query("b", "DELETE FROM notes WHERE a=3")?["changes"], 1);
    assert_eq!(db.rows("b", "SELECT a FROM main.notes")?, json!([[2]]));
    Ok(())
}
