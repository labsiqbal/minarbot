use super::*;
use crate::harness::FallbackOverride;

pub(super) const BACKGROUND_UNAVAILABLE: &str =
    "Antigravity agents need a Codex or Claude Code provider for this check.";

fn is_retryable_failure(err: &Failure) -> bool {
    if !matches!(
        err.status,
        401 | 403 | 404 | 408 | 429 | 500 | 502 | 503 | 504
    ) {
        return false;
    }
    if matches!(err.code, "spend_limit" | "hub_meter_denied") {
        return false;
    }
    let msg = err.message.to_ascii_lowercase();
    ![
        "timed out",
        "timeout",
        "malformed",
        "invalid json",
        "error decoding",
        "stream interrupted",
        "stream failed",
        "incomplete",
        "no complete text",
        "stopped before completion",
        "exceeded",
        "private completion attempted",
        "goal judge attempted",
        "requires a host workspace",
        "cancelled",
        "stopped",
        "paused",
        "uncertain",
        "error sending request",
        "connection closed",
        "returned 400",
        "http 400",
    ]
    .iter()
    .any(|needle| msg.contains(needle))
}

fn has_turn_side_effects(db: &Connection, turn: &str) -> Result<bool> {
    for (tbl, col) in [
        ("flow_tool_calls", "turn"),
        ("generated_files", "turn"),
        ("harness_steps", "turn"),
        ("composio_calls", "turn"),
        ("harness_approvals", "turn"),
        ("agent_requests", "turn"),
        ("turn_waits", "turn"),
        ("workspace_git_operations", "turn"),
        ("delegation_tasks", "creator_turn"),
        ("coordination", "turn"),
        ("questions", "turn"),
    ] {
        if data::table(db, tbl)?
            && exists(
                db,
                &format!("SELECT 1 FROM {tbl} WHERE {col}=? LIMIT 1"),
                [turn],
            )?
        {
            return Ok(true);
        }
    }
    if data::table(db, "provider_streams")?
        && data::table(db, "provider_calls")?
        && exists(
            db,
            "SELECT 1 FROM provider_streams ps JOIN provider_calls pc ON pc.seq=ps.call WHERE pc.turn=? AND ps.text<>'' LIMIT 1",
            [turn],
        )?
    {
        return Ok(true);
    }
    Ok(false)
}

fn active_fallback_override(state: &AppState, turn: &str) -> Result<Option<FallbackOverride>> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let Some((provider_instance, model)) = data::agents::fallback::active_turn(db, turn)? else {
        return Ok(None);
    };
    let Some(turn_row) = one(db, "SELECT agent FROM turns WHERE id=?", [turn])? else {
        return Ok(None);
    };
    let cfg = data::agents::fallback::get(db, string(&turn_row, "agent"))?;
    Ok(Some(FallbackOverride {
        provider_instance,
        model,
        model_options: cfg.model_options,
    }))
}

