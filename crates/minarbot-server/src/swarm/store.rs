//! SQLite persistence and board-message helpers for agent-internal swarms.

use crate::data::{all, error, exists, one, string, table};
use crate::web::Failure;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;

type Result<T> = std::result::Result<T, Failure>;

pub(crate) const COORDINATOR: &str = "coordinator";
pub(crate) const MAX_WORKERS_PER_SWARM: usize = 20;
pub(crate) const MAX_SWARM_DEPTH: i64 = 2;
/// The outcome of a subagent the server stopped on its way down.
pub(crate) const SERVER_STOPPED: &str = "Server stopped while subagent was running.";

/// Creates the swarm schema if absent and idempotently adds peer-delegation
/// columns to any pre-existing `swarm_workers` table.
pub(crate) fn ensure_schema(db: &Connection) -> crate::db::Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    let mut stmt = db.prepare("PRAGMA table_info(swarm_workers)")?;
    let existing: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    for (column, ddl) in [
        (
            "spawned_by",
            "ALTER TABLE swarm_workers ADD COLUMN spawned_by TEXT NOT NULL DEFAULT 'coordinator'",
        ),
        (
            "depth",
            "ALTER TABLE swarm_workers ADD COLUMN depth INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "worker_thread",
            "ALTER TABLE swarm_workers ADD COLUMN worker_thread TEXT NOT NULL DEFAULT ''",
        ),
        (
            "wake_count",
            "ALTER TABLE swarm_workers ADD COLUMN wake_count INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "model_options",
            "ALTER TABLE swarm_workers ADD COLUMN model_options TEXT NOT NULL DEFAULT '{}'",
        ),
    ] {
        if !existing.contains(column) {
            db.execute(ddl, [])?;
        }
    }
    if !existing.contains("reported") {
        // Finished subagents of earlier runs were already reported; ones
        // still marked working are stopped by this start and reported.
        db.execute_batch(
            "ALTER TABLE swarm_workers ADD COLUMN reported INTEGER NOT NULL DEFAULT 1;
             UPDATE swarm_workers SET reported=0 WHERE state='working';",
        )?;
    }
    // Every scheduler pass looks for settled subagents still to report and
    // for working ones whose turn was cancelled.
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS swarm_workers_unreported ON swarm_workers(swarm_id) WHERE reported=0;
         CREATE INDEX IF NOT EXISTS swarm_workers_working ON swarm_workers(worker_turn) WHERE state='working';",
    )?;
    let has_turns: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='turns')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if has_turns {
        db.execute(
            "UPDATE swarm_workers
             SET worker_thread=coalesce((SELECT thread FROM turns WHERE turns.id=swarm_workers.worker_turn), '')
             WHERE worker_thread='' AND worker_turn IS NOT NULL AND worker_turn!=''",
            [],
        )?;
    }
    Ok(())
}

/// Validates a worker slug (`[a-z0-9][a-z0-9_-]{0,23}`) and rejects reserved names.
pub(crate) fn validate_worker_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return Err(error(
            400,
            "Worker name must be 1 to 24 lowercase characters matching [a-z0-9][a-z0-9_-]*.",
        ));
    }
    let bytes = trimmed.as_bytes();
    let valid_first = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let valid_rest = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_');
    if !valid_first || !valid_rest {
        return Err(error(
            400,
            "Worker name must be lowercase alphanumeric with optional '-' or '_'.",
        ));
    }
    if matches!(trimmed, "coordinator" | "all") || trimmed.starts_with("coordinator-") {
        return Err(error(400, format!("Worker name '{trimmed}' is reserved.")));
    }
    Ok(trimmed.to_owned())
}

