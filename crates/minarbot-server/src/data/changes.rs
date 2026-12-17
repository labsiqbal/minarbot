//! Which turns of a conversation changed since a page last read them, so an
//! open conversation reads only those. Database triggers note each change
//! (see `changes/schema.rs`); a cursor names the database and the revision a
//! page was read at.

use super::*;
use rusqlite::OptionalExtension;
use std::collections::HashMap;

mod schema;
#[cfg(test)]
pub(crate) use schema::turn_change_tables;
use schema::{turn_change_objects, TURN_CHANGE_TABLES};

/// More changed turns than this are read as a whole page instead.
const MOST_CHANGES: i64 = 200;

/// Creates the tables, views and triggers. A trigger or view whose stored
/// definition differs from the wanted one is replaced, and one no longer
/// wanted is dropped, so a start that finds the current ones changes
/// nothing. Triggers of tables this database lacks are left out.
pub fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(TURN_CHANGE_TABLES)?;
    let objects = turn_change_objects();
    let mut stored = HashMap::new();
    {
        let mut statement = db.prepare(
            "SELECT type,name,sql FROM sqlite_schema WHERE type IN('view','trigger') AND (name IN('turn_touch','turn_reset','turn_touch_insert','turn_reset_insert') OR name GLOB 'turn_changes_*')",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                (row.get::<_, String>(0)?, row.get::<_, String>(2)?),
            ))
        })?;
        for row in rows {
            let (name, kind_sql) = row?;
            stored.insert(name, kind_sql);
        }
    }
    for (name, (kind, sql)) in &stored {
        let wanted = objects.iter().find(|(wanted, _)| wanted == name);
        if wanted.is_none_or(|(_, wanted)| wanted != sql) {
            // Dropping a view drops its triggers; they are created again below.
            db.execute_batch(&format!(
                "DROP {} IF EXISTS \"{name}\"",
                kind.to_uppercase()
            ))?;
        }
    }
    for (name, sql) in &objects {
        let exists = db
            .query_row("SELECT 1 FROM sqlite_schema WHERE name=?", [name], |_| {
                Ok(())
            })
            .optional()?
            .is_some();
        if !exists && applies(db, sql)? {
            db.execute_batch(sql)?;
        }
    }
    Ok(())
}

/// Whether the table a trigger is on (and any optional table it queries)
/// exists here.
fn applies(db: &Connection, sql: &str) -> rusqlite::Result<bool> {
    let exists = |name: &str| -> rusqlite::Result<bool> {
        Ok(db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE name=? AND type IN('table','view')",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    let Some(table) = schema::trigger_table(sql) else {
        return Ok(true);
    };
    if !exists(table)? {
        return Ok(false);
    }
    if sql.contains("FROM vulp_handoffs") && !exists("vulp_handoffs")? {
        return Ok(false);
    }
    Ok(true)
}

/// How `turn_changes` names the conversation of a page.
pub fn conversation(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// Where the database stands: its epoch and its newest revision. A page read
/// under the same lock is current as of this position. A database without
/// change notes (a canonical one) has none: its pages are read whole.
fn position(db: &Connection) -> Result<Option<(String, i64)>> {
    if !table(db, "turn_change_epoch")? {
        return Ok(None);
    }
    Ok(Some(db.query_row(
        "SELECT (SELECT epoch FROM turn_change_epoch WHERE id=1),coalesce((SELECT max(revision) FROM turn_changes),0)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?))
}

/// The newest revision that concerns one conversation: its own changes and
/// the changes every conversation reads.
pub fn revision(db: &Connection, conversation: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT max(coalesce((SELECT max(revision) FROM turn_changes WHERE conversation=?1),0),coalesce((SELECT revision FROM turn_changes WHERE conversation='*' AND turn=''),0))",
        [conversation],
        |row| row.get(0),
    )?)
}

/// The cursor a page of one conversation is current at: a change to the
/// conversation moves it, a change elsewhere does not.
/// Empty when the database keeps no change notes.
pub fn conversation_cursor(db: &Connection, conversation: &str) -> Result<String> {
    let Some((epoch, _)) = position(db)? else {
        return Ok(String::new());
    };
    Ok(format!("{epoch}.{}", revision(db, conversation)?))
}

/// What changed in a conversation since `after`.
#[derive(Debug, PartialEq)]
pub enum Since {
    /// The page has to be read whole: the cursor names another database or
    /// a revision this one never reached, a change every conversation reads
    /// happened, or too many turns changed.
    Full,
    /// The turns changed since, and those removed from the conversation.
    Turns {
        changed: Vec<String>,
        removed: Vec<String>,
    },
}

/// What changed in a conversation since `after`, with the cursor the
/// answer brings a page to (empty when the database keeps no change notes).
pub fn since(db: &Connection, conversation: &str, after: &str) -> Result<(String, Since)> {
    let Some((current_epoch, current)) = position(db)? else {
        return Ok((String::new(), Since::Full));
    };
    let cursor = format!("{current_epoch}.{current}");
    Ok((
        cursor,
        since_position(db, conversation, after, &current_epoch, current)?,
    ))
}

fn since_position(
    db: &Connection,
    conversation: &str,
    after: &str,
    current_epoch: &str,
    current: i64,
) -> Result<Since> {
    let Some((epoch, revision)) = after
        .split_once('.')
        .and_then(|(epoch, revision)| Some((epoch, revision.parse::<i64>().ok()?)))
    else {
        return Ok(Since::Full);
    };
    if epoch != current_epoch || !(0..=current).contains(&revision) {
        return Ok(Since::Full);
    }
    if revision == current {
        return Ok(Since::Turns {
            changed: Vec::new(),
            removed: Vec::new(),
        });
    }
    let reset: i64 = db.query_row(
        "SELECT coalesce((SELECT revision FROM turn_changes WHERE conversation='*' AND turn=''),0)",
        [],
        |row| row.get(0),
    )?;
    if reset > revision {
        return Ok(Since::Full);
    }
    let mut statement = db.prepare_cached(
        "SELECT turn,removed FROM turn_changes WHERE conversation=? AND revision>? ORDER BY revision LIMIT ?",
    )?;
    let rows = statement
        .query_map(
            rusqlite::params![conversation, revision, MOST_CHANGES + 1],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? == 1)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.len() as i64 > MOST_CHANGES {
        return Ok(Since::Full);
    }
    let (removed, changed) = rows
        .into_iter()
        .partition::<Vec<_>, _>(|(_, removed)| *removed);
    Ok(Since::Turns {
        changed: changed.into_iter().map(|(turn, _)| turn).collect(),
        removed: removed.into_iter().map(|(turn, _)| turn).collect(),
    })
}

#[cfg(test)]
mod tests;
