//! What the database sheds once nothing reads it again, and the upkeep that
//! keeps its file in proportion to what the owner can see.
//!
//! [`RULES`] lists every kind of row that is only needed for a while, with
//! its lifetime. Everything else is kept: a conversation, its step list and
//! step details, its files, checkpoints, usage numbers and run scores all
//! stay as long as the conversation does.
//!
//! One background service removes expired rows in batches of [`BATCH`], each
//! in its own short hold of the database, then returns free pages to the
//! disk and refreshes the query planner's statistics. None of the tables it
//! prunes is one a conversation page reads, so pruning notes no turn as
//! changed, and its commits wake nobody. A pass runs only after the database
//! changed since the last one, so an idle server does no work at all.

use crate::{db::Shared, AppState};
use rusqlite::Connection;
use std::time::{Duration, Instant};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// One kind of row nothing reads once it is old enough.
pub(crate) struct Rule {
    /// The table the rows are in.
    pub table: &'static str,
    /// How long a row stays after it qualifies, in milliseconds.
    pub lifetime: i64,
    /// Deletes at most `?2` expired rows, given the cutoff `?1` in
    /// milliseconds since the epoch.
    delete: &'static str,
}

/// Every kind of row with a lifetime.
pub(crate) const RULES: &[Rule] = &[
    // The streaming copy of a reply. An open page reads it only while the turn
    // is unfinished; a done turn shows its stored reply and step list instead.
    Rule {
        table: "provider_streams",
        lifetime: HOUR,
        delete: "DELETE FROM provider_streams WHERE call IN(SELECT s.call FROM provider_streams s CROSS JOIN provider_calls c ON c.seq=s.call CROSS JOIN turns t ON t.id=c.turn WHERE t.status='done' AND t.reply IS NOT NULL AND c.finished<strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000.0,'unixepoch') LIMIT ?2)",
    },
    // The tool sign-in of a turn's engine session. It is revoked when the turn
    // ends and refused from then on, which a missing token is too.
    Rule {
        table: "mcp_server_tokens",
        lifetime: DAY,
        delete: "DELETE FROM mcp_server_tokens WHERE id IN(SELECT id FROM mcp_server_tokens WHERE kind='session' AND (revoked<?1 OR expires<?1) AND NOT EXISTS(SELECT 1 FROM mcp_server_messages m WHERE m.caller=mcp_server_tokens.id) LIMIT ?2)",
    },
    // The answer to a sent message, kept so a resent request gets the same
    // answer. Only a client retrying moments later resends one.
    Rule {
        table: "dispatch_commands",
        lifetime: 30 * DAY,
        delete: "DELETE FROM dispatch_commands WHERE id IN(SELECT d.id FROM dispatch_commands d LEFT JOIN turns t ON t.id=d.id WHERE t.id IS NULL OR t.created<strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000.0,'unixepoch') LIMIT ?2)",
    },
    // The mark that a turn took in the replies waiting for it when it started.
    // Only a turn that starts again reads it, and a done turn does not.
    Rule {
        table: "agent_reply_captures",
        lifetime: 30 * DAY,
        delete: "DELETE FROM agent_reply_captures WHERE turn IN(SELECT c.turn FROM agent_reply_captures c CROSS JOIN turns t ON t.id=c.turn WHERE t.status='done' AND t.created<strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000.0,'unixepoch') LIMIT ?2)",
    },
    // The mark that the phone heard of an event. A question or approval still
    // waiting keeps its mark, so it is announced once however long it waits.
    Rule {
        table: "push_events",
        lifetime: 30 * DAY,
        delete: "DELETE FROM push_events WHERE key IN(SELECT key FROM push_events WHERE created<?1 AND key NOT IN(SELECT coalesce(a.kind||':'||a.turn||':'||a.request,'') FROM conversation_attention a) LIMIT ?2)",
    },
];

/// Rows one hold of the database removes at most.
pub(crate) const BATCH: i64 = 200;
/// Free pages kept for new rows; past this, free pages return to the disk.
const SLACK_PAGES: i64 = 1024;
/// Pages one hold returns to the disk at most.
const VACUUM_PAGES: i64 = 64;
/// Rows the planner reads per index when it refreshes its statistics.
const ANALYSIS_LIMIT: i64 = 1000;
/// How often the service looks for work.
const PERIOD: Duration = Duration::from_secs(3600);
/// The pause between two holds, so a turn waiting for the database gets it.
const PAUSE: Duration = Duration::from_millis(20);

/// What a pass did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Report {
    /// Rows removed, by table.
    pub removed: Vec<(&'static str, usize)>,
    /// Pages returned to the disk.
    pub returned: i64,
    /// The longest single hold of the database, and what it did.
    pub longest: Duration,
    pub slowest: &'static str,
    /// Holds taken.
    pub holds: usize,
}