/// Parses `@name` mentions (matching `coordinator` or any known worker slug)
/// and `@all` broadcasts from `text`.
pub(crate) fn parse_mentions(text: &str, valid_members: &[String]) -> (Vec<String>, bool) {
    let mut mentions = Vec::new();
    let mut seen = HashSet::new();
    let mut broadcast = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_word = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || matches!(bytes[i - 1], b'.' | b'_' | b'-'));
            if !preceded_by_word {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
                {
                    end += 1;
                }
                if end > start {
                    let token = text[start..end].to_ascii_lowercase();
                    if token == "all" {
                        broadcast = true;
                    } else if token == COORDINATOR
                        || valid_members.iter().any(|m| m.eq_ignore_ascii_case(&token))
                    {
                        let canonical = if token == COORDINATOR {
                            COORDINATOR.to_owned()
                        } else {
                            valid_members
                                .iter()
                                .find(|m| m.eq_ignore_ascii_case(&token))
                                .cloned()
                                .unwrap_or(token)
                        };
                        if seen.insert(canonical.clone()) {
                            mentions.push(canonical);
                        }
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    (mentions, broadcast)
}

/// Returns whether a swarm message carries a `[done]` status tag.
pub(crate) fn has_done_marker(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    if lower.starts_with("[done]") {
        return true;
    }
    // Also match `@coordinator [done] ...` or `@all [done] ...`
    if let Some(after_at) = lower.strip_prefix('@') {
        if let Some((_, rest)) = after_at.split_once(char::is_whitespace) {
            return rest.trim_start().starts_with("[done]");
        }
    }
    false
}

pub(crate) fn worker_names(db: &Connection, swarm_id: &str) -> Result<Vec<String>> {
    Ok(all(
        db,
        "SELECT name FROM swarm_workers WHERE swarm_id=? ORDER BY created_at,name",
        [swarm_id],
    )?
    .into_iter()
    .map(|row| string(&row, "name").to_owned())
    .collect())
}

pub(crate) fn find_swarm_for_turn(
    db: &Connection,
    turn_id: &str,
) -> Result<Option<(String, String)>> {
    if !table(db, "swarm_runs")? || !table(db, "swarm_workers")? {
        return Ok(None);
    }
    if let Some(row) = one(
        db,
        "SELECT swarm_id,name FROM swarm_workers WHERE worker_turn=?",
        [turn_id],
    )? {
        return Ok(Some((
            string(&row, "swarm_id").to_owned(),
            string(&row, "name").to_owned(),
        )));
    }
    if let Some(row) = one(
        db,
        "SELECT id FROM swarm_runs WHERE parent_turn=? ORDER BY created_at DESC LIMIT 1",
        [turn_id],
    )? {
        return Ok(Some((
            string(&row, "id").to_owned(),
            COORDINATOR.to_owned(),
        )));
    }
    // Subagents outlive the turn that started them, so a later turn of the
    // same conversation coordinates its latest swarm.
    if table(db, "turns")? {
        if let Some(row) = one(
            db,
            "SELECT r.id FROM swarm_runs r JOIN turns t ON t.id=?
             WHERE r.agent=t.agent AND r.thread IS t.thread AND r.channel IS t.channel
             ORDER BY r.created_at DESC LIMIT 1",
            [turn_id],
        )? {
            return Ok(Some((
                string(&row, "id").to_owned(),
                COORDINATOR.to_owned(),
            )));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn get_or_create_run(
    db: &Connection,
    parent_turn: &str,
    agent: &str,
    thread: Option<&str>,
    channel: Option<&str>,
    title: &str,
    goal: &str,
    workspace_root: &str,
    max_parallel: usize,
    now: i64,
) -> Result<Value> {
    if let Some(existing) = one(
        db,
        "SELECT * FROM swarm_runs WHERE parent_turn=? ORDER BY created_at DESC LIMIT 1",
        [parent_turn],
    )? {
        let id = string(&existing, "id").to_owned();
        db.execute(
            "UPDATE swarm_runs SET state='running',updated_at=? WHERE id=?",
            params![now, id],
        )?;
        return one(db, "SELECT * FROM swarm_runs WHERE id=?", [&id])?.ok_or_else(Failure::storage);
    }
    let id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO swarm_runs(id,parent_turn,agent,thread,channel,title,goal,workspace_root,max_parallel,state,created_at,updated_at)
         VALUES(?,?,?,?,?,?,?,?,?,'running',?,?)",
        params![
            id,
            parent_turn,
            agent,
            thread,
            channel,
            title,
            goal,
            workspace_root,
            max_parallel as i64,
            now,
            now
        ],
    )?;
    one(db, "SELECT * FROM swarm_runs WHERE id=?", [&id])?.ok_or_else(Failure::storage)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn append_event(
    db: &Connection,
    swarm_id: &str,
    sender: &str,
    kind: &str,
    text: &str,
    files: &[String],
    now: i64,
) -> Result<Value> {
    let members = worker_names(db, swarm_id)?;
    let (mentions, broadcast) = parse_mentions(text, &members);
    let seq: i64 = db.query_row(
        "SELECT coalesce(max(seq), 0) + 1 FROM swarm_events WHERE swarm_id=?",
        [swarm_id],
        |row| row.get(0),
    )?;
    let mentions_json = json!(mentions).to_string();
    let files_json = json!(files).to_string();
    db.execute(
        "INSERT INTO swarm_events(swarm_id,seq,sender,kind,text,mentions_json,broadcast,files_json,created_at)
         VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            swarm_id,
            seq,
            sender,
            kind,
            text,
            mentions_json,
            i64::from(broadcast),
            files_json,
            now
        ],
    )?;
    if sender != COORDINATOR {
        db.execute(
            "UPDATE swarm_workers SET last_post_seq=?,updated_at=? WHERE swarm_id=? AND name=?",
            params![seq, now, swarm_id, sender],
        )?;
    } else if kind == "done"
        || (!matches!(kind, "assign" | "brief" | "spawn") && has_done_marker(text))
    {
        let next_state = run_state_from_workers(db, swarm_id);
        db.execute(
            "UPDATE swarm_runs SET state=?,updated_at=? WHERE id=?",
            params![next_state, now, swarm_id],
        )?;
    }
    db.execute(
        "UPDATE swarm_runs SET updated_at=? WHERE id=?",
        params![now, swarm_id],
    )?;
    Ok(json!({
        "seq": seq,
        "sender": sender,
        "kind": kind,
        "text": text,
        "mentions": mentions,
        "broadcast": broadcast,
        "files": files,
        "createdAt": now
    }))
}

pub(crate) fn read_events(
    db: &Connection,
    swarm_id: &str,
    since: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let rows = all(
        db,
        "SELECT seq,sender,kind,text,mentions_json,broadcast,files_json,created_at
         FROM swarm_events
         WHERE swarm_id=? AND seq>?
         ORDER BY seq ASC
         LIMIT ?",
        params![swarm_id, since, limit],
    )?;
    Ok(rows.into_iter().map(format_event).collect())
}

pub(crate) fn format_event(row: Value) -> Value {
    let mentions: Value =
        serde_json::from_str(string(&row, "mentions_json")).unwrap_or_else(|_| json!([]));
    let files: Value =
        serde_json::from_str(string(&row, "files_json")).unwrap_or_else(|_| json!([]));
    json!({
        "seq": row["seq"],
        "sender": row["sender"],
        "kind": row["kind"],
        "text": row["text"],
        "mentions": mentions,
        "broadcast": row["broadcast"] == 1,
        "files": files,
        "createdAt": row["created_at"]
    })
}

pub(crate) fn list_workers(db: &Connection, swarm_id: &str) -> Result<Vec<Value>> {
    let rows = all(
        db,
        "SELECT * FROM swarm_workers WHERE swarm_id=? ORDER BY created_at ASC, name ASC",
        [swarm_id],
    )?;
    Ok(rows.into_iter().map(format_worker).collect())
}

pub(crate) fn format_worker(row: Value) -> Value {
    let files: Value =
        serde_json::from_str(string(&row, "files_json")).unwrap_or_else(|_| json!([]));
    let spawned_by = row["spawned_by"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(COORDINATOR);
    let depth = row["depth"].as_i64().unwrap_or(1);
    let wake_count = row["wake_count"].as_i64().unwrap_or(0);
    json!({
        "name": row["name"],
        "role": row["role"],
        "brief": row["brief"],
        "providerInstance": row["provider_instance"],
        "runtime": row["runtime"],
        "model": row["model"],
        "effort": row["effort"],
        "isolation": row["isolation"],
        "branchName": row["branch_name"],
        "readOnly": row["read_only"] == 1,
        "spawnedBy": spawned_by,
        "depth": depth,
        "wakeCount": wake_count,
        "state": row["state"],
        "lastReadSeq": row["last_read_seq"],
        "lastPostSeq": row["last_post_seq"],
        "files": files,
        "error": row["error"],
        "createdAt": row["created_at"],
        "updatedAt": row["updated_at"]
    })
}

pub(crate) fn mark_read(db: &Connection, swarm_id: &str, reader: &str, max_seq: i64) -> Result<()> {
    if reader == COORDINATOR || max_seq <= 0 {
        return Ok(());
    }
    db.execute(
        "UPDATE swarm_workers SET last_read_seq=max(last_read_seq,?) WHERE swarm_id=? AND name=?",
        params![max_seq, swarm_id, reader],
    )?;
    Ok(())
}

pub(crate) fn head_seq(db: &Connection, swarm_id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(seq), 0) FROM swarm_events WHERE swarm_id=?",
        [swarm_id],
        |row| row.get(0),
    )?)
}

pub(crate) fn worker_already_posted_done(
    db: &Connection,
    swarm_id: &str,
    worker_name: &str,
) -> Result<bool> {
    let rows = all(
        db,
        "SELECT kind,text FROM swarm_events WHERE swarm_id=? AND sender=?",
        params![swarm_id, worker_name],
    )?;
    Ok(rows
        .iter()
        .any(|row| row["kind"] == "done" || has_done_marker(string(row, "text"))))
}

pub(crate) fn active_worker_count(db: &Connection, swarm_id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND state='working'",
        [swarm_id],
        |row| row.get(0),
    )?)
}

