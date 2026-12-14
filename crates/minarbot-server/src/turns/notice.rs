//! Notes a turn shows among its steps: what it ran without, that its agent
//! engine started over, or that it stopped making progress. Each note is a
//! step row with a fixed ID, so showing it again replaces it.

use rusqlite::{params, Connection};

/// The turn ran without its connected-app tools.
pub(crate) const CONNECTED_APPS: &str = "notice-connected-apps";
/// The engine could not resume its session and started a new one.
pub(crate) const NEW_SESSION: &str = "notice-new-session";
/// The turn has made no progress for a while.
pub(crate) const STALLED: &str = "notice-stalled";

/// Shows `text` on `turn` as the note `id`, in the step state `state`.
pub(crate) fn show(
    db: &Connection,
    turn: &str,
    id: &str,
    text: &str,
    state: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO harness_steps(turn,id,name,state) VALUES(?,?,?,?)
         ON CONFLICT(turn,id) DO UPDATE SET name=excluded.name,state=excluded.state",
        params![turn, id, text, state],
    )?;
    Ok(())
}

/// Removes the note `id` from `turn`.
pub(crate) fn clear(db: &Connection, turn: &str, id: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM harness_steps WHERE turn=? AND id=?",
        params![turn, id],
    )?;
    Ok(())
}