fn can_fallback_and_load(
    state: &AppState,
    turn: &str,
    model: &str,
    primary_err: &Failure,
) -> Result<Option<FallbackOverride>> {
    if !is_retryable_failure(primary_err) {
        return Ok(None);
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    if crate::swarm::is_worker_turn(db, turn)? {
        return Ok(None);
    }
    if crate::automation::model(db, turn)?.is_some() {
        return Ok(None);
    }
    let Some(turn_row) = one(db, "SELECT * FROM turns WHERE id=?", [turn])? else {
        return Ok(None);
    };
    if turn_row["status"] != "running" || turn_row["paused"] != 0 {
        return Ok(None);
    }
    if data::agents::fallback::active_turn(db, turn)?.is_some() {
        return Ok(None);
    }
    if has_turn_side_effects(db, turn)? {
        return Ok(None);
    }
    let agent_id = string(&turn_row, "agent");
    let profile = data::agents::read(db, agent_id)?;
    let cfg = data::agents::fallback::get(db, agent_id)?;
    let primary_instance = string(&profile, "provider_instance");
    if cfg.provider_instance.is_empty() && cfg.model.is_empty() {
        return Ok(None);
    }
    let backup_instance = if cfg.provider_instance.is_empty() {
        primary_instance.to_owned()
    } else {
        cfg.provider_instance
    };
    if backup_instance.is_empty() {
        return Ok(None);
    }
    if (backup_instance.as_str(), cfg.model.as_str()) == (primary_instance, model) {
        return Ok(None);
    }
    super::dispatch::forget_session(db, &turn_row)?;
    data::agents::fallback::record_turn(db, turn, &backup_instance, &cfg.model)?;
    Ok(Some(FallbackOverride {
        provider_instance: backup_instance,
        model: cfg.model,
        model_options: cfg.model_options,
    }))
}

fn primary_provider_instance(state: &AppState, turn: &str) -> Option<String> {
    let guard = state.database.lock().ok()?;
    let db = &guard.connection;
    let turn_row = one(db, "SELECT agent FROM turns WHERE id=?", [turn]).ok()??;
    let profile = data::agents::read(db, string(&turn_row, "agent")).ok()?;
    let id = string(&profile, "provider_instance").trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn record_provider_auth_outcome(instance_id: Option<&str>, result: &Result<Option<String>>) {
    let Some(id) = instance_id.filter(|id| !id.is_empty()) else {
        return;
    };
    match result {
        Ok(Some(_)) => data::provider_instances::clear_auth_expired(id),
        Err(err) if data::provider_instances::is_auth_failure(err) => {
            data::provider_instances::mark_auth_expired(id, &err.message);
        }
        _ => {}
    }
}

/// Run every model request through its configured provider-instance CLI and
/// return the answer text. The harness runs tools itself, inside the call.
pub async fn call(
    state: &AppState,
    turn: &str,
    model: &str,
    messages: &[Value],
    phase: &str,
) -> Result<String> {
    let messages = with_awareness(state, turn, messages)?;
    if let Some(ov) = active_fallback_override(state, turn)? {
        let ov_model = ov.model.clone();
        let ov_instance = ov.provider_instance.clone();
        let result = crate::harness::run_with_override(
            state,
            turn,
            &ov_model,
            &messages,
            phase,
            false,
            Some(ov),
        )
        .await;
        record_provider_auth_outcome(Some(&ov_instance), &result);
        return result?.ok_or_else(Failure::storage);
    }
    let primary_instance = primary_provider_instance(state, turn);
    let primary_result = crate::harness::run(state, turn, model, &messages, phase, false).await;
    record_provider_auth_outcome(primary_instance.as_deref(), &primary_result);
    match primary_result {
        Ok(Some(text)) => Ok(text),
        Ok(None) => Err(Failure::storage()),
        Err(primary_err) if phase == "answer" => {
            let Some(ov) = can_fallback_and_load(state, turn, model, &primary_err)? else {
                return Err(primary_err);
            };
            let ov_model = ov.model.clone();
            let ov_instance = ov.provider_instance.clone();
            let fallback_result = crate::harness::run_with_override(
                state,
                turn,
                &ov_model,
                &messages,
                phase,
                false,
                Some(ov),
            )
            .await;
            record_provider_auth_outcome(Some(&ov_instance), &fallback_result);
            fallback_result?.ok_or_else(Failure::storage)
        }
        Err(err) => Err(err),
    }
}

/// Minarbot's background work uses a throwaway session with tools disabled.
pub(super) async fn background(
    state: &AppState,
    turn: &str,
    model: &str,
    messages: &[Value],
    phase: &str,
) -> Result<Option<String>> {
    crate::harness::run(state, turn, model, messages, phase, true).await
}

/// Answer turns that may message teammates get the team roster
/// (`messaging::awareness`) as its own system message just before the
/// request: teammates' status changes between messages, so it stays out of
/// the system message a saved session holds, and a session gets it again
/// only when it changed.
fn with_awareness(state: &AppState, turn: &str, messages: &[Value]) -> Result<Vec<Value>> {
    let mut messages = messages.to_vec();
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let Some(row) = one(db, "SELECT * FROM turns WHERE id=?", [turn])? else {
        return Ok(messages);
    };
    if super::profile::setup(db, &row)? || !super::messaging::allowed(db, turn)? {
        return Ok(messages);
    }
    if messages.first().is_some_and(|m| m["role"] == "system") {
        let request = format!("turn:{turn}");
        let at = messages
            .iter()
            .position(|m| m["key"] == request.as_str())
            .unwrap_or(1);
        messages.insert(
            at,
            json!({"role":"system","content":super::messaging::awareness(db, &row)?}),
        );
    }
    Ok(messages)
}