/// Counts working workers relevant to `caller` when awaiting board progress:
/// coordinator waits on all workers; a worker with spawned children waits on
/// its children; otherwise it waits on sibling/other working peers.
pub(crate) fn active_worker_count_for(
    db: &Connection,
    swarm_id: &str,
    caller: &str,
) -> Result<i64> {
    if caller == COORDINATOR {
        return active_worker_count(db, swarm_id);
    }
    let has_children = exists(
        db,
        "SELECT 1 FROM swarm_workers WHERE swarm_id=? AND spawned_by=? LIMIT 1",
        [swarm_id, caller],
    )?;
    if has_children {
        Ok(db.query_row(
            "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND spawned_by=? AND state='working'",
            [swarm_id, caller],
            |row| row.get(0),
        )?)
    } else {
        Ok(db.query_row(
            "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND name!=? AND state='working'",
            [swarm_id, caller],
            |row| row.get(0),
        )?)
    }
}

pub(crate) fn has_swarm_tables(db: &Connection) -> Result<bool> {
    Ok(table(db, "swarm_runs")? && table(db, "swarm_workers")? && table(db, "swarm_events")?)
}

pub(crate) fn find_worker_by_turn(db: &Connection, turn_id: &str) -> Result<Option<Value>> {
    if !table(db, "swarm_workers")? {
        return Ok(None);
    }
    one(
        db,
        "SELECT * FROM swarm_workers WHERE worker_turn=?",
        [turn_id],
    )
}

