//! Every SQL statement in the server prepares against the schema a fresh
//! server of its mode creates, and none walks every turn.
//!
//! The check collects the SQL string literals of the crate's Rust files
//! (outside tests) and its `.sql` files, prepares each statement, and asks
//! SQLite for the query plan of those that run on a local install. Known
//! exceptions are listed in `sql-baseline.txt` beside `Cargo.toml`. The list
//! may only shrink: a statement that newly fails or scans fails the test, and
//! so does a listed one that no longer does. Run the test with
//! `MINARBOT_SQL_BASELINE=update` to rewrite the list after fixing entries;
//! once the list exists it refuses to add any.

use super::{Database, Result};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const BASELINE: &str = "sql-baseline.txt";
const KEYWORDS: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "WITH",
    "CREATE",
    "REPLACE",
    "ALTER",
    "DROP",
    "PRAGMA",
    "BEGIN",
    "SAVEPOINT",
    "RELEASE",
    "COMMIT",
    "ROLLBACK",
    "VACUUM",
    "ANALYZE",
    "ATTACH",
    "DETACH",
    "REINDEX",
];

/// One statement and where it was written.
struct Statement {
    file: String,
    line: usize,
    sql: String,
}

/// What the baseline lists: `prepare` or `scan`, the file and the statement.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    kind: &'static str,
    file: String,
    digest: String,
    preview: String,
}

impl Entry {
    fn new(kind: &'static str, statement: &Statement) -> Self {
        let normal = normalize(&statement.sql);
        Self {
            kind,
            file: statement.file.clone(),
            digest: format!("{:x}", Sha256::digest(normal.as_bytes()))[..12].to_owned(),
            preview: normal.chars().take(90).collect(),
        }
    }
    fn render(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.kind, self.file, self.digest, self.preview
        )
    }
    fn key(&self) -> (&str, &str, &str) {
        (self.kind, &self.file, &self.digest)
    }
}

fn normalize(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---- Collecting statements -------------------------------------------------

fn sources(directory: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !matches!(name, "tests" | "testdata" | "fixtures") {
                sources(&path, found)?;
            }
        } else if name.ends_with(".sql")
            || (name.ends_with(".rs") && !name.ends_with("tests.rs") && name != "test_support.rs")
        {
            found.push(path);
        }
    }
    Ok(())
}

/// Where a file's test module starts, if it ends with one.
fn tests_start(source: &str) -> usize {
    let mut at = 0;
    while let Some(found) = source[at..].find("#[cfg(test)]") {
        let start = at + found;
        let rest = source[start + 12..].trim_start();
        let declaration = rest.split('{').next().unwrap_or("");
        if (rest.starts_with("mod ") || rest.starts_with("pub(crate) mod "))
            && !declaration.contains(';')
        {
            return start;
        }
        at = start + 12;
    }
    source.len()
}

