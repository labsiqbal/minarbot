//! Native and MCP tool definitions and handlers for agent-internal subagent swarms.

use super::{peer, report, runner, store, worktree};
use crate::data::{agents, error, exists, one, string, transaction};
use crate::web::Failure;
use crate::AppState;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

type Result<T> = std::result::Result<T, Failure>;

pub(crate) const TOOLS: &[&str] = &[
    "swarm_spawn",
    "swarm_post",
    "swarm_read",
    "swarm_wait",
    "swarm_stop",
];

/// Tools forbidden for ALL swarm workers (both depth 1 and depth 2).
pub(crate) const WORKER_BASE_FORBIDDEN_TOOLS: &[&str] = &[
    "swarm_stop",
    "delegate_task",
    "transfer_task",
    "send_message",
    "list_agents",
    "task_status",
    "wait_task",
    "cancel_task",
    "interrupt_agent",
    "get_message_status",
    "cancel_message",
    "ask_user",
];

pub(crate) fn is_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

/// Returns whether tool `name` is forbidden for a swarm worker at `depth`.
/// Depth-1 workers may use `swarm_spawn` and `swarm_wait` (to delegate depth-2
/// helpers); depth-2 workers may only use `swarm_post` and `swarm_read`.
pub(crate) fn is_forbidden_for_worker(depth: i64, name: &str) -> bool {
    if WORKER_BASE_FORBIDDEN_TOOLS.contains(&name) {
        return true;
    }
    depth >= store::MAX_SWARM_DEPTH && matches!(name, "swarm_spawn" | "swarm_wait")
}

pub(crate) fn is_swarm_prompt(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    let Some(rest) = trimmed.strip_prefix("/swarm") else {
        return false;
    };
    rest.is_empty() || rest.starts_with(char::is_whitespace)
}

fn spec_spawn() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "swarm_spawn",
            "description": "Spawn 1 to 20 parallel ephemeral subagent coding sessions inside this swarm (max 20 workers total across depths 1 and 2) with clear non-overlapping file ownership. They keep working after your turn ends; when the last one finishes, Minarbot starts a new turn in this conversation with every outcome. To wait in place instead, use swarm_wait.",
            "parameters": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "maxLength": 120},
                    "goal": {"type": "string", "maxLength": 2000},
                    "permission_mode": {"type": "string", "enum": ["inherit", "bypass", "turbo", "auto_edits", "ask"]},
                    "workers": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 20,
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "minLength": 1, "maxLength": 24, "description": "Lowercase slug matching [a-z0-9][a-z0-9_-]* (not 'coordinator' or 'all')."},
                                "role": {"type": "string", "maxLength": 80},
                                "brief": {"type": "string", "minLength": 1, "maxLength": 8000, "description": "Clear assignment, owned files, and definition of done."},
                                "read_only": {"type": "boolean"},
                                "isolation": {"type": "string", "enum": ["shared", "worktree"]},
                                "permission_mode": {"type": "string", "enum": ["inherit", "bypass", "turbo", "auto_edits", "ask"]}
                            },
                            "required": ["name", "brief"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["workers"],
                "additionalProperties": false
            }
        }
    })
}

fn spec_post() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "swarm_post",
            "description": "Post a message to the shared swarm board. Use @name to address (and wake if idle) a peer, @coordinator to report to the lead, @all to broadcast, and prefix with [done] when finishing.",
            "parameters": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "minLength": 1, "maxLength": 8000},
                    "kind": {"type": "string", "enum": ["post", "done", "status"]},
                    "files": {"type": "array", "maxItems": 20, "items": {"type": "string", "maxLength": 240}}
                },
                "required": ["text"],
                "additionalProperties": false
            }
        }
    })
}

fn spec_read() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "swarm_read",
            "description": "Read messages posted on the shared swarm board after sequence number `since`, along with current subagent worker states.",
            "parameters": {
                "type": "object",
                "properties": {
                    "since": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200}
                },
                "additionalProperties": false
            }
        }
    })
}

fn spec_wait() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "swarm_wait",
            "description": "Wait asynchronously until new swarm board events arrive after `since` or active subagents finish, up to `timeout_seconds` (default 60, max 180).",
            "parameters": {
                "type": "object",
                "properties": {
                    "since": {"type": "integer", "minimum": 0},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 180}
                },
                "additionalProperties": false
            }
        }
    })
}

