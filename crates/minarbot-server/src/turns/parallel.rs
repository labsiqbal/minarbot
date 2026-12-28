//! Which of one agent's turns may run side by side.
//!
//! A conversation is an agent's direct chat (no thread, no channel), one of
//! its threads, or its place in one channel, such as a project section. A
//! conversation runs one turn at a time. Different conversations run side by
//! side without a limit unless the owner sets the agent's Parallel chats.
//! Threads and channels share that limit; the direct chat stays outside it,
//! so the owner can still reach an agent whose other conversations fill it.

use super::*;

/// The `thread_limit` (`threadLimit` in the API and in templates) of an agent
/// without a Parallel chats limit, which is what a new agent gets. Every
/// insert names it: the column's own default is the 2 older releases used.
pub(crate) const NO_LIMIT: i64 = 0;
/// The highest limit an owner can set.
const MAX_LIMIT: i64 = 32;
pub(crate) const INVALID_LIMIT: &str = "Parallel chats must be 1 to 32, or 0 for no limit.";

pub(crate) fn invalid_limit(value: &Value) -> bool {
    !integer(value, NO_LIMIT, MAX_LIMIT)
}

/// Refuses a given limit that is out of range.
pub(crate) fn check_limit(value: Option<&Value>) -> Result<()> {
    if value.is_some_and(invalid_limit) {
        return Err(error(400, INVALID_LIMIT));
    }
    Ok(())
}

/// Whether the conversation has a turn running, or one in `reserved` (a JSON
/// array of turn IDs that hold a place).
pub(super) fn busy(
    db: &Connection,
    agent: &str,
    thread: Option<&str>,
    channel: Option<&str>,
    reserved: &str,
) -> Result<bool> {
    exists(
        db,
        "SELECT 1 FROM turns WHERE agent=? AND thread IS ? AND channel IS ? AND(status='running' OR id IN(SELECT value FROM json_each(?)))",
        params![agent, thread, channel, reserved],
    )
}

/// Whether the agent's threads and channels already run as many turns as its
/// Parallel chats `limit` allows. Subagents work for a conversation already
/// counted here, so they leave the agent's other conversations free to run.
pub(super) fn full(db: &Connection, agent: &str, limit: i64, reserved: &str) -> Result<bool> {
    if limit == NO_LIMIT {
        return Ok(false);
    }
    let count: i64 = db.query_row(
        "SELECT count(*) FROM turns WHERE agent=? AND(thread IS NOT NULL OR channel IS NOT NULL) AND(status='running' OR id IN(SELECT value FROM json_each(?))) AND NOT EXISTS(SELECT 1 FROM swarm_workers sw WHERE sw.worker_turn=turns.id)",
        params![agent, reserved],
        |row| row.get(0),
    )?;
    Ok(count >= limit)
}

/// The agent's Parallel chats limit when that is what `turn` waits for: it is
/// queued, its own conversation is free, and the others fill the limit.
pub(crate) fn waits_for_limit(db: &Connection, turn: &Value) -> Result<Option<i64>> {
    let (thread, channel) = (turn["thread"].as_str(), turn["channel"].as_str());
    if turn["status"] != "queued"
        || turn["paused"] == 1
        || !turn["waiting_for"].is_null()
        || thread.or(channel).is_none()
    {
        return Ok(None);
    }
    let agent = string(turn, "agent");
    let Some(limit) = one(db, "SELECT thread_limit FROM agents WHERE id=?", [agent])?
        .and_then(|row| row["thread_limit"].as_i64())
    else {
        return Ok(None);
    };
    let waits = !busy(db, agent, thread, channel, "[]")? && full(db, agent, limit, "[]")?;
    Ok(waits.then_some(limit))
}

#[cfg(test)]
#[path = "parallel_tests.rs"]
mod tests;
