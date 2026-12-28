//! Peer-to-peer subagent delegation (`depth = 1 -> depth = 2`) and `@mention`
//! wakeup doorbell helpers for agent-internal swarms.

use super::{runner, store};
use crate::data::{agents, error, exists, iso, one, string, transaction};
use crate::web::Failure;
use crate::AppState;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashSet;

type Result<T> = std::result::Result<T, Failure>;

/// Hard safety cap on peer-to-peer wakeups per worker to prevent ping-pong loops.
pub(crate) const MAX_PEER_WAKEUPS: i64 = 4;

pub(crate) struct ParsedWorker {
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) brief: String,
    pub(crate) read_only: bool,
    pub(crate) isolation: String,
    pub(crate) permission_mode: Option<String>,
}

pub(crate) struct PreparedWorker {
    pub(crate) worker: ParsedWorker,
    pub(crate) read_only: bool,
    pub(crate) isolation: String,
    pub(crate) worktree_path: String,
    pub(crate) branch_name: String,
}

pub(crate) struct SpawnContext {
    pub(crate) swarm_id: String,
    pub(crate) title: String,
    pub(crate) parent_turn: String,
    pub(crate) agent_id: String,
    pub(crate) spawned_by: String,
    pub(crate) child_depth: i64,
    pub(crate) workspace_root: String,
    pub(crate) parent_write: bool,
    pub(crate) max_parallel: usize,
    pub(crate) provider_instance: String,
    pub(crate) runtime: String,
    pub(crate) model: String,
    pub(crate) effort: String,
    pub(crate) inherited_permission_mode: Option<String>,
    /// The mode the owner set for these workers, and for a worker another
    /// worker starts no looser than that worker's: a mode the tool call asks
    /// for may tighten it, never loosen it.
    pub(crate) permission_ceiling: Option<crate::harness::store::approval::PermissionMode>,
}

/// The mode the owner set for the workers `agent` starts: its "Subagent
/// permissions", or without them the agent's own mode.
fn owner_worker_mode(
    db: &Connection,
    agent: &str,
) -> Result<Option<crate::harness::store::approval::PermissionMode>> {
    use crate::harness::store::approval::{
        extract_profile_permission_mode, subagent_permission_mode,
    };
    if let Some(mode) = subagent_permission_mode(db, agent)? {
        return Ok(Some(mode));
    }
    Ok(
        one(db, "SELECT model_options FROM agents WHERE id=?", [agent])?
            .and_then(|profile| extract_profile_permission_mode(&profile)),
    )
}

/// The stricter of two optional modes.
fn stricter(
    a: Option<crate::harness::store::approval::PermissionMode>,
    b: Option<crate::harness::store::approval::PermissionMode>,
) -> Option<crate::harness::store::approval::PermissionMode> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.stricter(b)),
        (a, b) => a.or(b),
    }
}

fn parse_spawn_permission_mode(value: Option<&Value>) -> Result<Option<String>> {
    let Some(v) = value else {
        return Ok(None);
    };
    let raw = v
        .as_str()
        .map(str::trim)
        .ok_or_else(|| error(400, "Worker permission_mode must be a string."))?;
    match raw {
        "" | "inherit" => Ok(Some("inherit".to_owned())),
        "bypass" | "turbo" | "auto_edits" | "ask" => Ok(Some(raw.to_owned())),
        _ => Err(error(
            400,
            "Worker permission_mode must be \"inherit\", \"bypass\", \"turbo\", \"auto_edits\", or \"ask\".",
        )),
    }
}

pub(crate) fn parse_workers(args: &Value) -> Result<Vec<ParsedWorker>> {
    let top_permission_mode = parse_spawn_permission_mode(
        args.get("permission_mode")
            .or_else(|| args.get("permissionMode")),
    )?;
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
        let worker_permission_mode = parse_spawn_permission_mode(
            item.get("permission_mode")
                .or_else(|| item.get("permissionMode")),
        )?
        .or_else(|| top_permission_mode.clone());
        out.push(ParsedWorker {
            name,
            role,
            brief,
            read_only,
            isolation,
            permission_mode: worker_permission_mode,
        });
    }
    Ok(out)
}