/// The string literals of Rust `source`: (byte offset, value, is a template).
fn literals(source: &str) -> Vec<(usize, String, bool)> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    let ident =
        |at: usize| at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i = source[i..].find('\n').map_or(bytes.len(), |n| i + n);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                while i < bytes.len() {
                    if source[i..].starts_with("/*") {
                        depth += 1;
                        i += 2;
                    } else if source[i..].starts_with("*/") {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'r' | b'b' if !ident(i) && raw_start(&source[i..]).is_some() => {
                let (open, hashes) = raw_start(&source[i..]).unwrap_or((0, 0));
                let start = i + open;
                let close = format!("\"{}", "#".repeat(hashes));
                let end = source[start..]
                    .find(&close)
                    .map_or(bytes.len(), |n| start + n);
                found.push((i, source[start..end].to_owned(), template(&source[..i])));
                i = end + close.len();
            }
            b'"' => {
                let (value, end) = unescape(source, i + 1);
                found.push((i, value, template(&source[..i])));
                i = end + 1;
            }
            b'\'' => {
                // A char literal ('x', '\n', '"') or a lifetime ('a).
                let rest = &source[i + 1..];
                if rest.starts_with('\\') {
                    i += 1 + rest[2..].find('\'').map_or(rest.len(), |n| n + 3);
                } else if let Some(c) = rest.chars().next() {
                    if rest[c.len_utf8()..].starts_with('\'') {
                        i += 1 + c.len_utf8() + 1;
                    } else {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    found
}

/// `r"`, `r#"`, `br"`...: the length of the opening and the number of `#`.
fn raw_start(text: &str) -> Option<(usize, usize)> {
    let rest = text.strip_prefix('b').unwrap_or(text);
    let rest = rest.strip_prefix('r')?;
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    rest[hashes..]
        .starts_with('"')
        .then(|| (text.len() - rest.len() + hashes + 1, hashes))
}

/// A literal that `format!` and friends fill in at run time.
fn template(before: &str) -> bool {
    let before = before.trim_end();
    ["format!(", "write!(", "writeln!(", "concat!("]
        .iter()
        .any(|call| before.ends_with(call))
        || before.ends_with(',')
            && before
                .rsplit('\n')
                .next()
                .is_some_and(|l| l.contains("write!("))
}

fn unescape(source: &str, start: usize) -> (String, usize) {
    let mut value = String::new();
    let mut chars = source[start..].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return (value, start + at),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('n') => value.push('\n'),
                Some('t') => value.push('\t'),
                Some('r') => value.push('\r'),
                Some('0') => value.push('\0'),
                Some('\n') => {
                    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
                        chars.next();
                    }
                }
                Some('x') => {
                    let digits: String = (0..2)
                        .filter_map(|_| chars.next().map(|(_, c)| c))
                        .collect();
                    if let Ok(code) = u8::from_str_radix(&digits, 16) {
                        value.push(char::from(code));
                    }
                }
                Some('u') => {
                    let digits: String = chars
                        .by_ref()
                        .map(|(_, c)| c)
                        .take_while(|c| *c != '}')
                        .filter(|c| *c != '{')
                        .collect();
                    if let Some(c) = u32::from_str_radix(&digits, 16)
                        .ok()
                        .and_then(char::from_u32)
                    {
                        value.push(c);
                    }
                }
                Some(other) => value.push(other),
                None => break,
            },
            c => value.push(c),
        }
    }
    (value, source.len())
}

fn is_sql(text: &str) -> bool {
    let text = text.trim_start();
    KEYWORDS.iter().any(|keyword| {
        text.strip_prefix(keyword)
            .is_some_and(|rest| rest.starts_with([' ', '\n', '\t', '(', ';']) || rest.is_empty())
    })
}

/// Splits `sql` into statements: at semicolons outside quotes, comments and
/// trigger bodies.
fn split(sql: &str) -> Vec<(usize, String)> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut start = 0;
    let mut depth = 0i32;
    let mut word = String::new();
    let mut chars = sql.char_indices().peekable();
    let finish_word = |word: &mut String, depth: &mut i32, current: &str| {
        let upper = word.to_ascii_uppercase();
        let trigger = normalize(current).to_ascii_uppercase();
        let in_trigger = trigger.starts_with("CREATE TRIGGER")
            || trigger.starts_with("CREATE TEMP TRIGGER")
            || trigger.starts_with("CREATE TEMPORARY TRIGGER");
        match upper.as_str() {
            "CASE" => *depth += 1,
            "BEGIN" if in_trigger => *depth += 1,
            "END" if *depth > 0 => *depth -= 1,
            _ => (),
        }
        word.clear();
    };
    while let Some((at, c)) = chars.next() {
        if current.trim().is_empty() {
            start = at;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
            current.push(c);
            continue;
        }
        finish_word(&mut word, &mut depth, &current);
        match c {
            '\'' | '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                current.push(c);
                for (_, next) in chars.by_ref() {
                    current.push(next);
                    if next == close {
                        break;
                    }
                }
            }
            '-' if chars.peek().is_some_and(|(_, n)| *n == '-') => {
                for (_, next) in chars.by_ref() {
                    if next == '\n' {
                        current.push('\n');
                        break;
                    }
                }
            }
            ';' if depth == 0 => {
                if !current.trim().is_empty() {
                    statements.push((start, current.trim().to_owned()));
                }
                current.clear();
            }
            c => current.push(c),
        }
    }
    finish_word(&mut word, &mut depth, &current);
    if !current.trim().is_empty() {
        statements.push((start, current.trim().to_owned()));
    }
    statements
}

