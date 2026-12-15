//! A request's work: list the tables, or run one statement and record who
//! owns the tables it creates.

use super::{
    answer::{Answer, Cell, Rows},
    authorize::{authorizer, identifier, truthy, Authority},
    json_size, names, statement, texts, Failure,
};
use crate::sync::Mutex;
use rusqlite::{fallible_iterator::FallibleIterator, limits::Limit, Batch, Connection};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const RESULT_LIMIT: usize = 128 * 1024;
const TABLE_LIMIT: usize = 120 * 1024;
const PAGE_ROWS: usize = 200;
const PAGE_TABLES: usize = 20;
const NAME_LIMIT: usize = 128;

/// Runs the request. Returns the result and whether the database changed.
pub(super) fn answer(db: &mut Connection, request: &Value) -> Result<(Answer, bool), Failure> {
    let owners = names(db, "SELECT lower(name),owner FROM minarbot_owners")
        .map_err(|e| Failure::Stop(e.to_string()))?;
    let indexes = names(
        db,
        "SELECT lower(name),tbl_name FROM sqlite_schema WHERE type='index'",
    )
    .map_err(|e| Failure::Stop(e.to_string()))?;
    let Some(mode) = request.get("mode") else {
        return Err(Failure::Stop("The request has no mode.".to_owned()));
    };
    let (answer, changed) = if mode == "list" {
        (list(db, request)?, false)
    } else {
        let authority = Authority {
            owner: request.get("owner").cloned().unwrap_or(Value::Null),
            admin: truthy(request.get("admin")),
            readonly: truthy(request.get("readonly")),
            owners,
            indexes,
            created: HashSet::new(),
            changed: false,
        };
        execute(db, request, mode == "drop", authority)?
    };
    if answer.size() > RESULT_LIMIT {
        return Err(too_large());
    }
    Ok((answer, changed))
}

fn too_large() -> Failure {
    Failure::Answer("Query result exceeds 128 KiB. Choose fewer columns or a smaller page.".into())
}

/// A page of tables after `after`, each with its owner and columns.
fn list(db: &Connection, request: &Value) -> Result<Answer, Failure> {
    let after = statement::sql_value(request.get("after").unwrap_or(&json!("")))?;
    let tables = texts::<2>(
        db,
        "SELECT m.name,o.owner FROM sqlite_schema m JOIN minarbot_owners o ON o.name=m.name WHERE m.type='table' AND m.name>? ORDER BY m.name LIMIT 21",
        [after],
    )?;
    let mut items = Vec::new();
    let mut sizes = Vec::new();
    for [name, owner] in tables.iter().take(PAGE_TABLES) {
        let pragma = format!("PRAGMA table_info(\"{}\")", name.replace('"', "\"\""));
        let mut columns = Vec::new();
        let mut statement = db.prepare(&pragma)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            columns.push(json!({
                "name": row.get::<_, String>(1)?,
                "type": row.get::<_, String>(2)?,
                "notnull": row.get::<_, i64>(3)? != 0,
                "primary_key": row.get::<_, i64>(5)? != 0,
            }));
        }
        let item = json!({"name": name, "owner": owner, "columns": columns});
        sizes.push(json_size::value(&item));
        if json_size::list(sizes.iter().copied()) > TABLE_LIMIT {
            break;
        }
        items.push(item);
    }
    if !tables.is_empty() && items.is_empty() {
        return Err(Failure::Answer(
            "Table metadata exceeds the result limit.".into(),
        ));
    }
    let next_after = if tables.len() > items.len() {
        items.last().map(|item| item["name"].clone())
    } else {
        None
    };
    Ok(Answer::Tables(
        json!({"tables": items, "next_after": next_after}),
    ))
}