/// Resolves the target swarm run, depth, spawner identity, harness defaults,
/// workspace ceiling, and capacity limits for either a coordinator turn
/// (`depth = 0 -> 1`) or a tier-1 swarm worker (`depth = 1 -> 2`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_spawn_context(
    db: &Connection,
    turn: &Value,
    args: &Value,
    workers: &[ParsedWorker],
    workspace_root: String,
    parent_write: bool,
    now: i64,
) -> Result<SpawnContext> {
    let parent_turn = string(turn, "id").to_owned();
    let agent_id = string(turn, "agent").to_owned();

    if let Some(caller) = store::find_worker_by_turn(db, &parent_turn)? {
        let caller_depth = caller["depth"].as_i64().unwrap_or(1);
        if caller_depth >= store::MAX_SWARM_DEPTH {
            return Err(error(
                403,
                "Nested subagent workers at depth 2 cannot spawn further subagents (max depth = 2).",
            ));
        }
        let swarm_id = string(&caller, "swarm_id").to_owned();
        let run = one(
            db,
            "SELECT * FROM swarm_runs WHERE id=?",
            [swarm_id.as_str()],
        )?
        .ok_or_else(|| error(404, "Swarm run not found."))?;
        if run["state"] != "running" {
            return Err(error(409, "Swarm run is no longer active."));
        }
        ensure_capacity_and_names(db, &swarm_id, workers)?;
        let resolved = agents::swarm::resolve_effective(db, &agent_id).ok();
        let provider_instance = resolved
            .as_ref()
            .map(|r| r.provider_instance.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string(&caller, "provider_instance"))
            .to_owned();
        if provider_instance.is_empty() {
            return Err(error(
                503,
                "Choose a provider instance before spawning swarm subagents.",
            ));
        }
        let runtime = resolved
            .as_ref()
            .map(|r| r.runtime.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string(&caller, "runtime"))
            .to_owned();
        let model = resolved
            .as_ref()
            .map(|r| r.model.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string(&caller, "model"))
            .to_owned();
        let effort = resolved
            .as_ref()
            .map(|r| r.effort.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string(&caller, "effort"))
            .to_owned();
        let effective_root = if !workspace_root.is_empty() {
            workspace_root
        } else {
            string(&run, "workspace_root").to_owned()
        };
        let effective_write = parent_write && caller["read_only"] != 1;
        let max_parallel = (run["max_parallel"].as_i64().unwrap_or(6).max(1) as usize)
            .clamp(1, store::MAX_WORKERS_PER_SWARM);
        let inherited_permission_mode =
            serde_json::from_str::<Value>(string(&caller, "model_options"))
                .ok()
                .and_then(|v| {
                    v.get("permissionMode")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && *s != "inherit")
                        .map(str::to_owned)
                });
        let permission_ceiling = stricter(
            owner_worker_mode(db, &agent_id)?,
            inherited_permission_mode
                .as_deref()
                .and_then(crate::harness::store::approval::parse_permission_mode),
        );
        return Ok(SpawnContext {
            swarm_id,
            title: string(&run, "title").to_owned(),
            parent_turn,
            agent_id,
            spawned_by: string(&caller, "name").to_owned(),
            child_depth: caller_depth + 1,
            workspace_root: effective_root,
            parent_write: effective_write,
            max_parallel,
            provider_instance,
            runtime,
            model,
            effort,
            inherited_permission_mode,
            permission_ceiling,
        });
    }

    let enabled = agents::swarm::is_enabled(db, &agent_id)?;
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
    let thread_id = turn["thread"].as_str();
    let channel_id = turn["channel"].as_str();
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
    let run = store::get_or_create_run(
        db,
        &parent_turn,
        &agent_id,
        thread_id,
        channel_id,
        &title,
        &goal,
        &workspace_root,
        resolved.max_parallel,
        now,
    )?;
    let swarm_id = string(&run, "id").to_owned();
    ensure_capacity_and_names(db, &swarm_id, workers)?;
    let permission_ceiling = owner_worker_mode(db, &agent_id)?;
    Ok(SpawnContext {
        swarm_id,
        title,
        parent_turn,
        agent_id,
        spawned_by: store::COORDINATOR.to_owned(),
        child_depth: 1,
        workspace_root,
        parent_write,
        max_parallel: resolved.max_parallel,
        provider_instance: resolved.provider_instance,
        runtime: resolved.runtime,
        model: resolved.model,
        effort: resolved.effort,
        inherited_permission_mode: None,
        permission_ceiling,
    })
}

