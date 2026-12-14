//! Says so in the conversation when a running turn stops making progress.
//!
//! Progress is what the owner can see change: more answer text, or a tool
//! step that starts or finishes. Engine output that changes neither, such as
//! status pings, keeps the turn under its idle limit but is not progress, so
//! an engine that only chatters is still shown as stuck. A turn waiting on
//! the owner (an approval, question or form) is not stuck. Answer text that
//! keeps growing without doing anything useful cannot be told apart from a
//! long answer here, and counts as progress.

use crate::harness::{config, Result};
use crate::AppState;
use rusqlite::{params, Connection};
use std::time::{Duration, Instant};

/// The step that says a turn is stuck. It comes and goes with the turn's
/// progress, unlike a turn's notices, which stay.
const STALLED: &str = "minarbot-stalled";

fn show(db: &Connection, turn: &str, text: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO harness_steps(turn,id,name,state) VALUES(?,?,?,'waiting')
         ON CONFLICT(turn,id) DO UPDATE SET name=excluded.name,state=excluded.state",
        params![turn, STALLED, text],
    )?;
    Ok(())
}

fn clear(db: &Connection, turn: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM harness_steps WHERE turn=? AND id=?",
        params![turn, STALLED],
    )?;
    Ok(())
}

/// How long a turn may go without progress before it says so: half its idle
/// limit, so the note comes well before the turn is ended for being idle.
fn threshold(state: &AppState) -> Duration {
    state.config.data.turn_idle_timeout() / 2
}

/// What the owner can see of the turn so far, compared between checks.
fn seen(db: &rusqlite::Connection, turn: &str) -> Result<(i64, i64, i64, bool)> {
    Ok(db.query_row(
        "SELECT
           (SELECT coalesce(sum(length(s.text)),0) FROM provider_calls c JOIN provider_streams s ON s.call=c.seq WHERE c.turn=?1),
           (SELECT count(*) FROM harness_steps WHERE turn=?1 AND id<>?2),
           (SELECT count(*) FROM harness_steps WHERE turn=?1 AND id<>?2 AND state<>'running'),
           EXISTS(SELECT 1 FROM harness_approvals WHERE turn=?1 AND state='approval')",
        [turn, STALLED],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?)
}

/// Watches `turn` while it runs, showing the stalled note after a stretch
/// without progress and removing it once progress resumes. Never returns.
pub(super) async fn watch(
    state: &AppState,
    turn: &str,
    clock: &config::TurnClock,
) -> std::convert::Infallible {
    let limit = threshold(state);
    let every = (limit / 4).clamp(Duration::from_millis(250), Duration::from_secs(15));
    let text = format!(
        "No progress for {}",
        crate::data::providers::format_timeout(limit)
    );
    let mut last = None;
    let mut since = Instant::now();
    let mut shown = false;
    loop {
        tokio::time::sleep(every).await;
        let Ok(guard) = state.database.lock() else {
            continue;
        };
        let db = &guard.connection;
        let Ok(now) = seen(db, turn) else {
            continue;
        };
        let waiting = now.3 || clock.waiting();
        if waiting || last != Some(now) {
            last = Some(now);
            since = Instant::now();
            if shown && clear(db, turn).is_ok() {
                shown = false;
            }
        } else if !shown && since.elapsed() >= limit {
            shown = show(db, turn, &text).is_ok();
        }
    }
}

/// Removes the stalled note from a turn that went on to finish.
pub(super) fn settle(state: &AppState, turn: &str) {
    if let Ok(guard) = state.database.lock() {
        let _ = clear(&guard.connection, turn);
    }
}
