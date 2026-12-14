//! Notices a turn shows in the conversation about side steps it skipped: a
//! checkpoint that left files out or could not be saved, or a folder
//! `AGENTS.md` it did not use. The first notice of each kind stays, so a
//! resumed turn keeps the reason it first gave.

use crate::web::Failure;
use rusqlite::Connection;
use serde_json::Value;

type Result<T> = std::result::Result<T, Failure>;

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS turn_notices(turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,kind TEXT NOT NULL,text TEXT NOT NULL,PRIMARY KEY(turn,kind)) STRICT;")?;
    Ok(())
}

pub(crate) fn record(db: &Connection, turn: &str, kind: &str, text: &str) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO turn_notices(turn,kind,text) SELECT id,?,? FROM turns WHERE id=?",
        [kind, text, turn],
    )?;
    Ok(())
}

/// The turn's notices, in the order the turn met them.
pub(crate) fn list(db: &Connection, turn: &str) -> Result<Vec<Value>> {
    let mut statement = db.prepare("SELECT text FROM turn_notices WHERE turn=? ORDER BY rowid")?;
    let texts = statement
        .query_map([turn], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(texts.into_iter().map(Value::String).collect())
}