fn ensure_capacity_and_names(
    db: &Connection,
    swarm_id: &str,
    workers: &[ParsedWorker],
) -> Result<()> {
    let existing_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=?",
        [swarm_id],
        |r| r.get(0),
    )?;
    if existing_count as usize + workers.len() > store::MAX_WORKERS_PER_SWARM {
        return Err(error(
            400,
            format!(
                "Swarm limit is {} subagents total (currently {}).",
                store::MAX_WORKERS_PER_SWARM,
                existing_count
            ),
        ));
    }
    for w in workers {
        if exists(
            db,
            "SELECT 1 FROM swarm_workers WHERE swarm_id=? AND name=?",
            [swarm_id, w.name.as_str()],
        )? {
            return Err(error(
                409,
                format!("Worker '{}' already exists in this swarm.", w.name),
            ));
        }
    }
    Ok(())
}

fn build_worker_prompt(worker: &ParsedWorker, spawned_by: &str, depth: i64) -> String {
    let role = if worker.role.is_empty() {
        "subagent"
    } else {
        worker.role.as_str()
    };
    let delegation_hint = if depth < store::MAX_SWARM_DEPTH {
        "You may inspect peers with `swarm_read`, message peers with `swarm_post` (`@peer-name ...`), or delegate helper sub-tasks via `swarm_spawn` + `swarm_wait`. "
    } else {
        "Use `swarm_read` to inspect peer context and `swarm_post` (`@peer-name ...`) if you need to coordinate with a peer. "
    };
    format!(
        "Subagent assignment for @{} (role: {}, spawned by @{}):\n\n{}\n\n\
         {}When done, verify your changes and call swarm_post with \"@{} [done] <concise summary listing workspace-relative files you created or edited>\".",
        worker.name, role, spawned_by, worker.brief, delegation_hint, spawned_by
    )
}