/// Runs the request's statement (or drops its table) in one transaction,
/// then records the owners of tables it created and forgets dropped ones.
fn execute(
    db: &mut Connection,
    request: &Value,
    drop: bool,
    authority: Authority,
) -> Result<(Answer, bool), Failure> {
    let before: HashMap<String, String> = texts::<1>(
        db,
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB 'minarbot_*'",
        [],
    )?
    .into_iter()
    .map(|[name]| (identifier(&name), name))
    .collect();
    db.execute_batch("BEGIN")?;
    let changes_before = db.total_changes();
    let owner = authority.owner.clone();
    let authority = Arc::new(Mutex::new(authority));
    db.authorizer(Some(authorizer(Arc::clone(&authority))))?;
    let sql = if drop {
        match request.get("table") {
            Some(Value::String(table)) => format!("DROP TABLE \"{}\"", table.replace('"', "\"\"")),
            _ => return Err(Failure::Stop("The request has no table.".to_owned())),
        }
    } else {
        match request.get("sql") {
            Some(Value::String(sql)) => sql.clone(),
            _ => return Err(Failure::Stop("The request has no SQL.".to_owned())),
        }
    };
    let (columns, rows) = step(db, &sql, request.get("parameters"))?;
    let changes = db.total_changes() - changes_before;
    db.authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)?;
    let changed = authority.lock().changed;
    let answer = Answer::Rows(Rows {
        columns,
        truncated: rows.len() > PAGE_ROWS,
        rows: rows.into_iter().take(PAGE_ROWS).collect(),
        changes,
    });
    if answer.size() > RESULT_LIMIT {
        return Err(too_large());
    }
    let tables: Vec<String> = texts::<1>(
        db,
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*'",
        [],
    )?
    .into_iter()
    .map(|[name]| name)
    .collect();
    if tables.iter().any(|name| {
        name != "minarbot_owners"
            && (name.chars().count() > NAME_LIMIT || identifier(name).starts_with("minarbot_"))
    }) {
        return Err(Failure::Answer(
            "Table name is protected or exceeds 128 characters.".into(),
        ));
    }
    let after: HashMap<String, String> = tables
        .into_iter()
        .filter(|name| name != "minarbot_owners")
        .map(|name| (identifier(&name), name))
        .collect();
    for (key, name) in &before {
        if !after.contains_key(key) {
            db.execute("DELETE FROM minarbot_owners WHERE name=?", [name])?;
        }
    }
    for (key, name) in &after {
        if !before.contains_key(key) {
            let mut insert = db.prepare("INSERT INTO minarbot_owners VALUES (?,?)")?;
            insert.raw_bind_parameter(1, name)?;
            statement::bind_one(&mut insert, 2, &owner)?;
            insert.raw_execute()?;
        }
    }
    db.execute_batch("COMMIT")?;
    Ok((answer, changed))
}

/// Prepares the first statement of `sql`, binds its parameters and reads up
/// to one row past a page, stepping once more after the last row read. It
/// keeps the page's rows only while they fit the result limit, and of the
/// row past the page nothing but that it exists.
fn step(
    db: &Connection,
    sql: &str,
    parameters: Option<&Value>,
) -> Result<(Vec<String>, Vec<Vec<Cell>>), Failure> {
    if sql.len() > usize::try_from(db.limit(Limit::SQLITE_LIMIT_SQL_LENGTH)?).unwrap_or(0) {
        return Err(Failure::Answer("query string is too large".into()));
    }
    if sql.contains('\0') {
        return Err(Failure::Answer(
            "the query contains a null character".into(),
        ));
    }
    let mut statement = Batch::new(db, sql).next()?;
    if statement.is_some() {
        let end = statement::first_statement_end(sql);
        if statement::has_more(sql.get(end..).unwrap_or_default()) {
            return Err(Failure::Answer(statement::ONE_STATEMENT.into()));
        }
    }
    statement::bind(statement.as_mut(), parameters)?;
    let Some(mut statement) = statement else {
        return Ok((Vec::new(), Vec::new()));
    };
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let mut found = Vec::new();
    let mut rows = statement.raw_query();
    let mut next = rows.next()?;
    if columns.is_empty() {
        return Ok((columns, found));
    }
    let mut size = 0;
    while found.len() <= PAGE_ROWS {
        let Some(row) = next else {
            break;
        };
        let kept = found.len() < PAGE_ROWS;
        let mut cells = Vec::new();
        for (index, column) in columns.iter().enumerate() {
            let cell = Cell::new(row.get_ref(index)?)
                .map_err(|bytes| Failure::Answer(statement::undecodable(column, bytes)))?;
            if kept {
                size += cell.size();
                if size > RESULT_LIMIT {
                    return Err(too_large());
                }
                cells.push(cell);
            }
        }
        found.push(cells);
        next = rows.next()?;
    }
    Ok((columns, found))
}
