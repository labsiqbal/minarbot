//! Agent-internal parallel subagent swarm engine.

pub(crate) mod api;
pub(crate) mod peer;
pub(crate) mod report;
pub(crate) mod runner;
pub(crate) mod store;
pub(crate) mod tools;
pub(crate) mod worktree;

use crate::config::WorkspaceConfig;
use crate::data::{agents, one, string, table};
use crate::sync::Mutex;
use crate::web::Failure;
use crate::AppState;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{broadcast, watch, Semaphore};

type Result<T> = std::result::Result<T, Failure>;
type SemaphoreMap = HashMap<(String, i64), Arc<Semaphore>>;

/// In-memory coordination handles for active swarm runs (semaphores,
/// worker cancellation channels, and board event notifications).
#[derive(Clone)]
pub struct Runtime {
    semaphores: Arc<Mutex<SemaphoreMap>>,
    workers: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    notify: broadcast::Sender<String>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Self {
        let (notify, _) = broadcast::channel(256);
        Self {
            semaphores: Default::default(),
            workers: Default::default(),
            notify,
        }
    }

    pub(crate) fn semaphore(
        &self,
        swarm_id: &str,
        depth: i64,
        max_parallel: usize,
    ) -> Arc<Semaphore> {
        let permits = max_parallel.clamp(1, store::MAX_WORKERS_PER_SWARM);
        let key = (swarm_id.to_owned(), depth.max(1));
        self.semaphores
            .lock()
            .entry(key)
            .or_insert_with(|| Arc::new(Semaphore::new(permits)))
            .clone()
    }

    pub(crate) fn remove_semaphore(&self, swarm_id: &str) {
        {
            let mut map = self.semaphores.lock();
            map.retain(|(sid, _), _| sid != swarm_id);
        }
    }

    pub(crate) fn register_worker(&self, worker_turn: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        {
            let mut map = self.workers.lock();
            map.insert(worker_turn.to_owned(), tx);
        }
        rx
    }

    pub(crate) fn unregister_worker(&self, worker_turn: &str) {
        {
            let mut map = self.workers.lock();
            map.remove(worker_turn);
        }
    }

    pub(crate) fn cancel_worker(&self, worker_turn: &str) {
        {
            let map = self.workers.lock();
            if let Some(tx) = map.get(worker_turn) {
                tx.send_replace(true);
            }
        }
    }

    pub(crate) fn stop_all(&self) {
        {
            let map = self.workers.lock();
            for tx in map.values() {
                tx.send_replace(true);
            }
        }
    }

    pub(crate) fn notify(&self, swarm_id: &str) {
        let _ = self.notify.send(swarm_id.to_owned());
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<String> {
        self.notify.subscribe()
    }
}

/// Harness provider, model, and model-options overrides for a swarm subagent turn.
#[derive(Debug, Clone)]
pub(crate) struct WorkerHarnessOverride {
    pub(crate) provider_instance: String,
    pub(crate) model: String,
    pub(crate) model_options: Value,
}

/// Initializes the swarm tables and marks any leftover in-flight workers/runs
/// from a prior server process as stopped.
pub fn initialize(db: &Connection) -> crate::db::Result<()> {
    store::ensure_schema(db)?;
    let has_turns: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='turns')",
        [],
        |row| row.get(0),
    )?;
    if has_turns {
        // A subagent still waiting for its place never ran; it ends with the
        // server like the running ones, so its conversation can be deleted.
        db.execute(
            "UPDATE turns SET status='interrupted',error=? WHERE status='queued'
             AND id IN(SELECT worker_turn FROM swarm_workers WHERE state='working')",
            [store::SERVER_STOPPED],
        )?;
    }
    db.execute(
        "UPDATE swarm_workers SET state='stopped',error=CASE WHEN error='' THEN ? ELSE error END WHERE state='working'",
        [store::SERVER_STOPPED],
    )?;
    db.execute(
        "UPDATE swarm_runs SET state='stopped' WHERE state='running'",
        [],
    )?;
    Ok(())
}

pub fn routes() -> axum::Router<AppState> {
    api::routes()
}

pub fn handles(path: &str) -> bool {
    api::handles(path)
}

