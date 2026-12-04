//! Saved harness sessions, so a conversation resumes in the same session.

use crate::data::{error, exists, string};
use crate::harness::{process, Result};
use crate::{web::Failure, AppState};
use serde_json::Value;
use std::path::Path;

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
    }
    Ok(())
}