pub(crate) fn worker_depth(db: &Connection, turn_id: &str) -> Result<Option<i64>> {
    if !table(db, "swarm_workers")? {
        return Ok(None);
    }
    Ok(one(
        db,
        "SELECT depth FROM swarm_workers WHERE worker_turn=?",
        [turn_id],
    )?
    .map(|row| row["depth"].as_i64().unwrap_or(1)))
}

/// Returns `(depth, read_only)` if `turn_id` belongs to a swarm worker.
pub(crate) fn worker_tool_policy(db: &Connection, turn_id: &str) -> Result<Option<(i64, bool)>> {
    if !table(db, "swarm_workers")? {
        return Ok(None);
    }
    Ok(one(
        db,
        "SELECT depth,read_only FROM swarm_workers WHERE worker_turn=?",
        [turn_id],
    )?
    .map(|row| (row["depth"].as_i64().unwrap_or(1), row["read_only"] == 1)))
}

pub(crate) struct WorkerPermissionInfo {
    pub(crate) agent: String,
    pub(crate) model_options: Value,
    pub(crate) read_only: bool,
    /// The turn of the worker that started this one, for a nested worker.
    pub(crate) spawner_turn: Option<String>,
}

pub(crate) fn worker_permission_info(
    db: &Connection,
    turn_id: &str,
) -> Result<Option<WorkerPermissionInfo>> {
    if !has_swarm_tables(db)? {
        return Ok(None);
    }
    let row = match one(
        db,
        "SELECT w.model_options,w.read_only,r.agent,p.worker_turn AS spawner_turn
         FROM swarm_workers w
         JOIN swarm_runs r ON r.id=w.swarm_id
         LEFT JOIN swarm_workers p ON p.swarm_id=w.swarm_id AND p.name=w.spawned_by
         WHERE w.worker_turn=?",
        [turn_id],
    )? {
        Some(row) => Some(row),
        None if table(db, "turns")? => one(
            db,
            "SELECT w.model_options,w.read_only,r.agent,p.worker_turn AS spawner_turn
             FROM swarm_workers w
             JOIN swarm_runs r ON r.id=w.swarm_id
             JOIN turns t ON (w.worker_thread!='' AND w.worker_thread=t.thread)
             LEFT JOIN swarm_workers p ON p.swarm_id=w.swarm_id AND p.name=w.spawned_by
             WHERE t.id=? LIMIT 1",
            [turn_id],
        )?,
        None => None,
    };
    let Some(row) = row else {
        return Ok(None);
    };
    let model_options = serde_json::from_str(string(&row, "model_options"))
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Ok(Some(WorkerPermissionInfo {
        agent: string(&row, "agent").to_owned(),
        model_options,
        read_only: row["read_only"] == 1,
        spawner_turn: row["spawner_turn"]
            .as_str()
            .filter(|turn| !turn.is_empty() && *turn != turn_id)
            .map(str::to_owned),
    }))
}