pub async fn local(
    state: &AppState,
    request: axum::extract::Request,
) -> Result<axum::response::Response> {
    api::local(state, request).await
}

pub(crate) use store::WorkerPermissionInfo;

pub(crate) fn is_worker_turn(db: &Connection, turn_id: &str) -> Result<bool> {
    store::is_worker_turn_in_db(db, turn_id)
}

pub(crate) fn worker_permission_info(
    db: &Connection,
    turn_id: &str,
) -> Result<Option<WorkerPermissionInfo>> {
    store::worker_permission_info(db, turn_id)
}

pub(crate) fn is_worker_read_only(db: &Connection, turn_id: &str) -> Result<bool> {
    store::is_worker_read_only(db, turn_id)
}

pub(crate) fn worker_tool_policy(db: &Connection, turn_id: &str) -> Result<Option<(i64, bool)>> {
    store::worker_tool_policy(db, turn_id)
}

pub(crate) fn is_worker_thread(db: &Connection, thread_id: &str) -> Result<bool> {
    if !table(db, "swarm_workers")? || !table(db, "turns")? {
        return Ok(false);
    }
    crate::data::exists(
        db,
        "SELECT 1 FROM swarm_workers sw LEFT JOIN turns wt ON wt.id=sw.worker_turn
         WHERE (sw.worker_thread!='' AND sw.worker_thread=?) OR wt.thread=? LIMIT 1",
        [thread_id, thread_id],
    )
}

/// Returns the enforced workspace binding (with parent permission ceiling applied)
/// if `turn` is a swarm subagent worker.
pub(crate) fn worker_workspace(db: &Connection, turn: &Value) -> Result<Option<WorkspaceConfig>> {
    if !store::has_swarm_tables(db)? {
        return Ok(None);
    }
    let turn_id = string(turn, "id");
    let Some(row) = one(
        db,
        "SELECT w.worktree_path,w.read_only,r.workspace_root
         FROM swarm_workers w
         JOIN swarm_runs r ON r.id=w.swarm_id
         WHERE w.worker_turn=?",
        [turn_id],
    )?
    else {
        return Ok(None);
    };
    let dir = string(&row, "worktree_path");
    let dir = if !dir.is_empty() && PathBuf::from(dir).is_dir() {
        dir
    } else {
        string(&row, "workspace_root")
    };
    if dir.is_empty() {
        return Ok(None);
    }
    Ok(Some(WorkspaceConfig {
        agent: string(turn, "agent").to_owned(),
        directory: PathBuf::from(dir),
        write: row["read_only"] != 1,
        managed: false,
    }))
}

/// Returns provider instance, model, and model options override if `turn_id`
/// belongs to a swarm subagent worker.
pub(crate) fn worker_harness_override(
    db: &Connection,
    turn_id: &str,
) -> Result<Option<WorkerHarnessOverride>> {
    if !store::has_swarm_tables(db)? {
        return Ok(None);
    }
    let Some(row) = one(
        db,
        "SELECT w.provider_instance,w.model,w.model_options,r.agent
         FROM swarm_workers w
         JOIN swarm_runs r ON r.id=w.swarm_id
         WHERE w.worker_turn=?",
        [turn_id],
    )?
    else {
        return Ok(None);
    };
    let agent = string(&row, "agent");
    let resolved = agents::swarm::resolve_effective(db, agent).ok();
    let mut model_options = resolved
        .map(|r| r.model_options)
        .unwrap_or_else(|| json!({}));
    if !model_options.is_object() {
        model_options = json!({});
    }
    let worker_opts: Value =
        serde_json::from_str(string(&row, "model_options")).unwrap_or_else(|_| json!({}));
    if let (Some(dst), Some(pm)) = (
        model_options.as_object_mut(),
        worker_opts
            .get("permissionMode")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != "inherit"),
    ) {
        dst.insert("permissionMode".to_owned(), json!(pm));
    }
    Ok(Some(WorkerHarnessOverride {
        provider_instance: string(&row, "provider_instance").to_owned(),
        model: string(&row, "model").to_owned(),
        model_options,
    }))
}

