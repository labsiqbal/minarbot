//! HTTP endpoints for listing, inspecting, and controlling agent-internal swarms
//! (plus virtual delegation-backed swarm views).

use super::{runner, store};
use crate::data::{
    self, all,
    conversations::{clause, owner},
    error, one, string, table,
};
use crate::web::Failure;
use crate::{json_response, AppState};
use axum::{extract::Request, http::Method, response::Response, routing::any, Router};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

type Result<T> = std::result::Result<T, Failure>;

const VIRTUAL_PREFIX: &str = "delegation-";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}/swarms", any(crate::dispatch))
        .route("/api/threads/{id}/swarms", any(crate::dispatch))
        .route("/api/channels/{id}/swarms", any(crate::dispatch))
        .route("/api/swarms/{swarm_id}", any(crate::dispatch))
        .route(
            "/api/swarms/{swarm_id}/workers/{name}/stop",
            any(crate::dispatch),
        )
}

pub fn handles(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').skip(1).collect();
    matches!(
        parts.as_slice(),
        ["api", "agents" | "threads" | "channels", _, "swarms"]
            | ["api", "swarms", _]
            | ["api", "swarms", _, "workers", _, "stop"]
    )
}

pub async fn local(state: &AppState, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    let parts: Vec<_> = path.split('/').skip(1).collect();
    let method = request.method().clone();
    let headers = request.headers().clone();

    if headers.contains_key("authorization")
        || headers.contains_key("origin") && !data::origin(state, &headers)
    {
        return Err(error(
            403,
            "Swarm controls require the local owner in Minarbot.",
        ));
    }

    match parts.as_slice() {
        ["api", kind @ ("agents" | "threads" | "channels"), id, "swarms"] => {
            if method != Method::GET {
                return Err(error(405, "Use GET to list swarms."));
            }
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let value = list_for_scope(&guard.connection, kind, id)?;
            Ok(json_response(200, value))
        }
        ["api", "swarms", swarm_id] => {
            if method != Method::GET {
                return Err(error(405, "Use GET to inspect a swarm."));
            }
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let value = read_swarm_detail(&guard.connection, swarm_id)?;
            Ok(json_response(200, value))
        }
        ["api", "swarms", swarm_id, "workers", name, "stop"] => {
            if method != Method::POST {
                return Err(error(405, "Use POST to stop a swarm worker."));
            }
            if !data::origin(state, &headers) {
                return Err(error(403, "Request must originate from Minarbot."));
            }
            if swarm_id.starts_with(VIRTUAL_PREFIX) {
                return Err(error(
                    400,
                    "Stop is only supported for active subagent swarms.",
                ));
            }
            let bytes = axum::body::to_bytes(request.into_body(), 16 * 1024)
                .await
                .map_err(|_| error(413, "Request is too large."))?;
            let reason = if bytes.is_empty() {
                None
            } else {
                let body: Value =
                    serde_json::from_slice(&bytes).map_err(|_| error(400, "Invalid JSON."))?;
                body.get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            let reason = reason.as_deref().unwrap_or("Stopped by the owner.");
            let stopped = runner::stop_workers(state, swarm_id, name, Some(reason))?;
            Ok(json_response(
                200,
                json!({
                    "ok": true,
                    "swarmId": swarm_id,
                    "stopped": stopped
                }),
            ))
        }
        _ => Err(error(404, "Route not found.")),
    }
}

pub(crate) fn list_for_scope(db: &Connection, kind: &str, id: &str) -> Result<Value> {
    owner(db, kind, id)?;
    let scope_turns = all(
        db,
        &format!(
            "SELECT id,agent,text,reply,status,created,started_at,stopped_at FROM turns WHERE {} ORDER BY seq DESC LIMIT 100",
            clause(kind)
        ),
        [id],
    )?;

    let mut summaries = Vec::new();
    let mut seen_ids = HashSet::new();

    if store::has_swarm_tables(db)? {
        let mut candidate_turns = HashSet::new();
        for t in &scope_turns {
            candidate_turns.insert(string(t, "id").to_owned());
        }
        // Also discover delegated child turns spawned by turns in this scope
        // (e.g. Kira's internal subagent swarm when delegated from Nadia).
        if table(db, "delegation_tasks")? {
            for t in &scope_turns {
                for row in all(
                    db,
                    "SELECT delivery FROM delegation_tasks WHERE creator_turn=?",
                    [string(t, "id")],
                )? {
                    candidate_turns.insert(string(&row, "delivery").to_owned());
                }
            }
        }
        if table(db, "agent_requests")? && table(db, "agent_deliveries")? {
            for t in &scope_turns {
                for row in all(
                    db,
                    "SELECT d.turn FROM agent_requests r JOIN agent_deliveries d ON d.request=r.id WHERE r.turn=?",
                    [string(t, "id")],
                )? {
                    candidate_turns.insert(string(&row, "turn").to_owned());
                }
            }
        }

        let mut real_runs = Vec::new();
        for turn_id in candidate_turns {
            for run in all(
                db,
                "SELECT * FROM swarm_runs WHERE parent_turn=?",
                [turn_id.as_str()],
            )? {
                let sid = string(&run, "id").to_owned();
                if seen_ids.insert(sid) {
                    real_runs.push(run);
                }
            }
        }
        for run in real_runs {
            summaries.push(format_run_summary(db, &run)?);
        }
    }

    // Synthesize virtual delegation swarms for turns in this scope that delegated
    // to teammates without an internal `swarm_runs` row directly on that turn.
    if table(db, "agent_requests")? && table(db, "agent_deliveries")? {
        for turn in &scope_turns {
            let turn_id = string(turn, "id");
            let has_direct_run = store::has_swarm_tables(db)?
                && crate::data::exists(
                    db,
                    "SELECT 1 FROM swarm_runs WHERE parent_turn=?",
                    [turn_id],
                )?;
            if has_direct_run {
                continue;
            }
            let has_delegations = if table(db, "delegation_tasks")? {
                crate::data::exists(
                    db,
                    "SELECT 1 FROM delegation_tasks WHERE creator_turn=?",
                    [turn_id],
                )?
            } else {
                false
            };
            let is_swarm = super::tools::is_swarm_prompt(string(turn, "text"));
            if !has_delegations && !is_swarm {
                continue;
            }
            if let Some(detail) = synthesize_delegation_detail(db, turn_id)? {
                let sid = string(&detail["swarm"], "id").to_owned();
                if seen_ids.insert(sid) {
                    summaries.push(detail["swarm"].clone());
                }
            }
        }
    }

    summaries.sort_by(|a, b| {
        let a_ts = a["updatedAt"].as_i64().unwrap_or(0);
        let b_ts = b["updatedAt"].as_i64().unwrap_or(0);
        b_ts.cmp(&a_ts)
    });

    let active_id = summaries
        .iter()
        .find(|s| s["state"] == "running")
        .or_else(|| summaries.first())
        .and_then(|s| s["id"].as_str())
        .map(str::to_owned);

    Ok(json!({
        "swarms": summaries,
        "activeSwarmId": active_id
    }))
}

pub(crate) fn read_swarm_detail(db: &Connection, swarm_id: &str) -> Result<Value> {
    if let Some(turn_id) = swarm_id.strip_prefix(VIRTUAL_PREFIX) {
        return synthesize_delegation_detail(db, turn_id)?
            .ok_or_else(|| error(404, "Swarm run not found."));
    }
    if !store::has_swarm_tables(db)? {
        return Err(error(404, "Swarm run not found."));
    }
    let run = one(db, "SELECT * FROM swarm_runs WHERE id=?", [swarm_id])?
        .ok_or_else(|| error(404, "Swarm run not found."))?;
    let summary = format_run_summary(db, &run)?;
    let workers = store::list_workers(db, swarm_id)?;
    let events = store::read_events(db, swarm_id, 0, 500)?;
    Ok(json!({
        "swarm": summary,
        "workers": workers,
        "events": events
    }))
}

fn format_run_summary(db: &Connection, run: &Value) -> Result<Value> {
    let swarm_id = string(run, "id");
    let agent_id = string(run, "agent");
    let agent_name = if table(db, "agents")? {
        one(db, "SELECT name FROM agents WHERE id=?", [agent_id])?
            .map(|r| string(&r, "name").to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| agent_id.to_owned())
    } else {
        agent_id.to_owned()
    };
    let worker_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=?",
        [swarm_id],
        |r| r.get(0),
    )?;
    let active_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND state='working'",
        [swarm_id],
        |r| r.get(0),
    )?;
    let event_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_events WHERE swarm_id=?",
        [swarm_id],
        |r| r.get(0),
    )?;
    let harness_summary = one(
        db,
        "SELECT provider_instance,runtime,model,effort FROM swarm_workers WHERE swarm_id=? ORDER BY created_at LIMIT 1",
        [swarm_id],
    )?;
    Ok(json!({
        "id": swarm_id,
        "parentTurn": run["parent_turn"],
        "title": run["title"],
        "goal": run["goal"],
        "agent": agent_id,
        "agentName": agent_name,
        "workspaceRoot": run["workspace_root"],
        "state": run["state"],
        "workerCount": worker_count,
        "activeCount": active_count,
        "eventCount": event_count,
        "maxParallel": run["max_parallel"],
        "providerInstance": harness_summary.as_ref().map(|r| r["provider_instance"].clone()).unwrap_or_else(|| json!("")),
        "runtime": harness_summary.as_ref().map(|r| r["runtime"].clone()).unwrap_or_else(|| json!("")),
        "model": harness_summary.as_ref().map(|r| r["model"].clone()).unwrap_or_else(|| json!("")),
        "effort": harness_summary.as_ref().map(|r| r["effort"].clone()).unwrap_or_else(|| json!("")),
        "createdAt": run["created_at"],
        "updatedAt": run["updated_at"]
    }))
}