fn statements(root: &Path) -> Result<Vec<Statement>> {
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files)?;
    files.sort();
    let mut found = Vec::new();
    for path in files {
        let file = path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(&path)?;
        let pieces = if file.ends_with(".sql") {
            vec![(0, source.clone())]
        } else {
            let end = tests_start(&source);
            literals(&source)
                .into_iter()
                .filter(|(at, text, template)| *at < end && !template && is_sql(text))
                .map(|(at, text, _)| (at, text))
                .collect()
        };
        for (at, text) in pieces {
            let line = source[..at].matches('\n').count() + 1;
            for (offset, sql) in split(&text) {
                found.push(Statement {
                    file: file.clone(),
                    line: line + text[..offset].matches('\n').count(),
                    sql,
                });
            }
        }
    }
    Ok(found)
}

// ---- Schemas ---------------------------------------------------------------

struct Schemas {
    _directory: Scratch,
    local: Database,
    canonical: Database,
    hub: Connection,
    host: Connection,
    shared: Connection,
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn schemas() -> Result<Schemas> {
    let directory =
        Scratch(std::env::temp_dir().join(format!("minarbot-sql-{}", uuid::Uuid::new_v4())));
    fs::create_dir_all(&directory.0)?;
    let local = super::open(&directory.0.join("local.sqlite"), false, 0)?;
    crate::initialize_local(&local)?;
    // Upgrade statements use this temporary table only between creation
    // and drop. A fresh install has no existing conversations to migrate.
    local
        .connection
        .execute_batch(include_str!("../data/memory-move-table.sql"))?;
    let canonical = super::open(&directory.0.join("canonical.sqlite"), true, 0)?;
    crate::initialize_canonical(&canonical)?;
    let hub = Connection::open_in_memory()?;
    hub.execute_batch(include_str!("../hub/migrations/001-hub.sql"))?;
    hub.execute_batch(include_str!("../hub/extensions.sql"))?;
    let host = Connection::open_in_memory()?;
    host.execute_batch(include_str!("../computer/devices/host/current.sql"))?;
    let shared = Connection::open_in_memory()?;
    shared.execute_batch(crate::shared_data_worker::OWNERS)?;
    Ok(Schemas {
        _directory: directory,
        local,
        canonical,
        hub,
        host,
        shared,
    })
}

/// SQLite errors that mean the schema already has what the statement
/// creates: the statement is a guarded migration step.
fn already_there(message: &str) -> bool {
    message.contains("already exists") || message.contains("duplicate column name")
}

fn prepares(db: &Connection, sql: &str) -> std::result::Result<(), String> {
    match db.prepare(sql) {
        Ok(_) => Ok(()),
        Err(error) if already_there(&error.to_string()) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// The schemas a file's statements run against.
fn modes<'a>(schemas: &'a Schemas, file: &str) -> Vec<&'a Connection> {
    if file.starts_with("src/hub/") {
        vec![&schemas.hub]
    } else if file.starts_with("src/shared_data_worker/") {
        vec![&schemas.shared]
    } else if file.starts_with("src/computer/devices/host/") {
        vec![&schemas.host, &schemas.local.connection]
    } else {
        vec![&schemas.local.connection, &schemas.canonical.connection]
    }
}

// ---- Query plans -----------------------------------------------------------

/// Names a statement gives the `turns` table: `turns` and its aliases.
fn turn_names(sql: &str) -> BTreeSet<String> {
    const NOT_ALIASES: &[&str] = &[
        "WHERE",
        "SET",
        "JOIN",
        "LEFT",
        "INNER",
        "CROSS",
        "ON",
        "USING",
        "GROUP",
        "ORDER",
        "LIMIT",
        "WHEN",
        "VALUES",
        "AND",
        "OR",
        "UNION",
        "EXCEPT",
        "INTERSECT",
        "NOT",
        "INDEXED",
        "AS",
        "BEGIN",
        "FOR",
        "RETURNING",
        "WINDOW",
        "HAVING",
        "DEFAULT",
        "SELECT",
        "NATURAL",
        "FULL",
        "RIGHT",
        "OUTER",
    ];
    let words: Vec<&str> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut names = BTreeSet::from(["turns".to_owned()]);
    for (i, word) in words.iter().enumerate() {
        if *word != "turns" {
            continue;
        }
        let mut next = words.get(i + 1).copied();
        if next.is_some_and(|w| w.eq_ignore_ascii_case("AS")) {
            next = words.get(i + 2).copied();
        }
        if let Some(alias) = next.filter(|w| {
            !NOT_ALIASES.iter().any(|k| w.eq_ignore_ascii_case(k))
                && !w.starts_with(char::is_numeric)
        }) {
            names.insert(alias.to_owned());
        }
    }
    names
}

/// The plan steps of `sql` that visit every turn.
fn turn_scans(db: &Connection, partial: &BTreeSet<String>, sql: &str) -> Result<Vec<String>> {
    let upper = sql.trim_start().to_ascii_uppercase();
    if !["SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "REPLACE"]
        .iter()
        .any(|k| upper.starts_with(k))
        || !upper.contains("TURNS")
        // A plain insert reads no turns itself; its plan only lists what
        // the triggers on `turns` would do, which is not a scan.
        || (upper.starts_with("INSERT") || upper.starts_with("REPLACE")) && !upper.contains("SELECT")
    {
        return Ok(Vec::new());
    }
    let names = turn_names(sql);
    let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let mut rows = statement.raw_query();
    let mut scans = Vec::new();
    // Plan rows inside a recursive step, by id: there `turns_parent` follows
    // one turn's children, which is what it is for.
    let mut recursive = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let (id, parent): (i64, i64) = (row.get(0)?, row.get(1)?);
        let detail: String = row.get(3)?;
        if detail == "RECURSIVE STEP" || recursive.contains(&parent) {
            recursive.insert(id);
        }
        let mut words = detail.split_whitespace();
        let (step, table) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        if !names.contains(table) {
            continue;
        }
        let index = detail
            .split(" INDEX ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or("");
        let full = step == "SCAN" && !partial.contains(index);
        // `parent IS NULL` holds for nearly every turn.
        let parentless = !recursive.contains(&id)
            && step == "SEARCH"
            && index == "turns_parent"
            && detail.contains("(parent=?)")
            && upper.contains("PARENT IS NULL");
        if full || parentless {
            scans.push(detail);
        }
    }
    Ok(scans)
}

fn partial_indexes(db: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = db.prepare(
        // `IS NOT NULL` leaves out few turns: walking it is a scan.
        "SELECT name FROM sqlite_schema WHERE type='index' AND tbl_name='turns' AND sql LIKE '% WHERE %' AND sql NOT LIKE '%IS NOT NULL%'",
    )?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

// ---- The check -------------------------------------------------------------

fn baseline(path: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut entries = Vec::new();
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let mut fields = line.splitn(4, '\t');
        let kind = match fields.next() {
            Some("prepare") => "prepare",
            Some("scan") => "scan",
            _ => return Err(format!("{BASELINE}: unreadable line {line:?}").into()),
        };
        entries.push(Entry {
            kind,
            file: fields.next().unwrap_or("").to_owned(),
            digest: fields.next().unwrap_or("").to_owned(),
            preview: fields.next().unwrap_or("").to_owned(),
        });
    }
    Ok(entries)
}

#[test]
fn every_statement_prepares_and_none_scans_every_turn() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let schemas = schemas()?;
    let partial = partial_indexes(&schemas.local.connection)?;
    let mut found: Vec<(Entry, String)> = Vec::new();
    let statements = statements(root)?;
    assert!(
        statements.len() > 1000,
        "found only {} statements",
        statements.len()
    );
    for statement in &statements {
        let at = format!("{}:{}", statement.file, statement.line);
        let modes = modes(&schemas, &statement.file);
        let errors: Vec<String> = modes
            .iter()
            .filter_map(|db| prepares(db, &statement.sql).err())
            .collect();
        if errors.len() == modes.len() {
            found.push((
                Entry::new("prepare", statement),
                format!("{at}: {}", errors[0]),
            ));
            continue;
        }
        let local = &schemas.local.connection;
        if prepares(local, &statement.sql).is_ok() {
            let scans = turn_scans(local, &partial, &statement.sql).unwrap_or_default();
            if !scans.is_empty() {
                found.push((
                    Entry::new("scan", statement),
                    format!("{at}: {}", scans.join("; ")),
                ));
            }
        }
    }
    let path = root.join(BASELINE);
    let listed = baseline(&path)?;
    let new: Vec<&(Entry, String)> = found
        .iter()
        .filter(|(entry, _)| !listed.iter().any(|l| l.key() == entry.key()))
        .collect();
    let fixed: Vec<&Entry> = listed
        .iter()
        .filter(|l| !found.iter().any(|(entry, _)| entry.key() == l.key()))
        .collect();
    // Without a list yet, `update` writes the first one.
    if std::env::var("MINARBOT_SQL_BASELINE").as_deref() == Ok("update")
        && (new.is_empty() || !path.exists())
    {
        let mut entries: Vec<Entry> = found.into_iter().map(|(entry, _)| entry).collect();
        entries.sort();
        entries.dedup();
        let mut text = String::from(
            "# Statements the SQL check accepts although they do not prepare against a fresh\n\
             # schema of their mode (prepare), or walk every turn (scan). Only shrinks; see\n\
             # src/db/statements_tests.rs.\n",
        );
        for entry in entries {
            text.push_str(&entry.render());
            text.push('\n');
        }
        fs::write(&path, text)?;
        return Ok(());
    }
    let mut report = String::new();
    for (entry, detail) in &new {
        report.push_str(&format!(
            "new {}: {detail}\n  {}\n",
            entry.kind, entry.preview
        ));
    }
    for entry in &fixed {
        report.push_str(&format!(
            "listed but fine now, remove it from {BASELINE}: {}\n",
            entry.render()
        ));
    }
    assert!(report.is_empty(), "{report}");
    Ok(())
}

#[test]
fn literals_and_statements_are_read_as_written() {
    let source = "let a = 'x'; // \"SELECT ignored\"\nlet q = \"SELECT 1;\\\n   SELECT 'a;b'\";\nlet r = r#\"UPDATE t SET \"x\"=1\"#;\nlet f = format!(\"SELECT {}\", x);";
    let found = literals(source);
    let values: Vec<&str> = found.iter().map(|(_, v, _)| v.as_str()).collect();
    assert_eq!(
        values,
        ["SELECT 1;SELECT 'a;b'", "UPDATE t SET \"x\"=1", "SELECT {}"]
    );
    assert!(found[2].2, "format! templates are filled at run time");
    let split: Vec<String> = split(
        "CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE y SET a=CASE WHEN 1 THEN 2 END; END; SELECT 'a;b'",
    )
    .into_iter()
    .map(|(_, s)| s)
    .collect();
    assert_eq!(split.len(), 2, "{split:?}");
    assert_eq!(
        turn_names("SELECT 1 FROM turns t JOIN turns AS child ON child.id=t.parent WHERE 1"),
        BTreeSet::from(["turns".to_owned(), "t".to_owned(), "child".to_owned()])
    );
}