fn spec_stop() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "swarm_stop",
            "description": "Stop a running subagent worker by name (or 'all' to stop every active subagent) and record a [stopped] event on the swarm board.",
            "parameters": {
                "type": "object",
                "properties": {
                    "worker": {"type": "string", "maxLength": 24},
                    "reason": {"type": "string", "maxLength": 400}
                },
                "additionalProperties": false
            }
        }
    })
}

fn push_unique(specs: &mut Vec<Value>, tools: Vec<Value>) {
    for tool in tools {
        let name = string(&tool["function"], "name").to_owned();
        if !specs.iter().any(|s| s["function"]["name"] == name) {
            specs.push(tool);
        }
    }
}

/// Applies depth-aware swarm filtering and appends eligible swarm tools to `specs`.
pub(crate) fn adjust_offered_specs(
    db: &Connection,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    let turn_id = string(turn, "id");
    if let Some((depth, read_only)) = store::worker_tool_policy(db, turn_id)? {
        specs.retain(|t| {
            let name = string(&t["function"], "name");
            !is_forbidden_for_worker(depth, name)
                && (!read_only || !matches!(name, "run_shell" | "dev_server"))
        });
        let worker_tools = if depth < store::MAX_SWARM_DEPTH {
            vec![spec_spawn(), spec_post(), spec_read(), spec_wait()]
        } else {
            vec![spec_post(), spec_read()]
        };
        push_unique(specs, worker_tools);
        return Ok(());
    }
    let agent = string(turn, "agent");
    if turn["profile_setup"] == 1 {
        return Ok(());
    }
    let enabled = agents::swarm::is_enabled(db, agent)?;
    if enabled {
        push_unique(
            specs,
            vec![
                spec_spawn(),
                spec_post(),
                spec_read(),
                spec_wait(),
                spec_stop(),
            ],
        );
    }
    Ok(())
}

/// Validates whether a turn is permitted to invoke swarm tool `name`.
pub(crate) fn check_tool_permission(db: &Connection, turn_id: &str, name: &str) -> Result<()> {
    let Some(depth) = store::worker_depth(db, turn_id)? else {
        return Ok(());
    };
    if name == "swarm_stop" {
        return Err(error(403, "Only the swarm coordinator can stop workers."));
    }
    if depth >= store::MAX_SWARM_DEPTH && matches!(name, "swarm_spawn" | "swarm_wait") {
        return Err(error(
            403,
            "Nested subagent workers at depth 2 cannot spawn or wait on further subagents (max depth = 2).",
        ));
    }
    Ok(())
}

/// Executes one of the 5 swarm tools asynchronously without holding the DB lock across `.await`.
pub(crate) async fn run(
    state: &AppState,
    turn: &Value,
    call: &Value,
    args: &Value,
) -> Result<Value> {
    let name = string(&call["function"], "name");
    let turn_id = string(turn, "id");
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        check_tool_permission(&guard.connection, turn_id, name)?;
    }

    let result = match name {
        "swarm_spawn" => exec_spawn(state, turn, args).await?,
        "swarm_post" => exec_post(state, turn, args)?,
        "swarm_read" => exec_read(state, turn, args)?,
        "swarm_wait" => exec_wait(state, turn, args).await?,
        "swarm_stop" => exec_stop(state, turn, args)?,
        _ => return Err(error(400, "Unknown swarm tool.")),
    };

    if name != "swarm_read" {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        crate::turns::tools::journal(&guard.connection, turn, call, &result)?;
    }
    Ok(result)
}

