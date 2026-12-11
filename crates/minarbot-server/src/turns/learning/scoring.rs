use super::*;
use crate::data::{all, error, one, string};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weights {
    pub outcome: i64,
    pub interventions: i64,
    pub efficiency: i64,
    pub quality: i64,
    pub revision: i64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            outcome: 40,
            interventions: 25,
            efficiency: 20,
            quality: 15,
            revision: 1,
        }
    }
}

impl Weights {
    pub fn to_json(self) -> Value {
        json!({
            "outcome": self.outcome,
            "interventions": self.interventions,
            "efficiency": self.efficiency,
            "quality": self.quality,
            "revision": self.revision
        })
    }
}

pub fn load_weights(db: &Connection) -> Result<Weights> {
    let row = one(
        db,
        "SELECT outcome,interventions,efficiency,quality,revision FROM learning_weights WHERE id=1",
        [],
    )?;
    Ok(match row {
        Some(r) => Weights {
            outcome: r["outcome"].as_i64().unwrap_or(40),
            interventions: r["interventions"].as_i64().unwrap_or(25),
            efficiency: r["efficiency"].as_i64().unwrap_or(20),
            quality: r["quality"].as_i64().unwrap_or(15),
            revision: r["revision"].as_i64().unwrap_or(1),
        },
        None => Weights::default(),
    })
}

pub fn save_weights(db: &Connection, body: &Value) -> Result<Weights> {
    let outcome = body["outcome"]
        .as_i64()
        .ok_or_else(|| error(400, "Outcome weight must be an integer between 0 and 100."))?;
    let interventions = body["interventions"].as_i64().ok_or_else(|| {
        error(
            400,
            "Interventions weight must be an integer between 0 and 100.",
        )
    })?;
    let efficiency = body["efficiency"].as_i64().ok_or_else(|| {
        error(
            400,
            "Efficiency weight must be an integer between 0 and 100.",
        )
    })?;
    let quality = body["quality"]
        .as_i64()
        .ok_or_else(|| error(400, "Quality weight must be an integer between 0 and 100."))?;
    if [outcome, interventions, efficiency, quality]
        .iter()
        .any(|w| !(0..=100).contains(w))
        || outcome + interventions + efficiency + quality != 100
    {
        return Err(error(
            400,
            "Scoring weights must be between 0 and 100 and sum to 100.",
        ));
    }
    db.execute(
        "UPDATE learning_weights SET outcome=?,interventions=?,efficiency=?,quality=?,revision=revision+1 WHERE id=1",
        params![outcome, interventions, efficiency, quality],
    )?;
    load_weights(db)
}

fn count_i64(db: &Connection, sql: &str, param: &str) -> Result<i64> {
    Ok(db.query_row(sql, [param], |r| r.get::<_, i64>(0))?)
}

fn turn_tokens(db: &Connection, turn: &str) -> Result<i64> {
    let total: i64 = db.query_row(
        "SELECT coalesce(sum(coalesce(total_tokens, coalesce(input_tokens,0) + coalesce(output_tokens,0))), 0) FROM provider_calls WHERE turn=?",
        [turn],
        |r| r.get(0),
    )?;
    Ok(total)
}

fn agent_median_tokens(db: &Connection, agent: &str, exclude_turn: &str) -> Result<Option<i64>> {
    let turns = all(
        db,
        "SELECT id FROM turns WHERE agent=? AND id<>? AND status IN ('done','failed','cancelled','interrupted') ORDER BY seq DESC LIMIT 20",
        [agent, exclude_turn],
    )?;
    let mut samples = Vec::new();
    for t in turns {
        let tok = turn_tokens(db, string(&t, "id"))?;
        if tok > 0 {
            samples.push(tok);
        }
    }
    if samples.len() < 3 {
        return Ok(None);
    }
    samples.sort_unstable();
    Ok(Some(samples[samples.len() / 2]))
}

