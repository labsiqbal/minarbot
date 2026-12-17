//! Chief of Staff change-card review, source-machine recording, and remote
//! viewer context.

use super::{
    features, followup, guide_infra, preview, vulp_diagnostics, vulp_prerequisites, vulp_settings,
    Result, ID,
};
use crate::{
    computer::{require_owner_review, token_can_review, Forwarded, ReviewMachine},
    data::{self, all, closed, error, one, string, uuid},
    web::Failure,
    AppState,
};
use axum::{extract::Request, http::Method, response::Response};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub(super) fn initialize(db: &Connection) -> Result<()> {
    let cols = all(db, "PRAGMA table_info(guide_changes)", [])?;
    for (column, kind) in [
        ("outcome", "TEXT"),
        ("reviewed_at", "INTEGER"),
        ("reviewed_by_machine", "TEXT"),
        ("reviewed_by_machine_name", "TEXT"),
        ("continue_after_apply", "INTEGER NOT NULL DEFAULT 0"),
        ("followup_reported", "INTEGER NOT NULL DEFAULT 0"),
        ("followup_turn", "TEXT"),
        ("followup_data", "TEXT"),
    ] {
        if !cols.iter().any(|c| c["name"] == column) {
            db.execute(
                &format!("ALTER TABLE guide_changes ADD COLUMN {column} {kind}"),
                [],
            )?;
        }
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS guide_turn_sources(
            turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
            machine TEXT NOT NULL,
            machine_name TEXT NOT NULL,
            token_id TEXT NOT NULL
        ) STRICT;",
    )?;
    Ok(())
}

/// Records which paired machine submitted a forwarded Chief of Staff turn so
/// the Chief of Staff knows whether the viewer can review cards from there.
pub(crate) fn record_turn_source(db: &Connection, turn_id: &str, peer: &Forwarded) -> Result<()> {
    let Some(machine) = peer.peer_machine(db)? else {
        return Ok(());
    };
    db.execute(
        "INSERT OR IGNORE INTO guide_turn_sources(turn, machine, machine_name, token_id)
         VALUES(?, ?, ?, ?)",
        params![turn_id, machine.id, machine.name, peer.token_id()],
    )?;
    Ok(())
}