async fn exec_spawn(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let workers = peer::parse_workers(args)?;
    let now = state.config.now();
    let ctx = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let binding = crate::turns::tools::workspace(state, db, turn)?;
        let workspace_root = binding
            .as_ref()
            .map(|b| b.directory.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent_write = binding.as_ref().is_some_and(|b| b.write);
        peer::resolve_spawn_context(db, turn, args, &workers, workspace_root, parent_write, now)?
    };

    // Prepare optional Git worktrees outside the database lock.
    let data_dir = state
        .config
        .database
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut prepared = Vec::with_capacity(workers.len());
    for worker in workers {
        let effective_read_only = !ctx.parent_write || worker.read_only;
        let (iso_mode, worktree_path, branch_name) = if worker.isolation == "worktree"
            && !ctx.workspace_root.is_empty()
            && !effective_read_only
        {
            let dd = data_dir.clone();
            let sid = ctx.swarm_id.clone();
            let wname = worker.name.clone();
            let ws = PathBuf::from(&ctx.workspace_root);
            let created = crate::supervisor::spawn_blocking("subagent worktree", move || {
                worktree::create(&dd, &sid, &wname, &ws)
            })
            .await
            .ok()
            .flatten();
            match created {
                Some((path, branch)) => (
                    "worktree".to_owned(),
                    path.to_string_lossy().into_owned(),
                    branch,
                ),
                None => ("shared".to_owned(), String::new(), String::new()),
            }
        } else {
            ("shared".to_owned(), String::new(), String::new())
        };
        prepared.push(peer::PreparedWorker {
            worker,
            read_only: effective_read_only,
            isolation: iso_mode,
            worktree_path,
            branch_name,
        });
    }

    let now = state.config.now();
    let (launches, created_events) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        peer::insert_spawned_workers(&guard.connection, &ctx, &prepared, now)?
    };
    peer::launch_workers(state, launches);
    state.turns.swarm.notify(&ctx.swarm_id);

    let workers_json = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        store::list_workers(&guard.connection, &ctx.swarm_id)?
    };
    Ok(json!({
        "swarmId": ctx.swarm_id,
        "title": ctx.title,
        "maxParallel": ctx.max_parallel,
        "workers": workers_json,
        "events": created_events
    }))
}

fn exec_post(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let text = args
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 8000)
        .ok_or_else(|| error(400, "Message text is required (1 to 8000 characters)."))?;
    let kind = match args.get("kind").and_then(Value::as_str).unwrap_or("post") {
        "post" | "done" | "status" => args.get("kind").and_then(Value::as_str).unwrap_or("post"),
        _ => {
            return Err(error(
                400,
                "Kind must be \"post\", \"done\", or \"status\".",
            ))
        }
    };
    let kind = if kind == "post" && store::has_done_marker(text) {
        "done"
    } else {
        kind
    };
    let mut files = Vec::new();
    if let Some(arr) = args.get("files").and_then(Value::as_array) {
        for item in arr.iter().take(20) {
            if let Some(raw) = item.as_str() {
                if let Some(clean) = crate::data::history::swarm::normalize_rel_path(raw, None) {
                    if !files.contains(&clean) {
                        files.push(clean);
                    }
                }
            }
        }
    }
    let turn_id = string(turn, "id");
    let now = state.config.now();
    let (swarm_id, event, wakeups) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let (swarm_id, sender) = store::find_swarm_for_turn(db, turn_id)?
            .ok_or_else(|| error(404, "No active swarm found for this turn."))?;
        let event = transaction(db, || {
            store::append_event(db, &swarm_id, &sender, kind, text, &files, now)
        })?;
        let seq = event["seq"].as_i64().unwrap_or(0);
        let mentions: Vec<String> = event["mentions"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let wakeups =
            peer::prepare_mention_wakeups(db, &swarm_id, &sender, kind, text, seq, &mentions, now)?;
        (swarm_id, event, wakeups)
    };
    let woken: Vec<String> = wakeups.iter().map(|w| w.worker_name.clone()).collect();
    peer::launch_workers(state, wakeups);
    state.turns.swarm.notify(&swarm_id);
    Ok(json!({
        "swarmId": swarm_id,
        "event": event,
        "woken": woken
    }))
}

fn exec_read(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let since = args
        .get("since")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0)
        .unwrap_or(0);
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 200);
    let turn_id = string(turn, "id");
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let (swarm_id, reader) = store::find_swarm_for_turn(db, turn_id)?
        .ok_or_else(|| error(404, "No active swarm found for this turn."))?;
    let run = one(
        db,
        "SELECT state FROM swarm_runs WHERE id=?",
        [swarm_id.as_str()],
    )?
    .ok_or_else(|| error(404, "Swarm run not found."))?;
    let events = store::read_events(db, &swarm_id, since, limit)?;
    let head = store::head_seq(db, &swarm_id)?;
    if let Some(max_seen) = events.last().and_then(|e| e["seq"].as_i64()) {
        store::mark_read(db, &swarm_id, &reader, max_seen)?;
    }
    if reader == store::COORDINATOR {
        report::mark_reported(db, &swarm_id)?;
    }
    let workers = store::list_workers(db, &swarm_id)?;
    Ok(json!({
        "swarmId": swarm_id,
        "state": run["state"],
        "head": head,
        "events": events,
        "workers": workers
    }))
}