/// Inserts newly spawned worker threads, turns, `swarm_workers` rows, and
/// `assign` board events inside a transaction.
pub(crate) fn insert_spawned_workers(
    db: &Connection,
    ctx: &SpawnContext,
    prepared: &[PreparedWorker],
    now: i64,
) -> Result<(Vec<runner::WorkerLaunch>, Vec<Value>)> {
    let mut launches = Vec::with_capacity(prepared.len());
    let mut created_events = Vec::with_capacity(prepared.len());
    transaction(db, || {
        let now_iso = iso(db, now)?;
        for item in prepared {
            let worker_id = uuid::Uuid::new_v4().to_string();
            let worker_thread = uuid::Uuid::new_v4().to_string();
            let worker_turn = uuid::Uuid::new_v4().to_string();
            let thread_title = format!("Swarm · {}", item.worker.name);
            db.execute(
                "INSERT INTO threads(id,agent,name,archived,deleted) VALUES(?,?,?,1,0)",
                params![worker_thread, ctx.agent_id, thread_title],
            )?;
            crate::data::project_scope::worker(
                db,
                &ctx.parent_turn,
                &worker_thread,
                &ctx.agent_id,
            )?;
            let prompt = build_worker_prompt(&item.worker, &ctx.spawned_by, ctx.child_depth);
            db.execute(
                "INSERT INTO turns(id,agent,thread,parent,text,attachments,status,created)
                 VALUES(?,?,?,?,'','[]','queued',?)",
                params![
                    worker_turn,
                    ctx.agent_id,
                    worker_thread,
                    ctx.parent_turn,
                    now_iso
                ],
            )?;
            db.execute(
                "UPDATE turns SET text=? WHERE id=?",
                params![prompt, worker_turn],
            )?;
            // A mode the tool call asks for may tighten the starter's, never
            // loosen it.
            let requested = item
                .worker
                .permission_mode
                .as_deref()
                .filter(|s| *s != "inherit")
                .and_then(crate::harness::store::approval::parse_permission_mode)
                .map(|mode| {
                    ctx.permission_ceiling
                        .map_or(mode, |ceiling| mode.stricter(ceiling))
                        .as_str()
                });
            let effective_pm = requested.or(ctx.inherited_permission_mode.as_deref());
            let worker_model_options = effective_pm
                .map(|pm| serde_json::json!({"permissionMode": pm}).to_string())
                .unwrap_or_else(|| "{}".to_owned());
            db.execute(
                "INSERT INTO swarm_workers(
                    id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,
                    model_options,isolation,worktree_path,branch_name,read_only,spawned_by,depth,
                    worker_thread,wake_count,state,worker_turn,last_read_seq,last_post_seq,
                    files_json,error,reported,created_at,updated_at
                 ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,0,'working',?,0,0,'[]','',0,?,?)",
                params![
                    worker_id,
                    ctx.swarm_id,
                    item.worker.name,
                    item.worker.role,
                    item.worker.brief,
                    ctx.provider_instance,
                    ctx.runtime,
                    ctx.model,
                    ctx.effort,
                    worker_model_options,
                    item.isolation,
                    item.worktree_path,
                    item.branch_name,
                    i64::from(item.read_only),
                    ctx.spawned_by,
                    ctx.child_depth,
                    worker_thread,
                    worker_turn,
                    now,
                    now
                ],
            )?;
            let assign_text = format!("@{} {}", item.worker.name, item.worker.brief);
            let event = store::append_event(
                db,
                &ctx.swarm_id,
                &ctx.spawned_by,
                "assign",
                &assign_text,
                &[],
                now,
            )?;
            created_events.push(event);
            launches.push(runner::WorkerLaunch {
                swarm_id: ctx.swarm_id.clone(),
                worker_name: item.worker.name.clone(),
                worker_turn,
                depth: ctx.child_depth,
                max_parallel: ctx.max_parallel,
                workspace_root: ctx.workspace_root.clone(),
                worktree_path: item.worktree_path.clone(),
                trigger_sender: None,
                start_post_seq: 0,
            });
        }
        Ok(())
    })?;
    Ok((launches, created_events))
}

