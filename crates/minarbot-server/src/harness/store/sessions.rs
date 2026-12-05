//! Saved harness sessions, so a conversation resumes in the same session.

use crate::data::{error, exists, string};
use crate::harness::{process, Result};
use crate::{web::Failure, AppState};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

/// The code of a failure caused by a saved harness session the engine no
/// longer has. The session is already forgotten, so the turn can run again.
pub const SESSION_MISSING: &str = "harness_session_missing";

/// Forgets the saved session `id` of this turn's conversation.
pub(super) fn forget_session(
    state: &AppState,
    turn: &Value,
    runtime: &str,
    workspace: &Path,
    id: &str,
) -> Result<()> {
    let conversation = turn["channel"]
        .as_str()
        .or(turn["thread"].as_str())
        .unwrap_or("direct");
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    db.connection.execute(
        "DELETE FROM harness_sessions WHERE agent=? AND conversation=? AND runtime=? AND workspace=? AND session=?",
        rusqlite::params![string(turn, "agent"), conversation, runtime, workspace.to_str(), id],
    )?;
    Ok(())
}
pub(super) fn save_session(
    state: &AppState,
    turn: &Value,
    runtime: &str,
    workspace: &Path,
    id: &str,
) -> Result<()> {
    if id.is_empty() || id.len() > 256 {
        return Err(error(502, "Harness session identifier is invalid."));
    }
    let conversation = turn["channel"]
        .as_str()
        .or(turn["thread"].as_str())
        .unwrap_or("direct");
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    if !exists(
        &db.connection,
        "SELECT 1 FROM turns WHERE id=? AND status='running'",
        [string(turn, "id")],
    )? {
        return Err(process::stopped());
    }
    // Restart context comes from the transcript. Its native session is ephemeral.
    if turn["dispatch_mode"] != "restart" {
        db.connection.execute("INSERT INTO harness_sessions VALUES(?,?,?,?,?) ON CONFLICT(agent,conversation,runtime,workspace) DO UPDATE SET session=excluded.session",rusqlite::params![string(turn, "agent"),conversation,runtime,workspace.to_str(),id])?;
        db.connection.execute(
            "DELETE FROM harness_session_context WHERE session NOT IN(SELECT session FROM harness_sessions)",
            [],
        )?;
    }
    Ok(())
}

/// The context keys a saved session has already received: earlier turns,
/// the compaction summary and a fork transcript (see `turns::execution`).
pub(super) fn seen(state: &AppState, session: &str) -> Result<HashSet<String>> {
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    let mut statement = db
        .connection
        .prepare("SELECT key FROM harness_session_context WHERE session=?")?;
    let keys = statement
        .query_map([session], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(keys)
}

/// Records that `session` now holds this turn and every keyed message of this
/// call, so a later resume sends only what it has not seen. Only a saved
/// session counts: restart, private and Pi sessions are never resumed.
pub(super) fn remember_context(
    state: &AppState,
    session: &str,
    turn: &Value,
    messages: &[Value],
) -> Result<()> {
    let current = format!("turn:{}", string(turn, "id"));
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    let keys = messages
        .iter()
        .filter_map(|message| message["key"].as_str());
    for key in keys.chain([current.as_str()]) {
        db.connection.execute(
            "INSERT OR IGNORE INTO harness_session_context SELECT ?1,?2 WHERE EXISTS(SELECT 1 FROM harness_sessions WHERE session=?1)",
            [session, key],
        )?;
    }
    Ok(())
}