async fn exec_wait(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let since = args
        .get("since")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0)
        .unwrap_or(0);
    let timeout_seconds = args
        .get("timeout_seconds")
        .or_else(|| args.get("timeoutSeconds"))
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .clamp(1, 180);
    let turn_id = string(turn, "id").to_owned();

    let (swarm_id, caller) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        store::find_swarm_for_turn(&guard.connection, &turn_id)?.ok_or_else(|| {
            error(
                404,
                "No active swarm found for this turn. Call swarm_spawn first.",
            )
        })?
    };

    // Pause caller turn idle timeout while awaiting subagents.
    let _clock_wait = crate::harness::config::CardWait::start(state, &turn_id)?;
    let mut updates = state.turns.swarm.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds);

    loop {
        let (events, workers, head, active, run_state, caller_running) = {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let db = &guard.connection;
            let events = store::read_events(db, &swarm_id, since, 100)?;
            let workers = store::list_workers(db, &swarm_id)?;
            let head = store::head_seq(db, &swarm_id)?;
            let active = store::active_worker_count_for(db, &swarm_id, &caller)?;
            let run_state = one(
                db,
                "SELECT state FROM swarm_runs WHERE id=?",
                [swarm_id.as_str()],
            )?
            .map(|r| string(&r, "state").to_owned())
            .unwrap_or_else(|| "stopped".to_owned());
            let caller_running = exists(
                db,
                "SELECT 1 FROM turns WHERE id=? AND status='running'",
                [turn_id.as_str()],
            )?;
            if let Some(max_seen) = events.last().and_then(|e| e["seq"].as_i64()) {
                store::mark_read(db, &swarm_id, &caller, max_seen)?;
            }
            if caller == store::COORDINATOR {
                // The coordinator sees every settled subagent's state here,
                // so they are not reported to its conversation again.
                report::mark_reported(db, &swarm_id)?;
            }
            (events, workers, head, active, run_state, caller_running)
        };

        if !events.is_empty() || active == 0 || !caller_running {
            return Ok(json!({
                "swarmId": swarm_id,
                "state": run_state,
                "timedOut": false,
                "allSettled": active == 0,
                "head": head,
                "events": events,
                "workers": workers
            }));
        }

        let now_instant = tokio::time::Instant::now();
        if now_instant >= deadline {
            return Ok(json!({
                "swarmId": swarm_id,
                "state": run_state,
                "timedOut": true,
                "allSettled": false,
                "head": head,
                "events": events,
                "workers": workers
            }));
        }
        let step = (deadline - now_instant).min(Duration::from_secs(1));
        tokio::select! {
            msg = updates.recv() => {
                match msg {
                    Ok(changed) if changed == swarm_id => (),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => (),
                    _ => (),
                }
            }
            _ = tokio::time::sleep(step) => ()
        }
    }
}

fn exec_stop(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let target = args
        .get("worker")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    let reason = args.get("reason").and_then(Value::as_str);
    let turn_id = string(turn, "id");
    let swarm_id = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let (swarm_id, _) = store::find_swarm_for_turn(&guard.connection, turn_id)?
            .ok_or_else(|| error(404, "No active swarm found for this turn."))?;
        swarm_id
    };
    let stopped = runner::stop_workers(state, &swarm_id, target, reason)?;
    {
        // The coordinator knows the subagents it stopped itself.
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        guard.connection.execute(
            "UPDATE swarm_workers SET reported=1 WHERE swarm_id=? AND name IN(SELECT value FROM json_each(?))",
            rusqlite::params![swarm_id, json!(stopped).to_string()],
        )?;
    }
    Ok(json!({
        "swarmId": swarm_id,
        "stopped": stopped
    }))
}