fn iso_to_epoch_ms(db: &Connection, iso_str: Option<&str>) -> i64 {
    let Some(raw) = iso_str.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    db.query_row(
        "SELECT CAST((julianday(?) - 2440587.5) * 86400000 AS INTEGER)",
        [raw],
        |row| row.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
    .unwrap_or(0)
}

fn slugify(name: &str, fallback_index: usize) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() || matches!(trimmed, "coordinator" | "all") {
        format!("worker-{fallback_index}")
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn synthesize_delegation_detail(db: &Connection, turn_id: &str) -> Result<Option<Value>> {
    if !table(db, "turns")? || !table(db, "agent_requests")? || !table(db, "agent_deliveries")? {
        return Ok(None);
    }
    let Some(turn) = one(
        db,
        "SELECT id,agent,thread,channel,text,reply,status,created,started_at,stopped_at FROM turns WHERE id=?",
        [turn_id],
    )?
    else {
        return Ok(None);
    };
    let deliveries = all(
        db,
        "SELECT t.id,t.agent,t.text,t.reply,t.status,t.error,t.created,t.started_at,t.stopped_at,
                a.name AS agent_name,coalesce(a.role,'') AS role,coalesce(a.model,'') AS model,
                coalesce(a.provider_instance,'') AS provider_instance,
                coalesce(a.model_options,'{}') AS model_options
         FROM agent_requests r
         JOIN agent_deliveries d ON d.request=r.id
         JOIN turns t ON t.id=d.turn
         JOIN agents a ON a.id=t.agent
         WHERE r.turn=?
         ORDER BY r.rowid ASC, t.seq ASC",
        [turn_id],
    )?;
    if deliveries.is_empty() {
        return Ok(None);
    }
    let lead_agent = string(&turn, "agent");
    let lead_name = one(db, "SELECT name FROM agents WHERE id=?", [lead_agent])?
        .map(|r| string(&r, "name").to_owned())
        .unwrap_or_else(|| lead_agent.to_owned());

    let raw_goal = crate::turns::step_summary::clean_task_text(
        string(&turn, "text")
            .trim_start()
            .strip_prefix("/swarm")
            .map(str::trim)
            .unwrap_or_else(|| string(&turn, "text")),
    );
    let goal = if raw_goal.is_empty() {
        "Delegated team run".to_owned()
    } else {
        raw_goal.chars().take(400).collect()
    };
    let title: String = goal.chars().take(72).collect();

    let created_at = iso_to_epoch_ms(db, turn["created"].as_str());
    let mut updated_at = iso_to_epoch_ms(
        db,
        turn["stopped_at"]
            .as_str()
            .or_else(|| turn["started_at"].as_str())
            .or_else(|| turn["created"].as_str()),
    )
    .max(created_at);

    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let mut workers = Vec::with_capacity(deliveries.len());
    let mut raw_events: Vec<(i64, usize, Value)> = Vec::new();
    let mut active_count: i64 = 0;
    let (mut done_count, mut failed_count, mut blocked_count, mut stopped_count) = (0, 0, 0, 0);

    for (idx, row) in deliveries.iter().enumerate() {
        let base_slug = slugify(string(row, "agent_name"), idx + 1);
        let count = slug_counts.entry(base_slug.clone()).or_insert(0);
        *count += 1;
        let slug = if *count == 1 {
            base_slug
        } else {
            format!("{base_slug}-{count}")
        };
        let child_id = string(row, "id");
        let child_status = string(row, "status");
        let reply_text = string(row, "reply");
        let worker_state = match child_status {
            "done" if store::is_blocked_report(reply_text) => {
                blocked_count += 1;
                "blocked"
            }
            "done" => {
                done_count += 1;
                "done"
            }
            "failed" => {
                failed_count += 1;
                "failed"
            }
            "cancelled" | "interrupted" => {
                stopped_count += 1;
                "stopped"
            }
            _ => {
                active_count += 1;
                "working"
            }
        };
        let w_created = iso_to_epoch_ms(db, row["created"].as_str()).max(created_at);
        let w_updated = iso_to_epoch_ms(
            db,
            row["stopped_at"]
                .as_str()
                .or_else(|| row["started_at"].as_str())
                .or_else(|| row["created"].as_str()),
        )
        .max(w_created);
        updated_at = updated_at.max(w_updated);

        let brief = crate::turns::step_summary::clean_task_text(string(row, "text"));
        let files =
            crate::data::history::swarm::collect_delivery_files(db, child_id, reply_text, None)
                .unwrap_or_default();
        let provider_instance = string(row, "provider_instance");
        let runtime = if !provider_instance.is_empty() && table(db, "provider_instances")? {
            one(
                db,
                "SELECT kind FROM provider_instances WHERE id=?",
                [provider_instance],
            )?
            .map(|r| string(&r, "kind").to_owned())
            .unwrap_or_default()
        } else {
            String::new()
        };
        let opts: Value =
            serde_json::from_str(string(row, "model_options")).unwrap_or_else(|_| json!({}));
        let effort = crate::data::agents::swarm::extract_effort(&opts);

        raw_events.push((
            w_created,
            idx * 2,
            json!({
                "sender": store::COORDINATOR,
                "kind": "assign",
                "text": format!("@{slug} {}", truncate_chars(&brief, 360)),
                "mentions": [slug],
                "broadcast": false,
                "files": [],
                "createdAt": w_created
            }),
        ));

        if worker_state == "done" || worker_state == "blocked" {
            let summary = truncate_chars(reply_text.trim(), 600);
            let kind = if worker_state == "blocked" {
                "blocked"
            } else {
                "done"
            };
            let fallback = if worker_state == "blocked" {
                "Task blocked."
            } else {
                "Completed task."
            };
            raw_events.push((
                w_updated.max(w_created + 1),
                idx * 2 + 1,
                json!({
                    "sender": slug,
                    "kind": kind,
                    "text": format!("@coordinator [{kind}] {}", if summary.is_empty() { fallback } else { &summary }),
                    "mentions": [store::COORDINATOR],
                    "broadcast": false,
                    "files": files,
                    "createdAt": w_updated.max(w_created + 1)
                }),
            ));
        } else if worker_state == "failed" || worker_state == "stopped" {
            let err = string(row, "error");
            let tag = if worker_state == "failed" {
                "failed"
            } else {
                "stopped"
            };
            raw_events.push((
                w_updated.max(w_created + 1),
                idx * 2 + 1,
                json!({
                    "sender": slug,
                    "kind": tag,
                    "text": format!("@coordinator [{tag}] {}", if err.is_empty() { "Task did not finish." } else { err }),
                    "mentions": [store::COORDINATOR],
                    "broadcast": false,
                    "files": files,
                    "createdAt": w_updated.max(w_created + 1)
                }),
            ));
        }

        workers.push(json!({
            "name": slug,
            "role": row["role"],
            "brief": brief,
            "providerInstance": provider_instance,
            "runtime": runtime,
            "model": row["model"],
            "effort": effort,
            "isolation": "shared",
            "branchName": "",
            "readOnly": false,
            "spawnedBy": store::COORDINATOR,
            "depth": 1,
            "wakeCount": 0,
            "state": worker_state,
            "lastReadSeq": 0,
            "lastPostSeq": 0,
            "files": files,
            "error": row["error"].as_str().unwrap_or(""),
            "createdAt": w_created,
            "updatedAt": w_updated
        }));
    }

    if turn["status"] == "done" {
        let parent_reply = string(&turn, "reply");
        let parent_files =
            crate::data::history::swarm::collect_delivery_files(db, turn_id, parent_reply, None)
                .unwrap_or_default();
        let done_ts = updated_at + 1;
        raw_events.push((
            done_ts,
            usize::MAX,
            json!({
                "sender": store::COORDINATOR,
                "kind": "done",
                "text": format!("@all [done] {}", truncate_chars(parent_reply.trim(), 500)),
                "mentions": [],
                "broadcast": true,
                "files": parent_files,
                "createdAt": done_ts
            }),
        ));
    }

    raw_events.sort_by_key(|(ts, ord, _)| (*ts, *ord));
    let mut events = Vec::with_capacity(raw_events.len());
    let mut last_post: HashMap<String, i64> = HashMap::new();
    for (index, (_, _, mut event)) in raw_events.into_iter().enumerate() {
        let seq = (index + 1) as i64;
        event["seq"] = json!(seq);
        let sender = string(&event, "sender").to_owned();
        last_post.insert(sender, seq);
        events.push(event);
    }
    let head = events.len() as i64;
    for worker in &mut workers {
        let name = string(worker, "name").to_owned();
        worker["lastReadSeq"] = json!(head);
        worker["lastPostSeq"] = json!(last_post.get(&name).copied().unwrap_or(0));
    }

    let run_state = if active_count > 0 || matches!(string(&turn, "status"), "queued" | "running") {
        "running"
    } else if turn["status"] == "failed" {
        "failed"
    } else if turn["status"] == "cancelled" {
        "stopped"
    } else {
        store::aggregate_run_state(done_count, failed_count, blocked_count, stopped_count)
    };

    Ok(Some(json!({
        "swarm": {
            "id": format!("{VIRTUAL_PREFIX}{turn_id}"),
            "parentTurn": turn_id,
            "title": title,
            "goal": goal,
            "agent": lead_agent,
            "agentName": lead_name,
            "workspaceRoot": "",
            "state": run_state,
            "workerCount": workers.len(),
            "activeCount": active_count,
            "eventCount": events.len(),
            "maxParallel": workers.len().clamp(1, 20),
            "providerInstance": workers.first().map(|w| w["providerInstance"].clone()).unwrap_or_else(|| json!("")),
            "runtime": workers.first().map(|w| w["runtime"].clone()).unwrap_or_else(|| json!("")),
            "model": workers.first().map(|w| w["model"].clone()).unwrap_or_else(|| json!("")),
            "effort": workers.first().map(|w| w["effort"].clone()).unwrap_or_else(|| json!("")),
            "createdAt": created_at,
            "updatedAt": updated_at
        },
        "workers": workers,
        "events": events
    })))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = single.chars().take(keep).collect();
    format!("{prefix}…")
}
