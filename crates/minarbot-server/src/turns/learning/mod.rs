pub(crate) mod loop_runner;
pub(crate) mod scoring;
mod skills;

use crate::{
    data::{all, error, one, string, transaction, uuid},
    web::Failure,
    AppState,
};
use axum::{extract::Request, http::Method, response::Response, routing::any, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Failure>;

pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/turns/{id}/feedback", any(crate::dispatch))
        .route("/api/learning/weights", any(crate::dispatch))
        .route("/api/agents/{id}/learning", any(crate::dispatch))
        .route("/api/agents/{id}/learning/run", any(crate::dispatch))
        .route("/api/learning/proposals/{id}/approve", any(crate::dispatch))
        .route("/api/learning/proposals/{id}/reject", any(crate::dispatch))
        .route("/api/learning/proposals/{id}/revert", any(crate::dispatch))
}

pub fn handles(path: &str, method: &Method) -> bool {
    let p: Vec<_> = path.split('/').skip(1).collect();
    matches!(p.as_slice(), ["api", "turns", _, "feedback"] if matches!(*method, Method::GET | Method::POST))
        || matches!(p.as_slice(), ["api", "learning", "weights"] if matches!(*method, Method::GET | Method::POST))
        || matches!(p.as_slice(), ["api", "agents", _, "learning"] if *method == Method::GET)
        || matches!(p.as_slice(), ["api", "agents", _, "learning", "run"] if *method == Method::POST)
        || matches!(
            p.as_slice(),
            ["api", "learning", "proposals", _, "approve" | "reject" | "revert"] if *method == Method::POST
        )
}

pub async fn local(state: &AppState, request: Request) -> Result<Response> {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let p: Vec<_> = path.split('/').skip(1).collect();
    let body: Value = if method == Method::POST {
        let bytes = axum::body::to_bytes(request.into_body(), 256 * 1024)
            .await
            .map_err(|_| error(400, "Invalid JSON body."))?;
        if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).map_err(|_| error(400, "Invalid JSON body."))?
        }
    } else {
        json!({})
    };

    let now_ms = state.config.now();
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;

    let response = match (method, p.as_slice()) {
        (Method::GET, ["api", "turns", turn_id, "feedback"]) => {
            if !uuid(turn_id) {
                return Err(error(400, "Invalid turn id."));
            }
            let fb = one(
                db,
                "SELECT rating,note,updated FROM turn_feedback WHERE turn=?",
                [turn_id],
            )?;
            let score = one(
                db,
                "SELECT total,outcome,interventions,efficiency,quality,breakdown_json,created FROM run_scores WHERE turn=?",
                [turn_id],
            )?;
            json!({
                "turn": turn_id,
                "rating": fb.as_ref().and_then(|r| r["rating"].as_i64()),
                "note": fb.as_ref().and_then(|r| r["note"].as_str()).unwrap_or(""),
                "score": score.map(|s| json!({
                    "total": s["total"],
                    "outcome": s["outcome"],
                    "interventions": s["interventions"],
                    "efficiency": s["efficiency"],
                    "quality": s["quality"],
                    "breakdown": serde_json::from_str::<Value>(string(&s, "breakdown_json")).unwrap_or_else(|_| json!({})),
                    "created": s["created"]
                }))
            })
        }
        (Method::POST, ["api", "turns", turn_id, "feedback"]) => {
            if !uuid(turn_id) {
                return Err(error(400, "Invalid turn id."));
            }
            let rating = body["rating"]
                .as_i64()
                .filter(|r| *r == 1 || *r == -1)
                .ok_or_else(|| error(400, "Rating must be 1 (thumbs up) or -1 (thumbs down)."))?;
            let note = body["note"]
                .as_str()
                .unwrap_or("")
                .trim()
                .chars()
                .take(500)
                .collect::<String>();
            transaction(db, || {
                if one(db, "SELECT id FROM turns WHERE id=?", [turn_id])?.is_none() {
                    return Err(error(404, "Turn not found."));
                }
                db.execute(
                    "INSERT INTO turn_feedback(turn,rating,note,updated) VALUES(?,?,?,?)
                     ON CONFLICT(turn) DO UPDATE SET rating=excluded.rating, note=excluded.note, updated=excluded.updated",
                    params![turn_id, rating, note, now_ms],
                )?;
                let score = scoring::score_turn(db, turn_id, now_ms)?;
                Ok(json!({
                    "turn": turn_id,
                    "rating": rating,
                    "note": note,
                    "score": score
                }))
            })?
        }
        (Method::GET, ["api", "learning", "weights"]) => scoring::load_weights(db)?.to_json(),
        (Method::POST, ["api", "learning", "weights"]) => transaction(db, || {
            let weights = scoring::save_weights(db, &body)?;
            scoring::rescore_recent_all(db, now_ms)?;
            Ok(weights.to_json())
        })?,
        (Method::GET, ["api", "agents", agent_id, "learning"]) => {
            if !uuid(agent_id) {
                return Err(error(400, "Invalid agent id."));
            }
            agent_snapshot(db, agent_id, now_ms)?
        }
        (Method::POST, ["api", "agents", agent_id, "learning", "run"]) => {
            if !uuid(agent_id) {
                return Err(error(400, "Invalid agent id."));
            }
            transaction(db, || {
                let run = loop_runner::run_for_agent(db, agent_id, now_ms)?;
                let snapshot = agent_snapshot(db, agent_id, now_ms)?;
                Ok(json!({ "run": run, "snapshot": snapshot }))
            })?
        }
        (Method::POST, ["api", "learning", "proposals", id, "approve"]) => {
            transaction(db, || loop_runner::approve_proposal(db, id, now_ms))?
        }
        (Method::POST, ["api", "learning", "proposals", id, "reject"]) => {
            transaction(db, || loop_runner::reject_proposal(db, id, now_ms))?
        }
        (Method::POST, ["api", "learning", "proposals", id, "revert"]) => {
            transaction(db, || loop_runner::revert_proposal(db, id, now_ms))?
        }
        _ => return Err(error(404, "Not found.")),
    };

    Ok(crate::json_response(200, response))
}