pub(crate) fn is_worker_read_only(db: &Connection, turn_id: &str) -> Result<bool> {
    Ok(worker_permission_info(db, turn_id)?.is_some_and(|info| info.read_only))
}

pub(crate) fn is_worker_turn_in_db(db: &Connection, turn_id: &str) -> Result<bool> {
    if !table(db, "swarm_workers")? {
        return Ok(false);
    }
    exists(
        db,
        "SELECT 1 FROM swarm_workers WHERE worker_turn=?",
        [turn_id],
    )
}

pub(crate) fn is_blocked_report(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.contains("[blocked]") {
        return true;
    }
    lower.lines().any(|line| {
        let trimmed = line.trim_start();
        [
            "blocked:",
            "blocked —",
            "blocked -",
            "status: blocked",
            "review blocked",
            "task blocked",
            "cannot proceed:",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    })
}

pub(crate) fn aggregate_run_state(
    done: usize,
    failed: usize,
    blocked: usize,
    stopped: usize,
) -> &'static str {
    if done == 0 && failed > 0 {
        "failed"
    } else if done == 0 && blocked > 0 {
        "blocked"
    } else if failed > 0 || blocked > 0 || stopped > 0 {
        "partial"
    } else {
        "done"
    }
}

pub(crate) fn run_state_from_workers(db: &Connection, swarm_id: &str) -> &'static str {
    let count = |state: &str| -> usize {
        db.query_row(
            "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND state=?",
            params![swarm_id, state],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    };
    aggregate_run_state(
        count("done"),
        count("failed"),
        count("blocked"),
        count("stopped"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_worker_slugs_and_rejects_reserved_names() -> Result<()> {
        assert_eq!(validate_worker_name("design-tokens")?, "design-tokens");
        assert_eq!(validate_worker_name("worker_1")?, "worker_1");
        assert!(validate_worker_name("coordinator").is_err());
        assert!(validate_worker_name("coordinator-1").is_err());
        assert!(validate_worker_name("all").is_err());
        assert!(validate_worker_name("UpperCase").is_err());
        assert!(validate_worker_name("-leading-dash").is_err());
        assert!(validate_worker_name("").is_err());
        assert!(validate_worker_name("a".repeat(25).as_str()).is_err());
        Ok(())
    }

    #[test]
    fn parses_direct_mentions_and_all_broadcasts_without_matching_emails() -> Result<()> {
        let members = vec![
            "design-tokens".to_owned(),
            "interactive-js".to_owned(),
            "page-markup".to_owned(),
        ];
        let (mentions, broadcast) = parse_mentions(
            "@design-tokens and @coordinator check tokens.css (cc foo@all.com and @unknown) @all",
            &members,
        );
        assert_eq!(mentions, vec!["design-tokens", "coordinator"]);
        assert!(broadcast);

        let (m2, b2) = parse_mentions("Just a status post without mentions", &members);
        assert!(m2.is_empty());
        assert!(!b2);
        Ok(())
    }

    #[test]
    fn appends_events_and_transitions_coordinator_done() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        let run = get_or_create_run(
            &db,
            "turn-parent",
            "kira",
            Some("thread-1"),
            None,
            "Pulse Mastering",
            "Build Pulse Mastering",
            "/tmp/pulse",
            6,
            1_700_000_000_000,
        )?;
        let swarm_id = string(&run, "id");
        db.execute(
            "INSERT INTO swarm_workers(id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,isolation,state,created_at,updated_at)
             VALUES('w1',?,'design-tokens','CSS','Write tokens.css','claude','claude','haiku','medium','shared','working',1700000000000,1700000000000)",
            [swarm_id],
        )?;
        let e1 = append_event(
            &db,
            swarm_id,
            COORDINATOR,
            "assign",
            "@design-tokens Write tokens.css",
            &[],
            1_700_000_000_100,
        )?;
        assert_eq!(e1["seq"], 1);
        assert_eq!(e1["mentions"], json!(["design-tokens"]));
        assert_eq!(e1["broadcast"], false);

        let e2 = append_event(
            &db,
            swarm_id,
            "design-tokens",
            "done",
            "@coordinator [done] Wrote tokens.css",
            &["tokens.css".to_owned()],
            1_700_000_001_000,
        )?;
        assert_eq!(e2["seq"], 2);
        assert_eq!(e2["mentions"], json!(["coordinator"]));
        assert_eq!(e2["files"], json!(["tokens.css"]));

        let e3 = append_event(
            &db,
            swarm_id,
            COORDINATOR,
            "done",
            "@all [done] Verified all deliverables",
            &["tokens.css".to_owned()],
            1_700_000_002_000,
        )?;
        assert_eq!(e3["seq"], 3);
        assert_eq!(e3["broadcast"], true);

        let state: String =
            db.query_row("SELECT state FROM swarm_runs WHERE id=?", [swarm_id], |r| {
                r.get(0)
            })?;
        assert_eq!(state, "done");
        Ok(())
    }

    #[test]
    fn classifies_blocked_reports_and_aggregates_honest_run_states() {
        assert!(is_blocked_report(
            "Review blocked — outside the bound workspace. No counts produced."
        ));
        assert!(is_blocked_report(
            "@coordinator [blocked] Missing DB migration"
        ));
        assert!(!is_blocked_report(
            "Fixed the blocked popup button cleanly."
        ));
        assert!(!is_blocked_report("All 4 checks passed."));

        assert_eq!(aggregate_run_state(4, 0, 0, 0), "done");
        assert_eq!(aggregate_run_state(0, 4, 0, 0), "failed");
        assert_eq!(aggregate_run_state(0, 0, 4, 0), "blocked");
        assert_eq!(aggregate_run_state(2, 1, 0, 0), "partial");
        assert_eq!(aggregate_run_state(3, 0, 1, 0), "partial");
        assert_eq!(aggregate_run_state(2, 0, 0, 1), "partial");
    }
}
