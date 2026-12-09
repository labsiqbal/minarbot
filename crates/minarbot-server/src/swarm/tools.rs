//! Native and MCP tool definitions and handlers for agent-internal subagent swarms.

use super::{runner, store, worktree};
use crate::data::{agents, error, exists, iso, one, string, transaction};
use crate::web::Failure;
use crate::AppState;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;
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

pub(crate) const WORKER_FORBIDDEN_TOOLS: &[&str] = &[
    "swarm_spawn",
    "swarm_wait",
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
            "description": "Spawn 1 to 20 parallel ephemeral subagent coding sessions inside this turn to divide complex work with clear non-overlapping file ownership, then monitor them via swarm_wait and verify before replying.",
            "parameters": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "maxLength": 120},
                    "goal": {"type": "string", "maxLength": 2000},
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
                                "isolation": {"type": "string", "enum": ["shared", "worktree"]}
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
            "description": "Post a message to the shared swarm board. Use @name to address a member, @coordinator to report to the lead, @all to broadcast, and prefix with [done] when finishing.",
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
            "description": "Wait asynchronously until new swarm board events arrive after `since` or all active subagents finish, up to `timeout_seconds` (default 60, max 180).",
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

/// Applies Depth = 1 filtering and appends eligible swarm tools to `specs`.
pub(crate) fn adjust_offered_specs(
    db: &Connection,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    let turn_id = string(turn, "id");
    if store::is_worker_turn_in_db(db, turn_id)? {
        specs.retain(|t| {
            let name = string(&t["function"], "name");
            !WORKER_FORBIDDEN_TOOLS.contains(&name)
        });
        for tool in [spec_post(), spec_read()] {
            let name = string(&tool["function"], "name").to_owned();
            if !specs.iter().any(|s| s["function"]["name"] == name) {
                specs.push(tool);
            }
        }
        return Ok(());
    }
    let agent = string(turn, "agent");
    if turn["profile_setup"] == 1 || agent == crate::mcp::guide::ID {
        return Ok(());
    }
    let enabled = agents::swarm::is_enabled(db, agent)? || is_swarm_prompt(string(turn, "text"));
    if enabled {
        for tool in [
            spec_spawn(),
            spec_post(),
            spec_read(),
            spec_wait(),
            spec_stop(),
        ] {
            let name = string(&tool["function"], "name").to_owned();
            if !specs.iter().any(|s| s["function"]["name"] == name) {
                specs.push(tool);
            }
        }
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
    let is_worker = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        store::is_worker_turn_in_db(&guard.connection, turn_id)?
    };
    if is_worker && matches!(name, "swarm_spawn" | "swarm_wait" | "swarm_stop") {
        return Err(error(
            403,
            "Subagent workers cannot spawn, wait on, or stop swarms (depth limit = 1).",
        ));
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

struct ParsedWorker {
    name: String,
    role: String,
    brief: String,
    read_only: bool,
    isolation: String,
}

fn parse_workers(args: &Value) -> Result<Vec<ParsedWorker>> {
    let raw_workers = args["workers"]
        .as_array()
        .filter(|arr| !arr.is_empty() && arr.len() <= store::MAX_WORKERS_PER_SWARM)
        .ok_or_else(|| error(400, "Provide between 1 and 20 workers in `workers`."))?;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw_workers.len());
    for item in raw_workers {
        if !item.is_object() {
            return Err(error(400, "Each worker entry must be a JSON object."));
        }
        let name = store::validate_worker_name(string(item, "name"))?;
        if !seen.insert(name.clone()) {
            return Err(error(400, format!("Duplicate worker name '{name}'.")));
        }
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>();
        let brief = item
            .get("brief")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 8000)
            .ok_or_else(|| error(400, format!("Worker '{name}' requires a non-empty brief.")))?
            .to_owned();
        let read_only = item
            .get("read_only")
            .or_else(|| item.get("readOnly"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let isolation = match item
            .get("isolation")
            .and_then(Value::as_str)
            .unwrap_or("shared")
        {
            "shared" => "shared".to_owned(),
            "worktree" => "worktree".to_owned(),
            _ => {
                return Err(error(
                    400,
                    "Worker isolation must be \"shared\" or \"worktree\".",
                ))
            }
        };
        out.push(ParsedWorker {
            name,
            role,
            brief,
            read_only,
            isolation,
        });
    }
    Ok(out)
}

async fn exec_spawn(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let workers = parse_workers(args)?;
    let parent_turn = string(turn, "id").to_owned();
    let agent_id = string(turn, "agent").to_owned();
    let thread_id = turn["thread"].as_str().map(str::to_owned);
    let channel_id = turn["channel"].as_str().map(str::to_owned);
    let default_goal = crate::turns::step_summary::clean_task_text(string(turn, "text"));
    let goal = args
        .get("goal")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if default_goal.is_empty() {
                "Coordinate parallel subagents".to_owned()
            } else {
                default_goal.chars().take(600).collect()
            }
        });
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect::<String>())
        .unwrap_or_else(|| goal.chars().take(72).collect());

    let (resolved, workspace_root, parent_write, swarm_id, existing_count) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let enabled =
            agents::swarm::is_enabled(db, &agent_id)? || is_swarm_prompt(string(turn, "text"));
        if !enabled {
            return Err(error(403, "Subagent swarm is not enabled for this agent."));
        }
        let resolved = agents::swarm::resolve_effective(db, &agent_id)?;
        if resolved.provider_instance.is_empty() {
            return Err(error(
                503,
                "Choose a provider instance before spawning swarm subagents.",
            ));
        }
        let binding = crate::turns::tools::workspace(state, db, turn)?;
        let workspace_root = binding
            .as_ref()
            .map(|b| b.directory.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent_write = binding.as_ref().is_some_and(|b| b.write);
        let now = state.config.now();
        let run = store::get_or_create_run(
            db,
            &parent_turn,
            &agent_id,
            thread_id.as_deref(),
            channel_id.as_deref(),
            &title,
            &goal,
            &workspace_root,
            resolved.max_parallel,
            now,
        )?;
        let swarm_id = string(&run, "id").to_owned();
        let existing_count: i64 = db.query_row(
            "SELECT count(*) FROM swarm_workers WHERE swarm_id=?",
            [swarm_id.as_str()],
            |r| r.get(0),
        )?;
        for w in &workers {
            if exists(
                db,
                "SELECT 1 FROM swarm_workers WHERE swarm_id=? AND name=?",
                [swarm_id.as_str(), w.name.as_str()],
            )? {
                return Err(error(
                    409,
                    format!("Worker '{}' already exists in this swarm.", w.name),
                ));
            }
        }
        (
            resolved,
            workspace_root,
            parent_write,
            swarm_id,
            existing_count as usize,
        )
    };

    if existing_count + workers.len() > store::MAX_WORKERS_PER_SWARM {
        return Err(error(
            400,
            format!(
                "Swarm limit is {} subagents total (currently {}).",
                store::MAX_WORKERS_PER_SWARM,
                existing_count
            ),
        ));
    }

    // Prepare optional Git worktrees outside the database lock.
    let data_dir = state
        .config
        .database
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut prepared = Vec::with_capacity(workers.len());
    for worker in workers {
        let effective_read_only = !parent_write || worker.read_only;
        let (iso_mode, worktree_path, branch_name) =
            if worker.isolation == "worktree" && !workspace_root.is_empty() && !effective_read_only
            {
                let dd = data_dir.clone();
                let sid = swarm_id.clone();
                let wname = worker.name.clone();
                let ws = PathBuf::from(&workspace_root);
                let created =
                    tokio::task::spawn_blocking(move || worktree::create(&dd, &sid, &wname, &ws))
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
        prepared.push((
            worker,
            effective_read_only,
            iso_mode,
            worktree_path,
            branch_name,
        ));
    }

    let now = state.config.now();
    let mut spawn_specs = Vec::with_capacity(prepared.len());
    let mut created_events = Vec::with_capacity(prepared.len());
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        transaction(db, || {
            let now_iso = iso(db, now)?;
            for (worker, effective_read_only, iso_mode, worktree_path, branch_name) in &prepared {
                let worker_id = uuid::Uuid::new_v4().to_string();
                let worker_thread = uuid::Uuid::new_v4().to_string();
                let worker_turn = uuid::Uuid::new_v4().to_string();
                let thread_title = format!("Swarm · {}", worker.name);
                db.execute(
                    "INSERT INTO threads(id,agent,name,archived,deleted) VALUES(?,?,?,1,0)",
                    params![worker_thread, agent_id, thread_title],
                )?;
                let prompt = format!(
                    "Subagent assignment for @{} (role: {}):\n\n{}\n\n\
                     When done, verify your changes and call swarm_post with \"@coordinator [done] <concise summary listing workspace-relative files you created or edited>\".",
                    worker.name,
                    if worker.role.is_empty() {
                        "subagent"
                    } else {
                        worker.role.as_str()
                    },
                    worker.brief
                );
                db.execute(
                    "INSERT INTO turns(id,agent,thread,parent,text,attachments,status,created)
                     VALUES(?,?,?,?,'', '[]','queued',?)",
                    params![worker_turn, agent_id, worker_thread, parent_turn, now_iso],
                )?;
                db.execute(
                    "UPDATE turns SET text=? WHERE id=?",
                    params![prompt, worker_turn],
                )?;
                db.execute(
                    "INSERT INTO swarm_workers(
                        id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,
                        isolation,worktree_path,branch_name,read_only,state,worker_turn,
                        last_read_seq,last_post_seq,files_json,error,created_at,updated_at
                     ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,'working',?,0,0,'[]','',?,?)",
                    params![
                        worker_id,
                        swarm_id,
                        worker.name,
                        worker.role,
                        worker.brief,
                        resolved.provider_instance,
                        resolved.runtime,
                        resolved.model,
                        resolved.effort,
                        iso_mode,
                        worktree_path,
                        branch_name,
                        i64::from(*effective_read_only),
                        worker_turn,
                        now,
                        now
                    ],
                )?;
                let assign_text = format!("@{} {}", worker.name, worker.brief);
                let event = store::append_event(
                    db,
                    &swarm_id,
                    store::COORDINATOR,
                    "assign",
                    &assign_text,
                    &[],
                    now,
                )?;
                created_events.push(event);
                spawn_specs.push((worker.name.clone(), worker_turn, worktree_path.clone()));
            }
            Ok(())
        })?;
    }

    for (worker_name, worker_turn, worktree_path) in spawn_specs {
        runner::spawn_worker(
            state.clone(),
            swarm_id.clone(),
            worker_name,
            worker_turn,
            resolved.max_parallel,
            workspace_root.clone(),
            worktree_path,
        );
    }
    state.turns.swarm.notify(&swarm_id);

    let workers_json = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        store::list_workers(&guard.connection, &swarm_id)?
    };
    Ok(json!({
        "swarmId": swarm_id,
        "title": title,
        "maxParallel": resolved.max_parallel,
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
    let (swarm_id, event) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let (swarm_id, sender) = store::find_swarm_for_turn(db, turn_id)?
            .ok_or_else(|| error(404, "No active swarm found for this turn."))?;
        let event = transaction(db, || {
            store::append_event(db, &swarm_id, &sender, kind, text, &files, now)
        })?;
        (swarm_id, event)
    };
    state.turns.swarm.notify(&swarm_id);
    Ok(json!({
        "swarmId": swarm_id,
        "event": event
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

    let swarm_id = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let (swarm_id, _) =
            store::find_swarm_for_turn(&guard.connection, &turn_id)?.ok_or_else(|| {
                error(
                    404,
                    "No active swarm found for this turn. Call swarm_spawn first.",
                )
            })?;
        swarm_id
    };

    // Pause parent turn idle timeout while awaiting subagents.
    let _clock_wait = crate::harness::config::CardWait::start(state, &turn_id)?;
    let mut updates = state.turns.swarm.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds);

    loop {
        let (events, workers, head, active, run_state, parent_running) = {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let db = &guard.connection;
            let events = store::read_events(db, &swarm_id, since, 100)?;
            let workers = store::list_workers(db, &swarm_id)?;
            let head = store::head_seq(db, &swarm_id)?;
            let active = store::active_worker_count(db, &swarm_id)?;
            let run_state = one(
                db,
                "SELECT state FROM swarm_runs WHERE id=?",
                [swarm_id.as_str()],
            )?
            .map(|r| string(&r, "state").to_owned())
            .unwrap_or_else(|| "stopped".to_owned());
            let parent_running = exists(
                db,
                "SELECT 1 FROM turns WHERE id=? AND status='running'",
                [turn_id.as_str()],
            )?;
            (events, workers, head, active, run_state, parent_running)
        };

        if !events.is_empty() || active == 0 || !parent_running {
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
    Ok(json!({
        "swarmId": swarm_id,
        "stopped": stopped
    }))
}