pub fn score_turn(db: &Connection, turn_id: &str, now_ms: i64) -> Result<Option<Value>> {
    let Some(turn) = one(
        db,
        "SELECT id,agent,text,reply,status,error,paused,created FROM turns WHERE id=?",
        [turn_id],
    )?
    else {
        return Ok(None);
    };
    let status = string(&turn, "status");
    if !matches!(status, "done" | "failed" | "cancelled" | "interrupted") {
        return Ok(None);
    }
    let agent = string(&turn, "agent");
    let weights = load_weights(db)?;

    // 1. Outcome (0-100)
    let verification = one(
        db,
        "SELECT review,kind FROM turn_verification WHERE turn=?",
        [turn_id],
    )?;
    let artifact_count = count_i64(
        db,
        "SELECT count(*) FROM verification_artifacts WHERE turn=?",
        turn_id,
    )?;
    let verified = artifact_count > 0
        || verification
            .as_ref()
            .and_then(|v| v["review"].as_str())
            .is_some_and(|r| !r.trim().is_empty());
    let feedback: Option<i64> = db
        .query_row(
            "SELECT rating FROM turn_feedback WHERE turn=?",
            [turn_id],
            |r| r.get(0),
        )
        .optional()?;
    let reply_text = turn["reply"].as_str().unwrap_or_default();
    let has_error = turn["error"].as_str().is_some_and(|e| !e.trim().is_empty());

    let mut outcome: i64 = match status {
        "done" => {
            if verified {
                95
            } else {
                85
            }
        }
        "interrupted" => 40,
        "cancelled" => 35,
        _ => 15,
    };
    if status == "done" && reply_text.trim().is_empty() {
        outcome -= 20;
    }
    if has_error {
        outcome -= 10;
    }
    match feedback {
        Some(1) => outcome += 15,
        Some(-1) => outcome -= 35,
        _ => {}
    }
    let outcome = outcome.clamp(0, 100);

    // 2. Interventions (0-100)
    let approvals = count_i64(
        db,
        "SELECT count(*) FROM harness_approvals WHERE turn=?",
        turn_id,
    )?;
    let questions = count_i64(db, "SELECT count(*) FROM questions WHERE turn=?", turn_id)?;
    let corrections = count_i64(
        db,
        "SELECT count(*) FROM dispatch_links WHERE target_turn=? AND mode IN ('steer','restart')",
        turn_id,
    )?;
    let paused = turn["paused"].as_i64().unwrap_or(0) != 0;
    let interventions = (100
        - approvals.saturating_mul(15)
        - questions.saturating_mul(20)
        - corrections.saturating_mul(25)
        - if paused { 15 } else { 0 })
    .clamp(0, 100);

    // 3. Efficiency (0-100)
    let steps = count_i64(
        db,
        "SELECT count(*) FROM turn_step_diagnostics WHERE turn=?",
        turn_id,
    )?;
    let failed_steps = count_i64(
        db,
        "SELECT count(*) FROM turn_step_diagnostics WHERE turn=? AND failed<>0",
        turn_id,
    )?;
    let tool_calls = count_i64(
        db,
        "SELECT count(*) FROM flow_tool_calls WHERE turn=?",
        turn_id,
    )?;
    let failed_tool_calls = count_i64(
        db,
        "SELECT count(*) FROM flow_tool_calls WHERE turn=? AND json_extract(result,'$.status')='error'",
        turn_id,
    )?;
    let total_failures = failed_steps.saturating_add(failed_tool_calls);
    let tokens = turn_tokens(db, turn_id)?;
    let median_tokens = agent_median_tokens(db, agent, turn_id)?;
    let mut efficiency = 100 - total_failures.saturating_mul(12);
    if let Some(med) = median_tokens {
        if tokens > med.saturating_mul(3) {
            efficiency -= 25;
        } else if tokens > med.saturating_mul(2) {
            efficiency -= 15;
        }
    }
    if steps + tool_calls > 24 {
        efficiency -= 15;
    }
    let efficiency = efficiency.clamp(0, 100);

    // 4. Quality (0-100)
    let reply_chars = reply_text.chars().count() as i64;
    let structured = reply_text.contains("\n- ")
        || reply_text.contains("\n1. ")
        || reply_text.contains("```")
        || reply_text.contains("##");
    let mut quality = if status == "done" { 90 } else { 40 };
    if reply_chars > 6000 && !structured {
        quality -= 15;
    } else if status == "done" && reply_chars < 12 {
        quality -= 10;
    }
    if total_failures >= 2 {
        quality -= ((total_failures - 1) * 10).min(30);
    }
    if status == "done" && verified && total_failures == 0 && !has_error {
        quality += 10;
    }
    let quality = quality.clamp(0, 100);

    let total = ((outcome * weights.outcome
        + interventions * weights.interventions
        + efficiency * weights.efficiency
        + quality * weights.quality) as f64
        / 100.0)
        .round() as i64;
    let total = total.clamp(0, 100);

    let breakdown = json!({
        "weights": weights.to_json(),
        "outcome": {
            "score": outcome,
            "weight": weights.outcome,
            "sources": {
                "status": status,
                "verified": verified,
                "artifactCount": artifact_count,
                "hasError": has_error,
                "feedback": feedback.map(|r| if r > 0 { "up" } else { "down" })
            }
        },
        "interventions": {
            "score": interventions,
            "weight": weights.interventions,
            "sources": {
                "approvals": approvals,
                "questions": questions,
                "corrections": corrections,
                "paused": paused
            }
        },
        "efficiency": {
            "score": efficiency,
            "weight": weights.efficiency,
            "sources": {
                "steps": steps,
                "failedSteps": failed_steps,
                "toolCalls": tool_calls,
                "failedToolCalls": failed_tool_calls,
                "tokens": tokens,
                "medianTokens": median_tokens
            }
        },
        "quality": {
            "score": quality,
            "weight": weights.quality,
            "sources": {
                "replyChars": reply_chars,
                "structured": structured,
                "redundantFailures": total_failures.saturating_sub(1).max(0),
                "cleanVerified": status == "done" && verified && total_failures == 0 && !has_error
            }
        }
    });

    db.execute(
        "INSERT INTO run_scores(turn,agent,total,outcome,interventions,efficiency,quality,breakdown_json,created)
         VALUES(?,?,?,?,?,?,?,?,?)
         ON CONFLICT(turn) DO UPDATE SET
           total=excluded.total,
           outcome=excluded.outcome,
           interventions=excluded.interventions,
           efficiency=excluded.efficiency,
           quality=excluded.quality,
           breakdown_json=excluded.breakdown_json",
        params![
            turn_id,
            agent,
            total,
            outcome,
            interventions,
            efficiency,
            quality,
            breakdown.to_string(),
            now_ms
        ],
    )?;

    Ok(Some(json!({
        "turn": turn_id,
        "agent": agent,
        "total": total,
        "outcome": outcome,
        "interventions": interventions,
        "efficiency": efficiency,
        "quality": quality,
        "breakdown": breakdown,
        "created": now_ms
    })))
}

pub fn score_turn_best_effort(state: &AppState, turn_id: &str) {
    if state.auth.is_some() {
        return;
    }
    if let Ok(guard) = state.database.lock() {
        let _ = score_turn(&guard.connection, turn_id, state.config.now());
    }
}

pub fn backfill_agent_scores(db: &Connection, agent: &str, now_ms: i64) -> Result<usize> {
    let missing = all(
        db,
        "SELECT id FROM turns t
         WHERE t.agent=? AND t.status IN ('done','failed','cancelled','interrupted')
           AND NOT EXISTS(SELECT 1 FROM run_scores s WHERE s.turn=t.id)
         ORDER BY t.seq DESC LIMIT 60",
        [agent],
    )?;
    let mut scored = 0;
    for row in missing {
        if score_turn(db, string(&row, "id"), now_ms)?.is_some() {
            scored += 1;
        }
    }
    Ok(scored)
}

pub fn rescore_recent_all(db: &Connection, now_ms: i64) -> Result<()> {
    let rows = all(
        db,
        "SELECT turn FROM run_scores ORDER BY created DESC LIMIT 100",
        [],
    )?;
    for row in rows {
        let _ = score_turn(db, string(&row, "turn"), now_ms)?;
    }
    Ok(())
}
