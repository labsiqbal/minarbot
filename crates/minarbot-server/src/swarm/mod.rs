//! Agent-internal parallel subagent swarm engine.

pub(crate) mod api;
pub(crate) mod runner;
pub(crate) mod store;
pub(crate) mod tools;
pub(crate) mod worktree;

use crate::config::WorkspaceConfig;
use crate::data::{agents, one, string, table};
use crate::web::Failure;
use crate::AppState;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, watch, Semaphore};

type Result<T> = std::result::Result<T, Failure>;

/// In-memory coordination handles for active swarm runs (semaphores,
/// worker cancellation channels, and board event notifications).
#[derive(Clone)]
pub struct Runtime {
    semaphores: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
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

    pub(crate) fn semaphore(&self, swarm_id: &str, max_parallel: usize) -> Arc<Semaphore> {
        let permits = max_parallel.clamp(1, store::MAX_WORKERS_PER_SWARM);
        if let Ok(mut map) = self.semaphores.lock() {
            map.entry(swarm_id.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(permits)))
                .clone()
        } else {
            Arc::new(Semaphore::new(permits))
        }
    }

    pub(crate) fn remove_semaphore(&self, swarm_id: &str) {
        if let Ok(mut map) = self.semaphores.lock() {
            map.remove(swarm_id);
        }
    }

    pub(crate) fn register_worker(&self, worker_turn: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        if let Ok(mut map) = self.workers.lock() {
            map.insert(worker_turn.to_owned(), tx);
        }
        rx
    }

    pub(crate) fn unregister_worker(&self, worker_turn: &str) {
        if let Ok(mut map) = self.workers.lock() {
            map.remove(worker_turn);
        }
    }

    pub(crate) fn cancel_worker(&self, worker_turn: &str) {
        if let Ok(map) = self.workers.lock() {
            if let Some(tx) = map.get(worker_turn) {
                tx.send_replace(true);
            }
        }
    }

    pub(crate) fn stop_all(&self) {
        if let Ok(map) = self.workers.lock() {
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
    db.execute_batch(include_str!("schema.sql"))?;
    db.execute(
        "UPDATE swarm_workers SET state='stopped',error=CASE WHEN error='' THEN 'Server stopped while subagent was running.' ELSE error END WHERE state='working'",
        [],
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

pub(crate) fn is_worker_turn(db: &Connection, turn_id: &str) -> Result<bool> {
    store::is_worker_turn_in_db(db, turn_id)
}

pub(crate) fn is_worker_thread(db: &Connection, thread_id: &str) -> Result<bool> {
    if !table(db, "swarm_workers")? || !table(db, "turns")? {
        return Ok(false);
    }
    crate::data::exists(
        db,
        "SELECT 1 FROM swarm_workers sw JOIN turns wt ON wt.id=sw.worker_turn WHERE wt.thread=? LIMIT 1",
        [thread_id],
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
    let dir = if !dir.is_empty() {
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
        "SELECT w.provider_instance,w.model,r.agent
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
    let model_options = resolved
        .map(|r| r.model_options)
        .unwrap_or_else(|| json!({}));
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
            "SELECT w.name,w.role,w.read_only,r.title,r.goal
             FROM swarm_workers w
             JOIN swarm_runs r ON r.id=w.swarm_id
             WHERE w.worker_turn=?",
            [turn_id],
        )? {
            let name = string(&worker, "name");
            let role = string(&worker, "role");
            let ro_note = if worker["read_only"] == 1 {
                " You are strictly read-only and must not modify workspace files."
            } else {
                ""
            };
            return Ok(Some(format!(
                "Swarm subagent instructions:\n\
                 You are ephemeral subagent `@{name}`{role_part} working on swarm \"{title}\".{ro_note}\n\
                 1. Focus only on your assigned brief and owned files. Never attempt to spawn subagents or message outside this swarm.\n\
                 2. Use `swarm_read` if you need updates from teammates on the shared board, and `swarm_post` to coordinate.\n\
                 3. Before finishing, verify your deliverables and call `swarm_post` with `@coordinator [done] <concise summary of changes and workspace-relative file paths>`.",
                role_part = if role.is_empty() {
                    String::new()
                } else {
                    format!(" ({role})")
                },
                title = string(&worker, "title"),
            )));
        }
    }
    let agent = string(turn, "agent");
    if turn["profile_setup"] == 1 || agent == crate::mcp::guide::ID {
        return Ok(None);
    }
    let enabled =
        agents::swarm::is_enabled(db, agent)? || tools::is_swarm_prompt(string(turn, "text"));
    if !enabled {
        return Ok(None);
    }
    let resolved = agents::swarm::resolve_effective(db, agent)?;
    Ok(Some(format!(
        "Subagent swarm capability:\n\
         You can divide complex multi-file tasks across up to {max_p} parallel ephemeral subagent coding sessions using `swarm_spawn`.\n\
         1. Call `swarm_spawn` with clear, non-overlapping file ownership and concise briefs for each subagent worker (lowercase slug names like `design-tokens`, `interactive-js`, `page-markup`).\n\
         2. Wait for subagents with `swarm_wait` (passing `since` = last seen sequence number) and inspect board updates with `swarm_read`.\n\
         3. Once all subagents finish, inspect and verify that their outputs integrate cleanly, post a final `[done]` summary on the swarm board via `swarm_post`, and then return your verified final reply referencing clean workspace-relative paths.",
        max_p = resolved.max_parallel,
    )))
}

pub(crate) fn cleanup_parent_turn(state: &AppState, parent_turn: &str, cancelled: bool) {
    runner::cleanup_parent_turn(state, parent_turn, cancelled);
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
    fn depth_one_rule_strips_spawn_and_delegation_tools_from_workers() -> Result<()> {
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
            "INSERT INTO swarm_workers(id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,isolation,read_only,state,worker_turn,created_at,updated_at)
             VALUES('w1',?,'design-tokens','CSS','Write tokens.css','claude','claude','haiku','medium','shared',1,'working','worker-turn-1',1700000000000,1700000000000)",
            [swarm_id],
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

        let mut worker_specs = vec![
            json!({"function": {"name": "delegate_task"}}),
            json!({"function": {"name": "send_message"}}),
            json!({"function": {"name": "read_workspace_file"}}),
        ];
        tools::adjust_offered_specs(
            &db,
            &json!({"id": "worker-turn-1", "agent": "kira", "text": "Subagent brief", "profile_setup": 0}),
            &mut worker_specs,
        )?;
        let worker_names: Vec<&str> = worker_specs
            .iter()
            .map(|s| string(&s["function"], "name"))
            .collect();
        assert!(worker_names.contains(&"swarm_post"));
        assert!(worker_names.contains(&"swarm_read"));
        assert!(worker_names.contains(&"read_workspace_file"));
        assert!(!worker_names.contains(&"swarm_spawn"));
        assert!(!worker_names.contains(&"swarm_wait"));
        assert!(!worker_names.contains(&"swarm_stop"));
        assert!(!worker_names.contains(&"delegate_task"));
        assert!(!worker_names.contains(&"send_message"));

        // Verify scope ceiling: read_only worker gets write = false workspace binding.
        let ws = worker_workspace(&db, &json!({"id": "worker-turn-1", "agent": "kira"}))?
            .ok_or_else(Failure::storage)?;
        assert_eq!(ws.directory, PathBuf::from("/tmp/pulse"));
        assert!(!ws.write);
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
}