fn host_machine_name(db: &Connection) -> String {
    one(
        db,
        "SELECT name FROM environment_identity WHERE singleton=1",
        [],
    )
    .ok()
    .flatten()
    .and_then(|row| {
        row["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
    .unwrap_or_else(|| "this machine".to_owned())
}

/// Per-turn note telling the Chief of Staff when the owner is chatting from
/// another paired machine, and whether cards can be reviewed from there.
pub(crate) fn turn_review_hint(db: &Connection, turn_id: &str, now: i64) -> Result<String> {
    let Some(source) = one(
        db,
        "SELECT machine_name, token_id FROM guide_turn_sources WHERE turn=?",
        [turn_id],
    )?
    else {
        return Ok(String::new());
    };
    let viewer = string(&source, "machine_name");
    let token_id = string(&source, "token_id");
    let host = host_machine_name(db);
    if token_can_review(db, token_id, now)? {
        Ok(format!(
            "\n\nRemote viewer context: The owner is viewing this conversation from their paired machine {viewer}. They can Apply or Cancel proposed change cards directly from {viewer} (except adding a new machine, which must be reviewed on {host})."
        ))
    } else {
        Ok(format!(
            "\n\nRemote viewer context: This conversation is being viewed from {viewer}, which is not paired with an owner code (or owner review access is turned off). Proposed change cards and private-value cards are read-only on {viewer} and show no Apply or Cancel buttons there. Do NOT tell the owner to click Apply or Cancel here; tell them clearly that the change must be reviewed on {host} (or that pairing {viewer} with an owner code in Settings > Machines enables remote review)."
        ))
    }
}

/// Extra tool-result fields attached when a proposed Chief of Staff card
/// cannot be reviewed from the machine that sent the turn.
pub(super) fn proposal_context(
    db: &Connection,
    turn_id: &str,
    tool: &str,
    now: i64,
) -> Result<Option<Value>> {
    let Some(source) = one(
        db,
        "SELECT machine_name, token_id FROM guide_turn_sources WHERE turn=?",
        [turn_id],
    )?
    else {
        return Ok(None);
    };
    let viewer = string(&source, "machine_name");
    let token_id = string(&source, "token_id");
    let host = host_machine_name(db);
    if !token_can_review(db, token_id, now)? {
        return Ok(Some(json!({
            "reviewableHere": false,
            "reviewMachine": host,
            "reviewReason": format!("{viewer} is not paired with an owner code (or owner review access is turned off). Review this change on {host}, or pair {viewer} with an owner code in Settings > Machines."),
        })));
    }
    if tool == "add_guide_machine" {
        return Ok(Some(json!({
            "reviewableHere": false,
            "reviewMachine": host,
            "reviewReason": format!("Adding a new machine issues a pairing token on {host} and must be reviewed on {host}."),
        })));
    }
    Ok(None)
}

pub(super) fn claim(
    state: &AppState,
    db: &Connection,
    id: &str,
    now: i64,
    action: &str,
    change: &Value,
    reviewer: Option<&ReviewMachine>,
) -> Result<(Value, Option<crate::host_prerequisites::RepairGuard>)> {
    let row = one(db, "SELECT * FROM guide_changes WHERE id=?", [id])?
        .ok_or_else(|| error(404, "Proposed change not found."))?;
    let plan = data::json(&row["plan"])?;
    if preview(&plan)? != *change || row["digest"] != crate::db::digest(&plan.to_string()) {
        return Err(error(409, "Proposed change does not match."));
    }
    if row["status"] == "applying" {
        return Err(error(409, "This change is already being applied."));
    }
    if row["status"] != "pending" || row["expires"].as_i64().is_none_or(|exp| exp <= now) {
        return Err(error(409, "This change expired or was already reviewed."));
    }
    let repair_guard = if action == "apply" && plan.get("vulpPrerequisiteOperation").is_some() {
        Some(
            state
                .turns
                .repair_secrets
                .try_start(id)
                .ok_or_else(|| {
                    error(
                        409,
                        "Another prerequisite installation is already running. Wait for it to finish before applying this one.",
                    )
                })?,
        )
    } else {
        None
    };
    let status = if action == "apply" {
        "applying"
    } else {
        "cancelled"
    };
    let machine_id = reviewer.map(|machine| machine.id.as_str());
    let machine_name = reviewer.map(|machine| machine.name.as_str());
    if db.execute(
        "UPDATE guide_changes
         SET status=?, reviewed_at=?, reviewed_by_machine=?, reviewed_by_machine_name=?
         WHERE id=? AND status='pending' AND expires>?",
        params![status, now, machine_id, machine_name, id, now],
    )? != 1
    {
        return Err(error(409, "This change expired or was already reviewed."));
    }
    Ok((plan, repair_guard))
}

pub async fn local(state: &AppState, request: Request) -> Result<Response> {
    let id = request
        .uri()
        .path()
        .trim_start_matches("/api/guide/changes/")
        .to_owned();
    if request.method() != Method::POST || !uuid(&id) || request.uri().query().is_some() {
        return Err(error(400, "Invalid change request."));
    }
    let headers = request.headers();
    let forwarded = request.extensions().get::<Forwarded>().cloned();
    let remote = request
        .extensions()
        .get::<crate::auth::pairing::BrowserAccess>()
        .cloned();
    if headers.contains_key("authorization")
        || !data::origin(state, headers)
        || crate::text_header(headers, "sec-fetch-site") != Some("same-origin")
        || crate::text_header(headers, "content-type").and_then(|v| v.split(';').next())
            != Some("application/json")
    {
        return Err(error(403, "Review changes in Minarbot."));
    }
    let bytes = axum::body::to_bytes(request.into_body(), 64000)
        .await
        .map_err(|_| error(413, "Change request is too large."))?;
    let body = crate::web::parse_json(&bytes).map_err(|_| error(400, "Invalid change request."))?;
    let action = string(&body, "action");
    if !closed(&body, &["action", "change"])
        || !["apply", "cancel"].contains(&action)
        || !body["change"].is_object()
    {
        return Err(error(400, "Invalid change request."));
    }
    let (plan, repair_guard) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let now = state.config.now();
        if data::agents::hidden(&lock.connection, ID)? {
            return Err(error(409, "Restore the guide before reviewing changes."));
        }
        let reviewer = require_owner_review(
            forwarded.as_ref(),
            &lock.connection,
            now,
            "Review this change on the machine running the Chief of Staff.",
        )?;
        let tool_name = string(&body["change"], "tool");
        if reviewer.is_some() && tool_name == "add_guide_machine" {
            return Err(error(
                403,
                "Adding a new machine issues a pairing token and must be reviewed on the machine running the Chief of Staff.",
            ));
        }
        if (guide_infra::WRITES.contains(&tool_name)
            || vulp_prerequisites::WRITES.contains(&tool_name))
            && remote
                .as_ref()
                .map(|access| access.paired(&lock.connection, now))
                .transpose()?
                == Some(false)
        {
            return Err(error(
                403,
                "Pair this browser before reviewing infrastructure changes.",
            ));
        }
        claim(
            state,
            &lock.connection,
            &id,
            now,
            action,
            &body["change"],
            reviewer.as_ref(),
        )?
    };
    if action == "cancel" {
        vulp_prerequisites::cancel(state, &id);
        followup::notify_for_change(state, &id);
        return Ok(crate::json_response(200, json!({"status":"cancelled"})));
    }
    if plan.get("guideOperation").is_some()
        || plan.get("vulpDiagnosticsOperation").is_some()
        || plan.get("vulpPrerequisiteOperation").is_some()
        || plan.get("vulpSettingsOperation").is_some()
    {
        let state = state.clone();
        return crate::supervisor::spawn("guide action", async move {
            let _repair_guard = repair_guard;
            let result = if plan.get("vulpDiagnosticsOperation").is_some() {
                vulp_diagnostics::apply(&state, &plan).await
            } else if plan.get("vulpPrerequisiteOperation").is_some() {
                vulp_prerequisites::apply(&state, &id, &plan).await
            } else if plan.get("vulpSettingsOperation").is_some() {
                vulp_settings::apply(&state, &id, &plan).await
            } else {
                guide_infra::apply(&state, &id, &plan).await
            };
            let status = record_apply(&state, &id, &result)?;
            followup::notify_for_change(&state, &id);
            let mut result = result?;
            result["status"] = json!(status);
            Ok(crate::json_response(200, result))
        })
        .await
        .map_err(|_| Failure::storage())?;
    }
    // An interrupted Apply remains consumed. Existing feature commands keep their own receipts.
    let result = features::api(state, string(&plan, "path"), plan.get("body")).await;
    let status = record_apply(state, &id, &result)?;
    followup::notify_for_change(state, &id);
    Ok(crate::json_response(
        200,
        json!({"status":status,"redirect_url":result?["redirect_url"]}),
    ))
}

fn outcome_text(result: &Result<Value>) -> Option<String> {
    let raw = match result {
        Ok(value) => value["message"].as_str(),
        Err(error) => Some(error.message.as_str()),
    }?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    const MAX_OUTCOME_CHARS: usize = 2000;
    if trimmed.chars().count() <= MAX_OUTCOME_CHARS {
        Some(trimmed.to_owned())
    } else {
        Some(format!(
            "{}…",
            trimmed
                .chars()
                .take(MAX_OUTCOME_CHARS - 1)
                .collect::<String>()
        ))
    }
}

fn redact_text(state: &AppState, db: &Connection, raw: &str) -> String {
    let mut text = features::clean(state, db, &json!(raw))
        .ok()
        .and_then(|cleaned| cleaned.as_str().map(str::to_owned))
        .unwrap_or_else(|| raw.to_owned());
    if let Ok(secrets) = crate::computer::vault::redactions(state, db) {
        for secret in secrets {
            if secret.len() >= 4 {
                text = text.replace(&secret, "[redacted]");
            }
        }
    }
    text
}

pub(super) fn record_apply(
    state: &AppState,
    id: &str,
    result: &Result<Value>,
) -> Result<&'static str> {
    let status = match result {
        Ok(_) => "applied",
        Err(error) if error.status < 500 => "failed",
        Err(_) => "unknown",
    };
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    let outcome = outcome_text(result).map(|text| redact_text(state, &lock.connection, &text));
    let plan = one(
        &lock.connection,
        "SELECT plan FROM guide_changes WHERE id=?",
        [id],
    )?
    .and_then(|row| data::json(&row["plan"]).ok());
    let followup_data = plan
        .as_ref()
        .and_then(|plan| followup::extract_apply_summary(plan, result))
        .and_then(|summary| features::clean(state, &lock.connection, &summary).ok())
        .map(|cleaned| redact_text(state, &lock.connection, &cleaned.to_string()));
    lock.connection.execute(
        "UPDATE guide_changes SET status=?, outcome=?, followup_data=? WHERE id=?",
        params![status, outcome, followup_data, id],
    )?;
    Ok(status)
}
