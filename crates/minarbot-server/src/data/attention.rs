//! What needs the owner in a conversation: the indexes, the trigger and the
//! `conversation_attention` view that the sidebar, the conversation lists and
//! push notifications read.

use rusqlite::{Connection, OptionalExtension};

const VIEW: &str = include_str!("attention-view.sql");

/// Creates them. A database keeps the view it was created with, so a view
/// whose definition differs from `attention-view.sql` is replaced. A start
/// that finds the current view leaves the schema alone.
pub fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("attention.sql"))?;
    let wanted = VIEW.trim().trim_end_matches(';');
    let stored: Option<String> = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='view' AND name='conversation_attention'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if stored.as_deref() != Some(wanted) {
        db.execute_batch(&format!(
            "DROP VIEW IF EXISTS conversation_attention;{wanted}"
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(db: &Connection) -> rusqlite::Result<i64> {
        db.query_row("PRAGMA schema_version", [], |row| row.get(0))
    }

    #[test]
    fn an_earlier_view_is_replaced_once_and_the_current_one_is_left_alone() -> crate::db::Result<()>
    {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE questions(turn,id,answer);
             CREATE TABLE composio_calls(turn,call_id,state);
             CREATE TABLE harness_approvals(turn,id,state);
             CREATE TABLE computer_waits(turn,call_id,state);
             CREATE TABLE turns(seq INTEGER PRIMARY KEY,id,status,attention_finished_at);
             CREATE VIEW conversation_attention AS SELECT id AS turn FROM turns;",
        )?;
        initialize(&db)?;
        let stored: String = db.query_row(
            "SELECT sql FROM sqlite_schema WHERE name='conversation_attention'",
            [],
            |row| row.get(0),
        )?;
        assert!(stored.contains("CROSS JOIN turns t"), "{stored}");
        let replaced = version(&db)?;
        initialize(&db)?;
        assert_eq!(version(&db)?, replaced, "a second start changed the schema");
        Ok(())
    }
}