/// Builds concise swarm instructions for either a swarm subagent worker
/// or a coordinator turn where `swarmEnabled` is true (or `/swarm` was used).
pub(crate) fn turn_instructions(db: &Connection, turn: &Value) -> Result<Option<String>> {
    let turn_id = string(turn, "id");
    if store::has_swarm_tables(db)? {
        if let Some(worker) = one(
            db,
            "SELECT w.name,w.role,w.read_only,w.spawned_by,w.depth,r.title,r.goal
             FROM swarm_workers w
             JOIN swarm_runs r ON r.id=w.swarm_id
             WHERE w.worker_turn=?",
            [turn_id],
        )? {
            let name = string(&worker, "name");
            let role = string(&worker, "role");
            let spawned_by = worker["spawned_by"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(store::COORDINATOR);
            let depth = worker["depth"].as_i64().unwrap_or(1);
            let ro_note = if worker["read_only"] == 1 {
                " You are strictly read-only: do not modify workspace files or run shell commands; use built-in Read, Glob, Grep, or read_workspace_file / inspect_workspace_file / list_workspace instead."
            } else {
                ""
            };
            let role_part = if role.is_empty() {
                String::new()
            } else {
                format!(" ({role})")
            };
            let title = string(&worker, "title");
            if depth < store::MAX_SWARM_DEPTH {
                return Ok(Some(format!(
                    "Swarm subagent instructions:\n\
                     You are swarm agent `@{name}`{role_part} (spawned by `@{spawned_by}`) working on swarm \"{title}\".{ro_note}\n\
                     1. Focus on your assigned brief and owned files. Never message or delegate outside this swarm.\n\
                     2. Use `swarm_read` to see teammates and updates on the shared board, and `swarm_post` (`@peer-name ...`) to message peers directly (mentioning an idle peer wakes them up).\n\
                     3. If your slice benefits from parallel helpers, you may call `swarm_spawn` (subject to the 20-worker swarm cap) and `swarm_wait` for your helpers to finish.\n\
                     4. Before finishing, verify your whole scope and call `swarm_post` with `@{spawned_by} [done] <concise summary of changes and workspace-relative file paths>`."
                )));
            }
            return Ok(Some(format!(
                "Swarm subagent instructions:\n\
                 You are swarm agent `@{name}`{role_part} (spawned by `@{spawned_by}`) working on swarm \"{title}\".{ro_note}\n\
                 1. Focus only on your assigned brief and owned files. You are a depth-2 helper and cannot spawn further subagents or message outside this swarm.\n\
                 2. Use `swarm_read` if you need updates from teammates on the shared board, and `swarm_post` (`@peer-name ...`) to coordinate.\n\
                 3. Before finishing, verify your deliverables and call `swarm_post` with `@{spawned_by} [done] <concise summary of changes and workspace-relative file paths>`."
            )));
        }
    }
    let agent = string(turn, "agent");
    if turn["profile_setup"] == 1 {
        return Ok(None);
    }
    let enabled = agents::swarm::is_enabled(db, agent)?;
    if !enabled {
        return Ok(None);
    }
    let resolved = agents::swarm::resolve_effective(db, agent)?;
    Ok(Some(format!(
        "Subagent swarm capability:\n\
         You can divide complex multi-file tasks across up to {max_p} parallel ephemeral subagent coding sessions using `swarm_spawn`.\n\
         1. Default to `swarm_spawn` (your own internal subagent workers) rather than `delegate_task` (other named teammate agents) when running a swarm, unless the user or your custom instructions explicitly call for named teammates.\n\
         2. Give each `swarm_spawn` worker clear, non-overlapping file ownership and a concise brief (lowercase slug names like `design-tokens`, `interactive-js`, `page-markup`), then either end your turn (subagents keep working, and a new turn brings you their outcomes once the last one finishes) or wait in place with `swarm_wait`.\n\
         3. Once all subagents finish, inspect and verify that their outputs integrate cleanly, post a final `[done]` summary on the swarm board via `swarm_post`, and return your verified final reply referencing clean workspace-relative paths.",
        max_p = resolved.max_parallel,
    )))
}

pub(crate) fn slash_directive(db: &Connection, turn: &Value) -> Result<Option<String>> {
    if turn["profile_setup"] == 1 {
        return Ok(None);
    }
    let turn_id = string(turn, "id");
    if store::has_swarm_tables(db)? && store::worker_depth(db, turn_id)?.is_some() {
        return Ok(None);
    }
    let subagent_swarm_enabled = agents::swarm::is_enabled(db, string(turn, "agent"))?;
    Ok(format_slash_directive(
        string(turn, "text"),
        subagent_swarm_enabled,
    ))
}

fn format_slash_directive(raw: &str, subagent_swarm_enabled: bool) -> Option<String> {
    let trimmed = raw.trim_start();
    let rest = trimmed.strip_prefix("/swarm")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let goal = rest.trim();
    let goal_line = if goal.is_empty() {
        "Act as the Swarm Coordinator for the user's request.".to_owned()
    } else {
        format!("Act as the Swarm Coordinator for this goal: {goal}")
    };
    if subagent_swarm_enabled {
        Some(format!(
            "\n\nSwarm Coordinator instructions from Minarbot:\n\
             {goal_line}\n\
             1. Your Subagent swarm toggle is enabled: fan out parallel subtasks across your own ephemeral subagent workers via `swarm_spawn` with clear briefs and non-overlapping file ownership, then coordinate via `swarm_wait`, `swarm_read`, and `swarm_post`.\n\
             2. Follow your agent custom instructions and the user's request when deciding whether to also involve named teammate agents via `delegate_task` (such as specialist handoffs or peer review); otherwise keep swarm subtasks inside `swarm_spawn`.\n\
             3. Verify integrated outputs, post a final `[done]` summary on the swarm board, and report clean workspace-relative file paths."
        ))
    } else {
        Some(format!(
            "\n\nSwarm Coordinator instructions from Minarbot:\n\
             {goal_line}\n\
             1. Your Subagent swarm toggle is disabled (`swarm_spawn` is off for this agent): fan out parallel bounded subtasks across specialist teammate agents in this workspace or room using `delegate_task(..., wait: false)` with clear non-overlapping deliverables, then synchronize with `wait_task`.\n\
             2. Follow your agent custom instructions and the user's request when choosing which teammate agents to delegate to, and execute direct slices yourself when no suitable teammate exists.\n\
             3. Verify integrated outputs before reporting completion with clean workspace-relative file paths."
        ))
    }
}

pub(crate) fn cleanup_parent_turn(state: &AppState, parent_turn: &str) {
    runner::cleanup_parent_turn(state, parent_turn);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_swarm_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,kind TEXT NOT NULL,display_name TEXT NOT NULL DEFAULT '',enabled INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL,role TEXT NOT NULL DEFAULT '',model TEXT NOT NULL,instructions TEXT NOT NULL,thread_limit INTEGER NOT NULL DEFAULT 2,tool_budget INTEGER NOT NULL DEFAULT 90,provider_instance TEXT NOT NULL DEFAULT '',model_options TEXT NOT NULL DEFAULT '{}',revision INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT NOT NULL,name TEXT NOT NULL,archived INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,agent TEXT NOT NULL,thread TEXT,channel TEXT,parent TEXT,text TEXT NOT NULL DEFAULT '',reply TEXT,status TEXT NOT NULL DEFAULT 'queued',error TEXT,created TEXT NOT NULL DEFAULT '',started_at TEXT,stopped_at TEXT);
             CREATE TABLE agent_requests(id TEXT PRIMARY KEY,turn TEXT NOT NULL,call_id TEXT NOT NULL,expects_reply INTEGER NOT NULL,settled INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE agent_deliveries(request TEXT NOT NULL,turn TEXT PRIMARY KEY);
             CREATE TABLE delegation_tasks(id TEXT PRIMARY KEY,creator_turn TEXT NOT NULL,parent_task TEXT,request TEXT NOT NULL,delivery TEXT NOT NULL,wait INTEGER NOT NULL DEFAULT 0,wake_delivered INTEGER NOT NULL DEFAULT 0,created INTEGER NOT NULL);
             INSERT INTO provider_instances VALUES('claude','claude','Claude Code',1);
             INSERT INTO agents(id,name,role,model,instructions,provider_instance,model_options) VALUES
                ('nadia','Nadia','Project Lead','claude-sonnet-4-6','Lead','claude','{\"effort\":\"high\"}'),
                ('kira','Kira','Frontend Builder','claude-sonnet-4-6','Build UI','claude','{\"effort\":\"medium\"}');",
        )?;
        agents::swarm::initialize(&db).map_err(|_| Failure::storage())?;
        initialize(&db).map_err(|_| Failure::storage())?;
        Ok(db)
    }

    #[test]
    fn depth_rules_offer_spawn_to_tier_one_and_forbid_at_depth_two() -> Result<()> {
        let db = setup_swarm_db()?;
        let upd = agents::swarm::parse_update(&db, &json!({"swarmEnabled": true}))?;
        agents::swarm::save_update(&db, "kira", &upd)?;
        let run = store::get_or_create_run(
            &db,
            "parent-turn-1",
            "kira",
            None,
            None,
            "Pulse",
            "Build Pulse",
            "/tmp/pulse",
            6,
            1_700_000_000_000,
        )?;
        let swarm_id = string(&run, "id");
        db.execute(
            "INSERT INTO swarm_workers(id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,isolation,read_only,spawned_by,depth,worker_thread,wake_count,state,worker_turn,created_at,updated_at)
             VALUES
             ('w1',?,'ui-lead','UI Lead','Coordinate UI','claude','claude','haiku','medium','shared',1,'coordinator',1,'thr-1',0,'working','worker-turn-1',1700000000000,1700000000000),
             ('w2',?,'design-tokens','CSS','Write tokens.css','claude','claude','haiku','medium','shared',1,'ui-lead',2,'thr-2',0,'working','worker-turn-2',1700000000100,1700000000100)",
            [swarm_id, swarm_id],
        )?;

        let mut parent_specs = vec![
            json!({"function": {"name": "delegate_task"}}),
            json!({"function": {"name": "send_message"}}),
            json!({"function": {"name": "read_workspace_file"}}),
        ];
        tools::adjust_offered_specs(
            &db,
            &json!({"id": "parent-turn-1", "agent": "kira", "text": "Build UI", "profile_setup": 0}),
            &mut parent_specs,
        )?;
        let parent_names: Vec<&str> = parent_specs
            .iter()
            .map(|s| string(&s["function"], "name"))
            .collect();
        assert!(parent_names.contains(&"swarm_spawn"));
        assert!(parent_names.contains(&"swarm_wait"));
        assert!(parent_names.contains(&"swarm_stop"));
        assert!(parent_names.contains(&"swarm_post"));
        assert!(parent_names.contains(&"swarm_read"));

        // Depth-1 worker receives swarm_spawn, swarm_wait, swarm_post, swarm_read
        // and still loses swarm_stop and out-of-swarm delegation tools.
        let mut depth1_specs = vec![
            json!({"function": {"name": "delegate_task"}}),
            json!({"function": {"name": "send_message"}}),
            json!({"function": {"name": "ask_user"}}),
            json!({"function": {"name": "read_workspace_file"}}),
        ];
        tools::adjust_offered_specs(
            &db,
            &json!({"id": "worker-turn-1", "agent": "kira", "text": "Subagent brief", "profile_setup": 0}),
            &mut depth1_specs,
        )?;
        let depth1_names: Vec<&str> = depth1_specs
            .iter()
            .map(|s| string(&s["function"], "name"))
            .collect();
        assert!(depth1_names.contains(&"swarm_spawn"));
        assert!(depth1_names.contains(&"swarm_wait"));
        assert!(depth1_names.contains(&"swarm_post"));
        assert!(depth1_names.contains(&"swarm_read"));
        assert!(depth1_names.contains(&"read_workspace_file"));
        assert!(!depth1_names.contains(&"swarm_stop"));
        assert!(!depth1_names.contains(&"delegate_task"));
        assert!(!depth1_names.contains(&"send_message"));
        assert!(!depth1_names.contains(&"ask_user"));
        tools::check_tool_permission(&db, "worker-turn-1", "swarm_spawn")?;
        tools::check_tool_permission(&db, "worker-turn-1", "swarm_wait")?;
        let stop_err = tools::check_tool_permission(&db, "worker-turn-1", "swarm_stop")
            .err()
            .ok_or_else(Failure::storage)?;
        assert_eq!(stop_err.status, 403);

        // Depth-2 worker receives ONLY swarm_post and swarm_read; swarm_spawn returns 403.
        let mut depth2_specs = vec![
            json!({"function": {"name": "delegate_task"}}),
            json!({"function": {"name": "send_message"}}),
            json!({"function": {"name": "swarm_spawn"}}),
            json!({"function": {"name": "swarm_wait"}}),
            json!({"function": {"name": "read_workspace_file"}}),
        ];
        tools::adjust_offered_specs(
            &db,
            &json!({"id": "worker-turn-2", "agent": "kira", "text": "Depth 2 brief", "profile_setup": 0}),
            &mut depth2_specs,
        )?;
        let depth2_names: Vec<&str> = depth2_specs
            .iter()
            .map(|s| string(&s["function"], "name"))
            .collect();
        assert!(depth2_names.contains(&"swarm_post"));
        assert!(depth2_names.contains(&"swarm_read"));
        assert!(depth2_names.contains(&"read_workspace_file"));
        assert!(!depth2_names.contains(&"swarm_spawn"));
        assert!(!depth2_names.contains(&"swarm_wait"));
        assert!(!depth2_names.contains(&"swarm_stop"));
        assert!(!depth2_names.contains(&"delegate_task"));
        assert!(!depth2_names.contains(&"send_message"));
        let spawn_err = tools::check_tool_permission(&db, "worker-turn-2", "swarm_spawn")
            .err()
            .ok_or_else(Failure::storage)?;
        assert_eq!(spawn_err.status, 403);
        let wait_err = tools::check_tool_permission(&db, "worker-turn-2", "swarm_wait")
            .err()
            .ok_or_else(Failure::storage)?;
        assert_eq!(wait_err.status, 403);

        // Verify turn instructions reflect depth and spawned_by.
        let d1_inst = turn_instructions(&db, &json!({"id": "worker-turn-1", "agent": "kira"}))?
            .ok_or_else(Failure::storage)?;
        assert!(d1_inst.contains("@ui-lead"));
        assert!(d1_inst.contains("swarm_spawn"));
        let d2_inst = turn_instructions(&db, &json!({"id": "worker-turn-2", "agent": "kira"}))?
            .ok_or_else(Failure::storage)?;
        assert!(d2_inst.contains("@design-tokens"));
        assert!(d2_inst.contains("@ui-lead"));
        assert!(d2_inst.contains("depth-2 helper"));

        // Verify scope ceiling: read_only worker gets write = false workspace binding.
        let ws = worker_workspace(&db, &json!({"id": "worker-turn-1", "agent": "kira"}))?
            .ok_or_else(Failure::storage)?;
        assert_eq!(ws.directory, PathBuf::from("/tmp/pulse"));
        assert!(!ws.write);
        Ok(())
    }

    #[test]
    fn idempotent_migration_upgrades_legacy_swarm_workers_schema() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL,role TEXT NOT NULL DEFAULT '',model TEXT NOT NULL,instructions TEXT NOT NULL);
             CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,agent TEXT NOT NULL,thread TEXT,channel TEXT,parent TEXT,text TEXT NOT NULL DEFAULT '',reply TEXT,status TEXT NOT NULL DEFAULT 'done',error TEXT,created TEXT NOT NULL DEFAULT '',started_at TEXT,stopped_at TEXT);
             CREATE TABLE swarm_runs(
                id TEXT PRIMARY KEY,parent_turn TEXT NOT NULL,agent TEXT NOT NULL,thread TEXT,channel TEXT,
                title TEXT NOT NULL,goal TEXT NOT NULL,workspace_root TEXT NOT NULL DEFAULT '',
                max_parallel INTEGER NOT NULL DEFAULT 6,state TEXT NOT NULL DEFAULT 'done',
                created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL
             ) STRICT;
             CREATE TABLE swarm_workers(
                id TEXT PRIMARY KEY,swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
                name TEXT NOT NULL,role TEXT NOT NULL DEFAULT '',brief TEXT NOT NULL,
                provider_instance TEXT NOT NULL,runtime TEXT NOT NULL DEFAULT '',model TEXT NOT NULL,
                effort TEXT NOT NULL DEFAULT '',isolation TEXT NOT NULL DEFAULT 'shared',
                worktree_path TEXT NOT NULL DEFAULT '',branch_name TEXT NOT NULL DEFAULT '',
                read_only INTEGER NOT NULL DEFAULT 0,state TEXT NOT NULL DEFAULT 'done',worker_turn TEXT,
                last_read_seq INTEGER NOT NULL DEFAULT 0,last_post_seq INTEGER NOT NULL DEFAULT 0,
                files_json TEXT NOT NULL DEFAULT '[]',error TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,UNIQUE(swarm_id,name)
             ) STRICT;
             CREATE TABLE swarm_events(
                swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,seq INTEGER NOT NULL,
                sender TEXT NOT NULL,kind TEXT NOT NULL DEFAULT 'post',text TEXT NOT NULL,
                mentions_json TEXT NOT NULL DEFAULT '[]',broadcast INTEGER NOT NULL DEFAULT 0,
                files_json TEXT NOT NULL DEFAULT '[]',created_at INTEGER NOT NULL,PRIMARY KEY(swarm_id,seq)
             ) STRICT;
             INSERT INTO agents VALUES('kira','Kira','Frontend','claude-sonnet-4-6','Build UI');
             INSERT INTO turns(id,agent,thread,text,status) VALUES('wt-legacy','kira','legacy-thread-1','Build tokens','done');
             INSERT INTO swarm_runs VALUES('pulse-1','pt-1','kira',NULL,NULL,'Pulse Mastering Swarm','Build Pulse','/tmp/pulse',6,'done',1700000000000,1700000005000);
             INSERT INTO swarm_workers VALUES('w-legacy','pulse-1','design-tokens','CSS','Write tokens','claude','claude','haiku','medium','shared','','',0,'done','wt-legacy',0,0,'[\"tokens.css\"]','',1700000000000,1700000005000);",
        )?;

        // Run initialize twice to verify idempotency on an already-populated DB.
        initialize(&db).map_err(|_| Failure::storage())?;
        initialize(&db).map_err(|_| Failure::storage())?;

        let detail = api::read_swarm_detail(&db, "pulse-1")?;
        assert_eq!(detail["workers"][0]["name"], "design-tokens");
        assert_eq!(detail["workers"][0]["spawnedBy"], "coordinator");
        assert_eq!(detail["workers"][0]["depth"], 1);
        assert_eq!(detail["workers"][0]["wakeCount"], 0);
        let thread: String = db.query_row(
            "SELECT worker_thread FROM swarm_workers WHERE id='w-legacy'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(thread, "legacy-thread-1");
        Ok(())
    }

    #[test]
    fn scope_listing_discovers_delegated_child_swarm_and_serializes_detail() -> Result<()> {
        let db = setup_swarm_db()?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES
             ('nadia-turn','nadia','Delegate Pulse to Kira','running','2026-12-09T10:00:00Z'),
             ('kira-turn','kira','Build Pulse with subagents','running','2026-12-09T10:00:02Z')",
            [],
        )?;
        db.execute(
            "INSERT INTO agent_requests VALUES('req-1','nadia-turn','c1',1,0)",
            [],
        )?;
        db.execute(
            "INSERT INTO agent_deliveries VALUES('req-1','kira-turn')",
            [],
        )?;
        db.execute(
            "INSERT INTO delegation_tasks VALUES('dt-1','nadia-turn',NULL,'req-1','kira-turn',0,0,1700000000000)",
            [],
        )?;
        let run = store::get_or_create_run(
            &db,
            "kira-turn",
            "kira",
            None,
            None,
            "Pulse Mastering Swarm",
            "Build tokens.css and app.js",
            "/tmp/pulse",
            20,
            1_700_000_000_000,
        )?;
        let swarm_id = string(&run, "id").to_owned();
        db.execute(
            "INSERT INTO swarm_workers(id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,isolation,read_only,state,worker_turn,files_json,created_at,updated_at)
             VALUES('w1',?,'design-tokens','Tokens','Write tokens.css','claude','claude','claude-haiku-4-5','medium','shared',0,'done','wt-1','[\"tokens.css\"]',1700000000000,1700000005000)",
            [swarm_id.as_str()],
        )?;
        store::append_event(
            &db,
            &swarm_id,
            store::COORDINATOR,
            "assign",
            "@design-tokens Write tokens.css",
            &[],
            1_700_000_000_100,
        )?;
        store::append_event(
            &db,
            &swarm_id,
            "design-tokens",
            "done",
            "@coordinator [done] Created tokens.css",
            &["tokens.css".to_owned()],
            1_700_000_005_000,
        )?;

        let listed = api::list_for_scope(&db, "agents", "nadia")?;
        let swarms = listed["swarms"].as_array().ok_or_else(Failure::storage)?;
        assert!(swarms.iter().any(|s| s["id"] == swarm_id));
        assert!(swarms.iter().any(|s| s["id"] == "delegation-nadia-turn"));

        let detail = api::read_swarm_detail(&db, &swarm_id)?;
        assert_eq!(detail["swarm"]["agentName"], "Kira");
        assert_eq!(detail["swarm"]["maxParallel"], 20);
        assert_eq!(detail["workers"].as_array().map(Vec::len), Some(1));
        assert_eq!(detail["workers"][0]["name"], "design-tokens");
        assert_eq!(detail["workers"][0]["files"], json!(["tokens.css"]));
        assert_eq!(detail["events"].as_array().map(Vec::len), Some(2));
        assert_eq!(detail["events"][1]["mentions"], json!(["coordinator"]));

        // Also check virtual delegation detail serialization.
        let vdetail = api::read_swarm_detail(&db, "delegation-nadia-turn")?;
        assert_eq!(vdetail["swarm"]["agentName"], "Nadia");
        assert_eq!(vdetail["workers"].as_array().map(Vec::len), Some(1));
        assert_eq!(vdetail["workers"][0]["name"], "kira");
        Ok(())
    }

    #[test]
    fn slash_directive_and_tools_branch_on_agent_subagent_swarm_toggle() -> Result<()> {
        let db = setup_swarm_db()?;
        // Nadia has Subagent swarm toggle OFF (`swarmEnabled = false` by default).
        let nadia_turn = json!({
            "id": "turn-nadia-off",
            "agent": "nadia",
            "text": "/swarm Build the launch landing page",
            "profile_setup": 0
        });
        let mut nadia_specs = vec![json!({"function": {"name": "delegate_task"}})];
        tools::adjust_offered_specs(&db, &nadia_turn, &mut nadia_specs)?;
        assert!(
            !nadia_specs
                .iter()
                .any(|s| s["function"]["name"] == "swarm_spawn"),
            "swarm_spawn must stay disabled when Subagent swarm toggle is OFF"
        );
        assert!(turn_instructions(&db, &nadia_turn)?.is_none());
        let off_dir = slash_directive(&db, &nadia_turn)?.ok_or_else(Failure::storage)?;
        assert!(off_dir.contains("Build the launch landing page"));
        assert!(off_dir.contains("delegate_task(..., wait: false)"));
        assert!(off_dir.contains("wait_task"));
        assert!(off_dir.contains("custom instructions"));

        // Enable Subagent swarm toggle ON for Kira (`swarmEnabled = true`).
        let upd = agents::swarm::parse_update(&db, &json!({"swarmEnabled": true}))?;
        agents::swarm::save_update(&db, "kira", &upd)?;
        let kira_turn = json!({
            "id": "turn-kira-on",
            "agent": "kira",
            "text": "/swarm Build the launch landing page",
            "profile_setup": 0
        });
        let mut kira_specs = vec![json!({"function": {"name": "delegate_task"}})];
        tools::adjust_offered_specs(&db, &kira_turn, &mut kira_specs)?;
        assert!(kira_specs
            .iter()
            .any(|s| s["function"]["name"] == "swarm_spawn"));
        assert!(turn_instructions(&db, &kira_turn)?.is_some());
        let on_dir = slash_directive(&db, &kira_turn)?.ok_or_else(Failure::storage)?;
        assert!(on_dir.contains("Subagent swarm toggle is enabled"));
        assert!(on_dir.contains("swarm_spawn"));
        assert!(on_dir.contains("custom instructions"));

        // Non-/swarm prompts do not match slash_directive.
        assert!(format_slash_directive("  /swarm  ", true).is_some());
        assert!(format_slash_directive("/swarm-ui", true).is_none());
        assert!(format_slash_directive("Regular prompt about /swarm", false).is_none());
        Ok(())
    }
}
