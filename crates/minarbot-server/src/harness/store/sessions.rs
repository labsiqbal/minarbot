//! Saved harness sessions, so a conversation resumes in the same session.

use crate::data::{error, exists, string};
use crate::harness::{process, Result};
use crate::{web::Failure, AppState};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

/// The code of a failure caused by a saved harness session the engine no
/// longer has. The session is already forgotten, so the turn can run again.
pub const SESSION_MISSING: &str = "harness_session_missing";

/// The engine no longer has the saved session `id` of this turn's
/// conversation: forgets it and tells the owner in the turn, so the turn can
/// run again in a new session. Minarbot then sends the whole conversation,
/// since the new session has seen none of it.
pub(super) fn lost_session(
    state: &AppState,
    turn: &Value,
    runtime: &str,
    workspace: &Path,
    id: &str,
) -> Result<Failure> {
    forget_session(state, turn, runtime, workspace, id)?;
    let engine = crate::harness::label(runtime);
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    crate::turns::notices::record(
        &db.connection,
        string(turn, "id"),
        "new-session",
        &format!("{engine} no longer had this conversation's session, so a new one started."),
    )?;
    Ok(Failure::new(
        502,
        SESSION_MISSING,
        format!("{engine} no longer had this conversation's session."),
    ))
}

/// Forgets the saved session `id` of this turn's conversation.
fn forget_session(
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
    // What the lost session had seen goes with it, so a session that takes
    // its place gets the whole conversation.
    db.connection.execute(
        "DELETE FROM harness_session_context WHERE session=?1 AND NOT EXISTS(SELECT 1 FROM harness_sessions WHERE session=?1)",
        [id],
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

/// The key under which a saved session holds `message`, if it is one a
/// session keeps: an explicit key (an earlier turn, the request, a call of
/// the journal, the compaction summary, a fork transcript; see
/// `turns::execution`), and for a system message its content, so the
/// project conventions, memory, skills, the agent's own instructions and the
/// roster go once per session and again only when they change. The base
/// instructions that lead the first system message go natively, so they
/// are left out of its key. A message marked `each_turn` (what belongs to
/// one message alone) has no key and always goes.
pub(super) fn key(message: &Value) -> Option<String> {
    if let Some(key) = message["key"].as_str() {
        return Some(key.to_owned());
    }
    if message["role"] != "system" || message["each_turn"] == true {
        return None;
    }
    let content = context(message)?;
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
    Some(format!("context:{}", &digest[..32]))
}

/// The text of a system message a harness gets in its prompt: without the
/// base instructions it receives natively. `None` when nothing is left.
pub(super) fn context(message: &Value) -> Option<&str> {
    let content = message["content"].as_str()?;
    let leading = message["instructions_bytes"].as_u64().unwrap_or(0) as usize;
    let rest = content.get(leading..).unwrap_or(content).trim_start();
    (!rest.trim().is_empty()).then_some(rest)
}

/// The context keys a saved session has already received (see [`key`]).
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
/// session counts: restart and private sessions are never resumed.
pub(super) fn remember_context(
    state: &AppState,
    session: &str,
    turn: &Value,
    messages: &[Value],
    extra: &[String],
) -> Result<()> {
    let current = format!("turn:{}", string(turn, "id"));
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    let keys = messages
        .iter()
        .filter_map(key)
        .chain(extra.iter().cloned())
        .chain([current]);
    for key in keys {
        let key = key.as_str();
        db.connection.execute(
            "INSERT OR IGNORE INTO harness_session_context SELECT ?1,?2 WHERE EXISTS(SELECT 1 FROM harness_sessions WHERE session=?1)",
            [session, key],
        )?;
    }
    Ok(())
}

/// Whether the saved session this turn will resume already holds every
/// earlier turn of `turns`, so a summary of them would tell it nothing new.
/// A turn that runs elsewhere (a backup instance, a swarm worker, a restart,
/// a sandbox) or has no saved session yet holds none of them.
pub(crate) fn holds(
    state: &AppState,
    db: &rusqlite::Connection,
    turn: &Value,
    turns: &[&str],
) -> Result<bool> {
    let id = string(turn, "id");
    let profile = crate::data::agents::read(db, string(turn, "agent"))?;
    if string(&profile, "isolationMode") == "sandboxed"
        || crate::swarm::worker_harness_override(db, id)?.is_some()
        || crate::data::agents::fallback::active_turn(db, id)?.is_some()
        || exists(
            db,
            "SELECT 1 FROM dispatch_links WHERE target_turn=? AND mode='restart'",
            [id],
        )?
    {
        return Ok(false);
    }
    let Some(instance) = crate::data::provider_instances::instance_from_db(
        db,
        string(&profile, "provider_instance"),
    )?
    else {
        return Ok(false);
    };
    let Some(workspace) = crate::turns::harness::workspace(state, db, turn)? else {
        return Ok(false);
    };
    let conversation = turn["channel"]
        .as_str()
        .or(turn["thread"].as_str())
        .unwrap_or("direct");
    let Some(session) = crate::data::one(
        db,
        "SELECT session FROM harness_sessions WHERE agent=? AND conversation=? AND runtime=? AND workspace=?",
        rusqlite::params![string(turn, "agent"), conversation, string(&instance, "kind"), workspace.directory.to_str()],
    )?
    else {
        return Ok(false);
    };
    let session = string(&session, "session");
    for turn in turns {
        if !exists(
            db,
            "SELECT 1 FROM harness_session_context WHERE session=? AND key=?",
            [session, &format!("turn:{turn}")],
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}