pub fn agent_snapshot(db: &Connection, agent_id: &str, now_ms: i64) -> Result<Value> {
    let agent = one(db, "SELECT id,name FROM agents WHERE id=?", [agent_id])?
        .ok_or_else(|| error(404, "Agent not found."))?;
    let _ = scoring::backfill_agent_scores(db, agent_id, now_ms)?;
    let weights = scoring::load_weights(db)?;
    let avg = loop_runner::agent_average_score(db, agent_id)?;
    let last_run: Option<i64> = db
        .query_row(
            "SELECT last_run_at FROM learning_runs WHERE agent=?",
            [agent_id],
            |r| r.get(0),
        )
        .optional()?;

    let score_rows = all(
        db,
        "SELECT s.turn,s.total,s.outcome,s.interventions,s.efficiency,s.quality,s.breakdown_json,s.created,
                t.text AS prompt,t.status AS turn_status,f.rating AS feedback
         FROM run_scores s
         JOIN turns t ON t.id=s.turn
         LEFT JOIN turn_feedback f ON f.turn=s.turn
         WHERE s.agent=?
         ORDER BY s.created DESC, t.seq DESC
         LIMIT 40",
        [agent_id],
    )?;
    let scores: Vec<Value> = score_rows
        .into_iter()
        .map(|row| {
            let prompt: String = string(&row, "prompt").chars().take(120).collect();
            json!({
                "turn": row["turn"],
                "prompt": prompt,
                "status": row["turn_status"],
                "total": row["total"],
                "outcome": row["outcome"],
                "interventions": row["interventions"],
                "efficiency": row["efficiency"],
                "quality": row["quality"],
                "feedback": row["feedback"],
                "breakdown": serde_json::from_str::<Value>(string(&row, "breakdown_json")).unwrap_or_else(|_| json!({})),
                "created": row["created"]
            })
        })
        .collect();

    let proposal_rows = all(
        db,
        "SELECT * FROM skill_proposals WHERE agent=? ORDER BY CASE status WHEN 'pending' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END, created DESC LIMIT 40",
        [agent_id],
    )?;
    let mut proposals = Vec::with_capacity(proposal_rows.len());
    for row in &proposal_rows {
        proposals.push(loop_runner::proposal_comparison(db, row, now_ms)?);
    }

    Ok(json!({
        "agent": { "id": agent["id"], "name": agent["name"] },
        "weights": weights.to_json(),
        "averageScore": avg,
        "scoredCount": scores.len(),
        "minPatternRuns": loop_runner::MIN_PATTERN_RUNS,
        "lastRunAt": last_run,
        "scores": scores,
        "proposals": proposals
    }))
}

pub fn tool_specs() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "function": {
            "name": "propose_skill_change",
            "description": "Propose creating or updating a versioned skill or instruction improvement for owner approval. Proposals are never applied automatically.",
            "parameters": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["new_skill", "update_skill", "instruction_diff"] },
                    "skill_id": { "type": "string", "description": "Existing skill id when updating a skill." },
                    "title": { "type": "string", "description": "Short skill or proposal title." },
                    "description": { "type": "string", "description": "Why this change helps, citing observed run patterns." },
                    "content": { "type": "string", "description": "Full proposed skill markdown or updated instructions." }
                },
                "required": ["kind", "title", "description", "content"],
                "additionalProperties": false
            }
        }
    })]
}

pub fn is_tool(name: &str) -> bool {
    name == "propose_skill_change"
}

pub fn run_tool(state: &AppState, turn: &Value, args: &Value) -> Result<Value> {
    let kind = args["kind"]
        .as_str()
        .filter(|k| matches!(*k, "new_skill" | "update_skill" | "instruction_diff"))
        .ok_or_else(|| error(400, "Invalid proposal kind."))?;
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error(400, "Proposal title is required."))?;
    let description = args["description"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error(400, "Proposal description is required."))?;
    let content = args["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error(400, "Proposal content is required."))?;
    let skill_id = args["skill_id"].as_str().filter(|s| !s.trim().is_empty());
    let agent = string(turn, "agent");
    let turn_id = string(turn, "id").to_owned();
    let now_ms = state.config.now();

    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let diff = format!(
        "--- current\n+++ proposed ({title})\n{}",
        content
            .lines()
            .map(|l| format!("+{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let proposal = transaction(db, || {
        loop_runner::create_proposal(
            db,
            agent,
            kind,
            skill_id,
            title,
            description,
            content,
            &diff,
            &[turn_id],
            "agent_tool",
            now_ms,
        )
    })?;
    Ok(json!({
        "status": "pending_approval",
        "message": "Skill proposal submitted for owner approval. Nothing was applied automatically.",
        "proposal": proposal
    }))
}

#[cfg(test)]
mod tests;
