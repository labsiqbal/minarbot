use super::scoring;
use super::*;
use crate::data::{all, error, exists, one, string};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub const MIN_PATTERN_RUNS: usize = 3;
pub const DAILY_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
pub const COMPARISON_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;

fn unified_diff(old_label: &str, new_label: &str, old_text: &str, new_text: &str) -> String {
    let mut out = format!("--- {old_label}\n+++ {new_label}\n");
    for line in old_text.lines() {
        if !new_text.lines().any(|n| n == line) {
            out.push_str(&format!("-{line}\n"));
        }
    }
    for line in new_text.lines() {
        if !old_text.lines().any(|o| o == line) {
            out.push_str(&format!("+{line}\n"));
        }
    }
    out
}

fn proposal_exists(db: &Connection, agent: &str, title: &str) -> Result<bool> {
    exists(
        db,
        "SELECT 1 FROM skill_proposals WHERE agent=? AND title=? AND status IN ('pending','approved')",
        [agent, title],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn create_proposal(
    db: &Connection,
    agent: &str,
    kind: &str,
    skill_id: Option<&str>,
    title: &str,
    description: &str,
    proposed_content: &str,
    diff_preview: &str,
    evidence_turns: &[String],
    source: &str,
    now_ms: i64,
) -> Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    let evidence_json = json!(evidence_turns).to_string();
    let count = evidence_turns.len().max(1) as i64;
    db.execute(
        "INSERT INTO skill_proposals(id,agent,kind,skill_id,title,description,proposed_content,diff_preview,evidence_turns,pattern_count,source,status,created)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,'pending',?)",
        params![
            id,
            agent,
            kind,
            skill_id,
            title,
            description,
            proposed_content,
            diff_preview,
            evidence_json,
            count,
            source,
            now_ms
        ],
    )?;
    Ok(json!({
        "id": id,
        "agent": agent,
        "kind": kind,
        "skillId": skill_id,
        "title": title,
        "description": description,
        "proposedContent": proposed_content,
        "diffPreview": diff_preview,
        "evidenceTurns": evidence_turns,
        "patternCount": count,
        "source": source,
        "status": "pending",
        "created": now_ms
    }))
}

pub fn run_for_agent(db: &Connection, agent: &str, now_ms: i64) -> Result<Value> {
    let agent_row = one(
        db,
        "SELECT id,name,instructions FROM agents WHERE id=?",
        [agent],
    )?
    .ok_or_else(|| error(404, "Agent not found."))?;
    let _ = scoring::backfill_agent_scores(db, agent, now_ms)?;

    let scores = all(
        db,
        "SELECT turn,total,outcome,interventions,efficiency,quality,breakdown_json,created
         FROM run_scores WHERE agent=? ORDER BY created DESC LIMIT 30",
        [agent],
    )?;
    let scored_count = scores.len();
    let mut created_ids: Vec<String> = Vec::new();

    if scored_count >= MIN_PATTERN_RUNS {
        let mut failure_turns = Vec::new();
        let mut intervention_turns = Vec::new();
        let mut verified_win_turns = Vec::new();

        for row in &scores {
            let turn = string(row, "turn").to_owned();
            let parsed: Value =
                serde_json::from_str(string(row, "breakdown_json")).unwrap_or_else(|_| json!({}));
            let failed_steps = parsed["efficiency"]["sources"]["failedSteps"]
                .as_i64()
                .unwrap_or(0);
            let failed_tools = parsed["efficiency"]["sources"]["failedToolCalls"]
                .as_i64()
                .unwrap_or(0);
            if failed_steps + failed_tools > 0 {
                failure_turns.push(turn.clone());
            }
            let interventions_score = row["interventions"].as_i64().unwrap_or(100);
            let feedback_down = parsed["outcome"]["sources"]["feedback"].as_str() == Some("down");
            if interventions_score < 75 || feedback_down {
                intervention_turns.push(turn.clone());
            }
            let total = row["total"].as_i64().unwrap_or(0);
            let clean_verified = parsed["quality"]["sources"]["cleanVerified"]
                .as_bool()
                .unwrap_or(false);
            if total >= 85 && clean_verified {
                verified_win_turns.push(turn);
            }
        }

        if failure_turns.len() >= MIN_PATTERN_RUNS {
            let title = "Pre-flight Check & Command Recovery";
            if !proposal_exists(db, agent, title)? {
                let description = format!(
                    "Detected repeated command/tool failures across {} recent runs. Adds a pre-flight check before executing commands.",
                    failure_turns.len()
                );
                let content = "## Pre-flight Check & Command Recovery\n\n1. Inspect file paths, dependencies, and current workspace state before running build or test commands.\n2. When a command fails once, read the full error message and fix the root cause instead of retrying the same command.\n3. Verify the fix with the smallest targeted check before reporting completion.";
                let diff = unified_diff("/dev/null", "skills/preflight-recovery.md", "", content);
                let p = create_proposal(
                    db,
                    agent,
                    "new_skill",
                    None,
                    title,
                    &description,
                    content,
                    &diff,
                    &failure_turns[..failure_turns.len().min(8)],
                    "learning_loop",
                    now_ms,
                )?;
                created_ids.push(string(&p, "id").to_owned());
            }
        }

        if intervention_turns.len() >= MIN_PATTERN_RUNS {
            let title = "Clarify Assumptions & Confirm High-Impact Steps";
            if !proposal_exists(db, agent, title)? {
                let current_instructions = string(&agent_row, "instructions");
                let addition = "\n\n## Learned Guardrail\nBefore taking actions that require approvals or user corrections, state your plan in one short sentence and confirm any ambiguous targets up front.";
                let proposed = format!("{}{}", current_instructions.trim_end(), addition);
                let diff = unified_diff(
                    "agent/instructions (current)",
                    "agent/instructions (proposed)",
                    current_instructions,
                    &proposed,
                );
                let description = format!(
                    "Detected {} recent runs with elevated user interventions, corrections, or negative feedback.",
                    intervention_turns.len()
                );
                let p = create_proposal(
                    db,
                    agent,
                    "instruction_diff",
                    None,
                    title,
                    &description,
                    &proposed,
                    &diff,
                    &intervention_turns[..intervention_turns.len().min(8)],
                    "learning_loop",
                    now_ms,
                )?;
                created_ids.push(string(&p, "id").to_owned());
            }
        }

        if verified_win_turns.len() >= MIN_PATTERN_RUNS {
            let title = "Verified Delivery Playbook";
            if !proposal_exists(db, agent, title)? {
                let description = format!(
                    "Captured repeatable verification workflow observed across {} high-scoring verified runs.",
                    verified_win_turns.len()
                );
                let content = "## Verified Delivery Playbook\n\n1. Confirm the target requirement and workspace scope up front.\n2. Execute changes incrementally and run a concrete verification check before summarizing.\n3. Report the exact outcome, files changed, and verification evidence concisely.";
                let diff = unified_diff("/dev/null", "skills/verified-delivery.md", "", content);
                let p = create_proposal(
                    db,
                    agent,
                    "new_skill",
                    None,
                    title,
                    &description,
                    content,
                    &diff,
                    &verified_win_turns[..verified_win_turns.len().min(8)],
                    "learning_loop",
                    now_ms,
                )?;
                created_ids.push(string(&p, "id").to_owned());
            }
        }
    }

    db.execute(
        "INSERT INTO learning_runs(agent,last_run_at,scored_count,proposals_created)
         VALUES(?,?,?,?)
         ON CONFLICT(agent) DO UPDATE SET
           last_run_at=excluded.last_run_at,
           scored_count=excluded.scored_count,
           proposals_created=excluded.proposals_created",
        params![agent, now_ms, scored_count as i64, created_ids.len() as i64],
    )?;

    Ok(json!({
        "agent": agent,
        "scoredCount": scored_count,
        "proposalsCreated": created_ids.len(),
        "proposalIds": created_ids,
        "lastRunAt": now_ms,
        "note": if scored_count < MIN_PATTERN_RUNS {
            format!("Need at least {MIN_PATTERN_RUNS} completed runs before proposing changes.")
        } else if created_ids.is_empty() {
            "No new recurring patterns found beyond existing proposals.".to_owned()
        } else {
            format!("Created {} proposal(s) awaiting owner approval.", created_ids.len())
        }
    }))
}

pub fn maintain_daily(state: &AppState, db: &Connection) -> Result<()> {
    if state.auth.is_some() || state.config.harness.test_mode {
        return Ok(());
    }
    let now_ms = state.config.now();
    let cutoff = now_ms - DAILY_INTERVAL_MS;
    let due_agents = all(
        db,
        "SELECT a.id FROM agents a
         LEFT JOIN learning_runs lr ON lr.agent=a.id
         WHERE (lr.last_run_at IS NULL OR lr.last_run_at <= ?)
           AND (SELECT count(*) FROM turns t WHERE t.agent=a.id AND t.status IN ('done','failed','cancelled','interrupted')) >= ?",
        params![cutoff, MIN_PATTERN_RUNS as i64],
    )?;
    for row in due_agents {
        let _ = run_for_agent(db, string(&row, "id"), now_ms);
    }
    Ok(())
}

pub fn agent_average_score(db: &Connection, agent: &str) -> Result<Option<i64>> {
    let avg: Option<f64> = db.query_row(
        "SELECT avg(total) FROM run_scores WHERE agent=?",
        [agent],
        |r| r.get(0),
    )?;
    Ok(avg.map(|v| v.round() as i64))
}

pub fn approve_proposal(db: &Connection, id: &str, now_ms: i64) -> Result<Value> {
    let row = one(db, "SELECT * FROM skill_proposals WHERE id=?", [id])?
        .ok_or_else(|| error(404, "Proposal not found."))?;
    if string(&row, "status") != "pending" {
        return Err(error(409, "Only pending proposals can be approved."));
    }
    let agent = string(&row, "agent");
    let kind = string(&row, "kind");
    let title = string(&row, "title");
    let description = string(&row, "description");
    let content = string(&row, "proposed_content");
    let baseline = agent_average_score(db, agent)?;

    let mut applied_skill_id: Option<String> = None;
    let mut applied_revision: Option<i64> = None;
    let mut previous_instructions: Option<String> = None;

    match kind {
        "new_skill" | "update_skill" => {
            let sid = row["skill_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let current_rev = one(db, "SELECT revision FROM skills WHERE id=?", [&sid])?
                .and_then(|r| r["revision"].as_i64())
                .unwrap_or(0);
            let saved = crate::files::skills::save_skill(
                db,
                &sid,
                &json!({
                    "id": sid,
                    "revision": current_rev,
                    "name": title.chars().take(80).collect::<String>(),
                    "description": description.chars().take(1024).collect::<String>(),
                    "content": content.chars().take(16000).collect::<String>()
                }),
            )?;
            let new_rev = saved["revision"].as_i64().unwrap_or(1);
            let install_rev = one(
                db,
                "SELECT revision FROM agent_skills WHERE agent=? AND skill=?",
                [agent, &sid],
            )?
            .and_then(|r| r["revision"].as_i64())
            .unwrap_or(0);
            let _ = crate::files::skills::install_skill(
                db,
                agent,
                &sid,
                &json!({
                    "id": sid,
                    "revision": install_rev,
                    "version": new_rev,
                    "enabled": true
                }),
            )?;
            applied_skill_id = Some(sid);
            applied_revision = Some(new_rev);
        }
        "instruction_diff" => {
            let agent_row = one(db, "SELECT instructions FROM agents WHERE id=?", [agent])?
                .ok_or_else(|| error(404, "Agent not found."))?;
            previous_instructions = Some(string(&agent_row, "instructions").to_owned());
            db.execute(
                "UPDATE agents SET instructions=?,revision=revision+1 WHERE id=?",
                params![content, agent],
            )?;
        }
        _ => return Err(error(400, "Unknown proposal kind.")),
    }

    db.execute(
        "UPDATE skill_proposals
         SET status='approved', baseline_score=?, applied_skill_id=?, applied_revision=?, previous_instructions=?, resolved_at=?
         WHERE id=?",
        params![
            baseline,
            applied_skill_id,
            applied_revision,
            previous_instructions,
            now_ms,
            id
        ],
    )?;

    Ok(json!({
        "id": id,
        "status": "approved",
        "baselineScore": baseline,
        "appliedSkillId": applied_skill_id,
        "appliedRevision": applied_revision,
        "resolvedAt": now_ms
    }))
}

pub fn reject_proposal(db: &Connection, id: &str, now_ms: i64) -> Result<Value> {
    let row = one(db, "SELECT status FROM skill_proposals WHERE id=?", [id])?
        .ok_or_else(|| error(404, "Proposal not found."))?;
    if string(&row, "status") != "pending" {
        return Err(error(409, "Only pending proposals can be rejected."));
    }
    db.execute(
        "UPDATE skill_proposals SET status='rejected', resolved_at=? WHERE id=?",
        params![now_ms, id],
    )?;
    Ok(json!({ "id": id, "status": "rejected", "resolvedAt": now_ms }))
}

pub fn revert_proposal(db: &Connection, id: &str, now_ms: i64) -> Result<Value> {
    let row = one(db, "SELECT * FROM skill_proposals WHERE id=?", [id])?
        .ok_or_else(|| error(404, "Proposal not found."))?;
    if string(&row, "status") != "approved" {
        return Err(error(409, "Only approved proposals can be reverted."));
    }
    let agent = string(&row, "agent");
    if let Some(sid) = row["applied_skill_id"].as_str().filter(|s| !s.is_empty()) {
        let applied_rev = row["applied_revision"].as_i64().unwrap_or(1);
        if let Some(inst) = one(
            db,
            "SELECT revision FROM agent_skills WHERE agent=? AND skill=?",
            [agent, sid],
        )? {
            let install_rev = inst["revision"].as_i64().unwrap_or(1);
            if applied_rev > 1 {
                let _ = crate::files::skills::install_skill(
                    db,
                    agent,
                    sid,
                    &json!({
                        "id": sid,
                        "revision": install_rev,
                        "version": applied_rev - 1,
                        "enabled": true
                    }),
                );
            } else {
                let _ = crate::files::skills::install_skill(
                    db,
                    agent,
                    sid,
                    &json!({
                        "id": sid,
                        "revision": install_rev,
                        "version": applied_rev,
                        "enabled": false,
                        "remove": true
                    }),
                );
            }
        }
    }
    if let Some(prev) = row["previous_instructions"].as_str() {
        db.execute(
            "UPDATE agents SET instructions=?,revision=revision+1 WHERE id=?",
            params![prev, agent],
        )?;
    }
    db.execute(
        "UPDATE skill_proposals SET status='reverted', resolved_at=? WHERE id=?",
        params![now_ms, id],
    )?;
    Ok(json!({ "id": id, "status": "reverted", "resolvedAt": now_ms }))
}

pub fn proposal_comparison(db: &Connection, row: &Value, now_ms: i64) -> Result<Value> {
    let status = string(row, "status");
    let baseline = row["baseline_score"].as_i64();
    let resolved_at = row["resolved_at"].as_i64();
    let mut after_score: Option<i64> = None;
    let mut after_count: i64 = 0;
    let mut delta: Option<i64> = None;
    let mut recommend_revert = false;
    let mut window_days: i64 = 0;

    if status == "approved" {
        if let Some(applied_at) = resolved_at {
            let window_end = applied_at.saturating_add(COMPARISON_WINDOW_MS);
            window_days = ((now_ms.saturating_sub(applied_at)) / DAILY_INTERVAL_MS).max(0);
            let (cnt, avg): (i64, Option<f64>) = db.query_row(
                "SELECT count(*), avg(total) FROM run_scores WHERE agent=? AND created>? AND created<=?",
                params![string(row, "agent"), applied_at, window_end],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            after_count = cnt;
            after_score = avg.map(|v| v.round() as i64);
            if let (Some(b), Some(a)) = (baseline, after_score) {
                let d = a - b;
                delta = Some(d);
                if after_count >= 1 && d < 0 {
                    recommend_revert = true;
                }
            }
        }
    }

    let evidence: Value =
        serde_json::from_str(string(row, "evidence_turns")).unwrap_or_else(|_| json!([]));

    Ok(json!({
        "id": row["id"],
        "agent": row["agent"],
        "kind": row["kind"],
        "skillId": row["skill_id"],
        "title": row["title"],
        "description": row["description"],
        "proposedContent": row["proposed_content"],
        "diffPreview": row["diff_preview"],
        "evidenceTurns": evidence,
        "patternCount": row["pattern_count"],
        "source": row["source"],
        "status": status,
        "baselineScore": baseline,
        "afterScore": after_score,
        "afterCount": after_count,
        "delta": delta,
        "windowDays": window_days,
        "recommendRevert": recommend_revert,
        "appliedSkillId": row["applied_skill_id"],
        "appliedRevision": row["applied_revision"],
        "created": row["created"],
        "resolvedAt": resolved_at
    }))
}