impl Report {
    pub fn total(&self) -> usize {
        self.removed.iter().map(|(_, rows)| rows).sum()
    }
}

/// Removes up to [`BATCH`] expired rows of `rule`.
pub(crate) fn prune(db: &Connection, rule: &Rule, now: i64) -> rusqlite::Result<usize> {
    if !crate::data::table(db, rule.table).unwrap_or(false) {
        return Ok(0);
    }
    db.execute(rule.delete, rusqlite::params![now - rule.lifetime, BATCH])
}

/// Returns up to [`VACUUM_PAGES`] free pages past [`SLACK_PAGES`] to the
/// disk. A database made before incremental vacuuming keeps its free pages
/// for new rows instead.
fn give_back(db: &Connection) -> rusqlite::Result<i64> {
    let mode: i64 = db.pragma_query_value(None, "auto_vacuum", |row| row.get(0))?;
    if mode != 2 {
        return Ok(0);
    }
    let free: i64 = db.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    let pages = (free - SLACK_PAGES).min(VACUUM_PAGES);
    if pages <= 0 {
        return Ok(0);
    }
    // The pragma frees one page per row it steps through.
    let mut statement = db.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
    let mut rows = statement.query([])?;
    while rows.next()?.is_some() {}
    drop(rows);
    let left: i64 = db.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    Ok(free - left)
}

/// Refreshes the statistics the query planner chooses indexes by, reading
/// at most [`ANALYSIS_LIMIT`] rows of each index it looks at.
fn optimize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(&format!(
        "PRAGMA analysis_limit={ANALYSIS_LIMIT}; PRAGMA optimize;"
    ))
}

/// Runs `work` in one hold of the database, timed in `report`; none when
/// the database cannot be held.
fn held<T>(
    database: &Shared,
    report: &mut Report,
    step: &'static str,
    work: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Option<rusqlite::Result<T>> {
    let started = Instant::now();
    let guard = database.lock_unannounced().ok()?;
    let result = work(&guard.connection);
    drop(guard);
    let took = started.elapsed();
    if took > report.longest {
        report.longest = took;
        report.slowest = step;
    }
    report.holds += 1;
    Some(result)
}

/// One pass: every rule until nothing is left to remove, then free pages
/// back to the disk, then fresh statistics. Each step is its own hold of
/// the database, and `pause` runs between two holds.
pub(crate) async fn pass<F, P>(database: &Shared, now: i64, mut pause: P) -> Report
where
    P: FnMut() -> F,
    F: std::future::Future<Output = ()>,
{
    let mut report = Report::default();
    for rule in RULES {
        let mut removed = 0;
        loop {
            if report.holds > 0 {
                pause().await;
            }
            let rows = match held(database, &mut report, rule.table, |db| prune(db, rule, now)) {
                None => return report,
                Some(Ok(rows)) => rows,
                Some(Err(error)) => {
                    eprintln!("Database upkeep could not prune {}: {error}", rule.table);
                    break;
                }
            };
            removed += rows;
            if rows < BATCH as usize {
                break;
            }
        }
        if removed > 0 {
            report.removed.push((rule.table, removed));
        }
    }
    loop {
        pause().await;
        match held(database, &mut report, "free pages", give_back) {
            None => return report,
            Some(Ok(0)) => break,
            Some(Ok(pages)) => report.returned += pages,
            Some(Err(error)) => {
                eprintln!("Database upkeep could not return free pages: {error}");
                break;
            }
        }
    }
    pause().await;
    if let Some(Err(error)) = held(database, &mut report, "statistics", optimize) {
        eprintln!("Database upkeep could not refresh statistics: {error}");
    }
    report
}

/// Rows the server's connection has changed since it opened.
fn written(database: &Shared) -> Option<u64> {
    database
        .lock_unannounced()
        .ok()
        .map(|guard| guard.connection.total_changes())
}

/// The upkeep service of a local server: a pass an hour, skipped when
/// nothing was written since the last one.
pub async fn run(state: AppState) {
    if state.auth.is_some() {
        return;
    }
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + PERIOD, PERIOD);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seen = None;
    loop {
        timer.tick().await;
        if crate::updates::pending(&state) {
            continue;
        }
        let Some(changes) = written(&state.database) else {
            continue;
        };
        if seen == Some(changes) {
            continue;
        }
        let report = pass(&state.database, state.config.now(), || {
            tokio::time::sleep(PAUSE)
        })
        .await;
        if report.total() > 0 || report.returned > 0 {
            eprintln!(
                "Database upkeep removed {} rows and returned {} pages in {} holds, the longest {} ms ({}).",
                report.total(),
                report.returned,
                report.holds,
                report.longest.as_millis(),
                report.slowest
            );
        }
        seen = written(&state.database);
    }
}

#[cfg(test)]
mod tests;