/// Checks `@mention` targets in a non-`done` board post and queues follow-up
/// turns on each idle (`done` / `waiting`) worker's thread up to `MAX_PEER_WAKEUPS`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_mention_wakeups(
    db: &Connection,
    swarm_id: &str,
    sender: &str,
    kind: &str,
    text: &str,
    seq: i64,
    mentions: &[String],
    now: i64,
) -> Result<Vec<runner::WorkerLaunch>> {
    if kind == "done" || store::has_done_marker(text) || mentions.is_empty() {
        return Ok(Vec::new());
    }
    let Some(run) = one(
        db,
        "SELECT agent,parent_turn,workspace_root,max_parallel,state FROM swarm_runs WHERE id=?",
        [swarm_id],
    )?
    else {
        return Ok(Vec::new());
    };
    if run["state"] != "running" {
        return Ok(Vec::new());
    }
    let agent_id = string(&run, "agent").to_owned();
    let parent_turn = string(&run, "parent_turn").to_owned();
    let workspace_root = string(&run, "workspace_root").to_owned();
    let max_parallel = (run["max_parallel"].as_i64().unwrap_or(6).max(1) as usize)
        .clamp(1, store::MAX_WORKERS_PER_SWARM);

    let mut launches = Vec::new();
    transaction(db, || {
        let now_iso = iso(db, now)?;
        for target_name in mentions {
            if target_name == store::COORDINATOR || target_name == sender {
                continue;
            }
            let Some(worker) = one(
                db,
                "SELECT name,state,depth,spawned_by,worker_thread,worker_turn,worktree_path,wake_count,last_post_seq
                 FROM swarm_workers WHERE swarm_id=? AND name=?",
                [swarm_id, target_name.as_str()],
            )?
            else {
                continue;
            };
            let state = string(&worker, "state");
            let wake_count = worker["wake_count"].as_i64().unwrap_or(0);
            if !matches!(state, "done" | "waiting") || wake_count >= MAX_PEER_WAKEUPS {
                continue;
            }
            let mut worker_thread = string(&worker, "worker_thread").to_owned();
            if worker_thread.is_empty() {
                if let Some(prev_turn) = worker["worker_turn"].as_str().filter(|s| !s.is_empty()) {
                    if let Some(row) = one(db, "SELECT thread FROM turns WHERE id=?", [prev_turn])?
                    {
                        worker_thread = string(&row, "thread").to_owned();
                    }
                }
            }
            if worker_thread.is_empty() {
                worker_thread = uuid::Uuid::new_v4().to_string();
                let title = format!("Swarm · {target_name}");
                db.execute(
                    "INSERT INTO threads(id,agent,name,archived,deleted) VALUES(?,?,?,1,0)",
                    params![worker_thread, agent_id, title],
                )?;
                crate::data::project_scope::worker(db, &parent_turn, &worker_thread, &agent_id)?;
            }
            let spawned_by = worker["spawned_by"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(store::COORDINATOR);
            let new_turn = uuid::Uuid::new_v4().to_string();
            let prompt = format!(
                "Swarm board wakeup for @{target_name} — new message #{seq} from @{sender}:\n{text}\n\n\
                 Read recent board context with swarm_read if needed, perform the requested check/edit, and reply to @{sender} (or @{spawned_by}) using swarm_post."
            );
            db.execute(
                "INSERT INTO turns(id,agent,thread,parent,text,attachments,status,created)
                 VALUES(?,?,?,?,'','[]','queued',?)",
                params![new_turn, agent_id, worker_thread, parent_turn, now_iso],
            )?;
            db.execute(
                "UPDATE turns SET text=? WHERE id=?",
                params![prompt, new_turn],
            )?;
            let changed = db.execute(
                "UPDATE swarm_workers
                 SET state='working',worker_turn=?,worker_thread=?,wake_count=wake_count+1,reported=0,updated_at=?
                 WHERE swarm_id=? AND name=? AND state IN ('done','waiting') AND wake_count < ?",
                params![
                    new_turn,
                    worker_thread,
                    now,
                    swarm_id,
                    target_name,
                    MAX_PEER_WAKEUPS
                ],
            )?;
            if changed == 1 {
                launches.push(runner::WorkerLaunch {
                    swarm_id: swarm_id.to_owned(),
                    worker_name: target_name.clone(),
                    worker_turn: new_turn,
                    depth: worker["depth"].as_i64().unwrap_or(1),
                    max_parallel,
                    workspace_root: workspace_root.clone(),
                    worktree_path: string(&worker, "worktree_path").to_owned(),
                    trigger_sender: Some(sender.to_owned()),
                    start_post_seq: worker["last_post_seq"].as_i64().unwrap_or(0),
                });
            }
        }
        Ok(())
    })?;
    Ok(launches)
}

pub(crate) fn launch_workers(state: &AppState, launches: Vec<runner::WorkerLaunch>) {
    for launch in launches {
        runner::spawn_worker(state.clone(), launch);
    }
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
