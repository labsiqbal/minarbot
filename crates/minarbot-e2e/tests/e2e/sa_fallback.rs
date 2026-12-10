//! Model fallback handling: opt-in per-agent backup provider/model,
//! bounded pre-effect switching, durability across restart, and zero replay
//! after tool effects, partial output, cancellation, or uncertainty.

use crate::sa_support::{lock, RawAction, RawProvider, Shared};
use minarbot_testkit::{prelude::*, server::Gateway, Server};
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Default)]
struct Upstream {
    mode: &'static str,
    calls: Vec<(String, &'static str)>,
}

fn completion(body: Value) -> RawAction {
    RawAction::Reply((
        200,
        vec![("content-type".into(), "application/json".into())],
        body.to_string().into_bytes(),
    ))
}

fn reject(status: u16) -> RawAction {
    RawAction::Reply((status, vec![], b"private upstream detail".to_vec()))
}

fn has_backup(agent: &Value, model: &str) -> bool {
    agent["backupModel"] == model
        && agent["backup_model"] == model
        && !agent["backupProviderInstance"]
            .as_str()
            .unwrap_or("")
            .is_empty()
}

fn no_backup(agent: &Value) -> bool {
    agent["backupModel"].as_str().is_none_or(str::is_empty)
        && agent["backup_model"].as_str().is_none_or(str::is_empty)
        && agent["backupProviderInstance"]
            .as_str()
            .is_none_or(str::is_empty)
}

async fn settle(app: &Server, path: &str, id: &str) -> Result<Value> {
    app.wait_row(path, id, |row| {
        ["done", "failed", "cancelled"].contains(&row["status"].as_str().unwrap_or(""))
    })
    .await
}

fn models(state: &Shared<Upstream>, from: usize) -> Result<Vec<String>> {
    Ok(lock(state)?
        .calls
        .iter()
        .skip(from)
        .map(|(model, _)| model.clone())
        .collect())
}

#[tokio::test]
async fn backup_model_is_opt_in_bounded_durable_and_never_replays_after_activity_or_uncertainty(
) -> Result<()> {
    let state: Shared<Upstream> = Shared::default();
    lock(&state)?.mode = "success";
    let hold = Arc::new(Notify::new());
    let (script, held) = (state.clone(), hold.clone());
    let provider = RawProvider::start_async(Arc::new(move |request| {
        let (script, held) = (script.clone(), held.clone());
        Box::pin(async move {
            let body = request.json();
            let model = body["model"].as_str().unwrap_or_default().to_owned();
            let mode = {
                let Ok(mut state) = script.lock() else {
                    return reject(500);
                };
                let mode = state.mode;
                state.calls.push((model.clone(), mode));
                mode
            };
            let last_is_tool = body["messages"]
                .as_array()
                .and_then(|m| m.last())
                .is_some_and(|m| m["role"] == "tool");
            let tool = |name: &str, args: Value| {
                completion(json!({"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [
                    {"id": new_id(), "type": "function", "function": {"name": name, "arguments": args.to_string()}}]}}]}))
            };
            match mode {
                "after-tool" if last_is_tool => reject(503),
                "after-tool" => tool("create_text_file", json!({"name": "saved.txt", "text": "Saved once"})),
                "malformed" => RawAction::Reply((200, vec![("content-type".into(), "application/json".into())], b"{".to_vec())),
                "disconnect" => RawAction::Lose,
                "hold" => {
                    held.notified().await;
                    reject(503)
                }
                "forbidden" if model == "primary" => reject(403),
                "double-failure" => reject(503),
                _ if model == "primary" => reject(if mode == "rate-limit" { 429 } else { 503 }),
                "backup-tools" if !last_is_tool => tool("read_history", json!({})),
                _ => completion(json!({"choices": [{"finish_reason": "stop", "message": {"content": format!("Answer from {model}")}}],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}})),
            }
        })
    }))
    .await?;
    let root = TestRoot::new()?;
    let options = ServerConfig::new().gateway(Gateway::new(provider.base_url()));
    let mut app = root.start(options).await?;
    let create = json!({"id": new_id(), "name": "Fallback", "model": "primary", "backupModel": "backup",
        "instructions": "Test", "runtime": "api"});
    let agent = app.post("/api/agents", create.clone()).await?;
    ensure!(
        has_backup(&agent, "backup"),
        "backup model missing: {agent}"
    );
    ensure!(
        app.post("/api/agents", create.clone()).await?["id"] == agent["id"],
        "create replay"
    );
    let agent_id = agent["id"].as_str().unwrap_or_default().to_owned();
    let path = format!("/api/agents/{agent_id}/turns");

    let mut success_turn_id = String::new();
    for scenario in [
        "success",
        "rate-limit",
        "forbidden",
        "backup-tools",
        "double-failure",
        "malformed",
        "disconnect",
        "after-tool",
    ] {
        lock(&state)?.mode = scenario;
        let start = lock(&state)?.calls.len();
        let id = new_id();
        if scenario == "success" {
            success_turn_id = id.clone();
        }
        let body = json!({"id": id, "text": scenario});
        app.post(&path, body.clone()).await?;
        let row = settle(&app, &path, &id).await?;
        let switched = matches!(
            scenario,
            "success" | "rate-limit" | "forbidden" | "backup-tools"
        );
        let expected_status = if switched { "done" } else { "failed" };
        ensure!(row["status"] == expected_status, "{scenario}: {row}");
        let expected: &[&str] = match scenario {
            "backup-tools" => &["primary", "backup", "backup"],
            "success" | "rate-limit" | "forbidden" | "double-failure" => &["primary", "backup"],
            "after-tool" => &["primary", "primary"],
            _ => &["primary"],
        };
        let used = models(&state, start)?;
        ensure!(used == expected, "{scenario} models: {used:?}");
        if switched {
            ensure!(
                row["answer_model"] == "backup",
                "{scenario} answer_model: {row}"
            );
            ensure!(
                row["activity"]["fallback_model"] == "backup",
                "{scenario} fallback_model: {row}"
            );
        } else {
            ensure!(
                row["answer_model"] != "backup",
                "{scenario} unexpectedly answered via backup: {row}"
            );
        }
        if scenario == "double-failure" {
            ensure!(
                row["activity"]["fallback_model"] == "backup",
                "double-failure fallback_model: {row}"
            );
        }
        if scenario == "after-tool" {
            ensure!(
                row["generatedFiles"].as_array().map(Vec::len) == Some(1),
                "after-tool files: {row}"
            );
        }
        app.post(&path, body).await?;
        ensure!(
            lock(&state)?.calls.len() == start + used.len(),
            "{scenario} replay called the model"
        );
        let usage = app.get("/api/usage").await?;
        let rows: Vec<Value> = usage["calls"]
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .filter(|call| call["turn"] == id.as_str())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        ensure!(!rows.is_empty(), "{scenario} usage rows missing");
        ensure!(
            !json!(rows).to_string().contains("private upstream detail"),
            "{scenario} usage leaked the upstream detail"
        );
        ensure!(
            !row.to_string().contains("private upstream detail"),
            "{scenario} turn leaked the upstream detail"
        );
    }

    app.restart().await?;
    let agents = app.get("/api/agents").await?;
    ensure!(
        agents["agents"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == agent_id.as_str()))
            .is_some_and(|row| has_backup(row, "backup")),
        "backup model lost after restart: {agents}"
    );
    let persisted = app
        .row(&path, &success_turn_id)
        .await?
        .ok_or("success turn missing after restart")?;
    ensure!(
        persisted["answer_model"] == "backup"
            && persisted["activity"]["fallback_model"] == "backup",
        "fallback receipt lost after restart: {persisted}"
    );

    lock(&state)?.mode = "success";
    let channel = app
        .post(
            "/api/channels",
            json!({"id": new_id(), "name": "Room", "instructions": "Test", "members": [agent_id], "lead": agent_id}),
        )
        .await?;
    let thread = app
        .post(
            &format!("/api/agents/{agent_id}/threads"),
            json!({"id": new_id(), "name": "Side"}),
        )
        .await?;
    for scope in [
        format!(
            "/api/channels/{}/turns",
            channel["id"].as_str().unwrap_or_default()
        ),
        format!(
            "/api/threads/{}/turns",
            thread["id"].as_str().unwrap_or_default()
        ),
    ] {
        let id = new_id();
        let start = lock(&state)?.calls.len();
        let mut body = json!({"id": id, "text": "Scoped fallback"});
        if scope.contains("channels") {
            body["recipient"] = json!(agent_id);
        }
        app.post(&scope, body).await?;
        let row = settle(&app, &scope, &id).await?;
        ensure!(row["status"] == "done", "{scope} turn: {row}");
        let used = models(&state, start)?;
        ensure!(used == ["primary", "backup"], "{scope} models: {used:?}");
        ensure!(
            row["answer_model"] == "backup" && row["activity"]["fallback_model"] == "backup",
            "{scope} attribution: {row}"
        );
        ensure!(
            app.row(&path, &id).await?.is_none(),
            "{scope} turn in main history"
        );
    }

    let graph = json!({"entry": "choose", "maxSteps": 4, "nodes": [
        {"id": "choose", "kind": "condition", "operator": "model", "model": "primary", "value": "Accept?", "yes": "end", "no": "end"},
        {"id": "end", "kind": "output"}]});
    let workflow = app
        .post(
            &format!("/api/agents/{agent_id}/workflows"),
            json!({"id": new_id(), "revision": 0, "name": "Explicit model", "graph": graph}),
        )
        .await?;
    let start = lock(&state)?.calls.len();
    let run = app
        .post(
            &format!(
                "/api/workflows/{}/run",
                workflow["id"].as_str().unwrap_or_default()
            ),
            json!({"id": new_id(), "revision": 1, "input": "Test"}),
        )
        .await?;
    let current = app
        .wait_get(
            &format!(
                "/api/workflow-runs/{}",
                run["id"].as_str().unwrap_or_default()
            ),
            |run| run["status"] == "failed",
        )
        .await?;
    ensure!(current["status"] == "failed", "workflow: {current}");
    ensure!(
        models(&state, start)? == ["primary"],
        "workflow models: {:?}",
        models(&state, start)?
    );

    lock(&state)?.mode = "hold";
    let cancelled = new_id();
    let start = lock(&state)?.calls.len();
    app.post(&path, json!({"id": cancelled, "text": "Cancel active"}))
        .await?;
    until("held model call", || async {
        Ok((lock(&state)?.calls.len() > start).then_some(()))
    })
    .await?;
    app.post(
        &format!("{path}/{cancelled}/cancel"),
        json!({"id": new_id()}),
    )
    .await?;
    ensure!(
        settle(&app, &path, &cancelled).await?["status"] == "cancelled",
        "cancel"
    );
    ensure!(lock(&state)?.calls.len() == start + 1, "cancel replayed");
    hold.notify_waiters();

    // Resuming a turn that already recorded a tool effect must not switch to backup.
    lock(&state)?.mode = "after-tool";
    let after_tool_turn = new_id();
    app.post(
        &path,
        json!({"id": after_tool_turn, "text": "After tool resume"}),
    )
    .await?;
    let failed_after_tool = settle(&app, &path, &after_tool_turn).await?;
    ensure!(failed_after_tool["status"] == "failed", "after-tool setup");
    app.restart().await?;
    lock(&state)?.mode = "success";
    let start = lock(&state)?.calls.len();
    app.post(
        &format!("{path}/{after_tool_turn}/resume"),
        json!({"id": new_id(), "revision": failed_after_tool["revision"], "acknowledgeUncertain": true}),
    )
    .await?;
    let resumed = settle(&app, &path, &after_tool_turn).await?;
    ensure!(
        resumed["status"] == "failed",
        "resumed after-tool: {resumed}"
    );
    ensure!(
        models(&state, start)? == ["primary"],
        "resumed after-tool models: {:?}",
        models(&state, start)?
    );
    ensure!(
        resumed["generatedFiles"].as_array().map(Vec::len) == Some(1),
        "resumed after-tool duplicated files: {resumed}"
    );

    let template = app.get(&format!("/api/agents/{agent_id}/template")).await?;
    ensure!(
        template["backupModel"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "template exports a backup model: {template}"
    );

    let current = app.get("/api/agents").await?["agents"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["id"] == agent_id.as_str())
                .cloned()
        })
        .ok_or("agent missing")?;
    let edit = json!({"id": new_id(), "revision": current["revision"], "name": current["name"], "model": current["model"],
        "instructions": current["instructions"], "backupModel": ""});
    let edited = app
        .post(&format!("/api/agents/{agent_id}/edit"), edit.clone())
        .await?;
    ensure!(no_backup(&edited), "edited: {edited}");
    ensure!(
        app.post(&format!("/api/agents/{agent_id}/edit"), edit)
            .await?
            == edited,
        "edit replay"
    );
    let disabled = new_id();
    let before = lock(&state)?.calls.len();
    app.post(&path, json!({"id": disabled, "text": "No fallback"}))
        .await?;
    ensure!(
        settle(&app, &path, &disabled).await?["status"] == "failed",
        "no fallback turn"
    );
    ensure!(lock(&state)?.calls.len() == before + 1, "no fallback calls");
    Ok(())
}

#[tokio::test]
async fn cross_instance_fallback_and_partial_stream_guard() -> Result<()> {
    let primary_mode: Shared<&'static str> = Arc::new(std::sync::Mutex::new("503"));
    let primary_calls: Shared<Vec<String>> = Shared::default();
    let (p_mode, p_calls) = (primary_mode.clone(), primary_calls.clone());
    let primary = RawProvider::start_async(Arc::new(move |request| {
        let (p_mode, p_calls) = (p_mode.clone(), p_calls.clone());
        Box::pin(async move {
            let body = request.json();
            let model = body["model"].as_str().unwrap_or_default().to_owned();
            let mode = {
                if let Ok(mut calls) = p_calls.lock() {
                    calls.push(model);
                }
                p_mode.lock().map(|m| *m).unwrap_or("503")
            };
            match mode {
                "truncated" => RawAction::Reply((
                    200,
                    vec![("content-type".into(), "text/event-stream".into())],
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"Partial\"}}]}\n\ndata: {\"error\":{\"message\":\"truncated\"}}\n\n".to_vec(),
                )),
                "429" => reject(429),
                _ => reject(503),
            }
        })
    }))
    .await?;

    let backup_calls: Shared<Vec<Value>> = Shared::default();
    let b_calls = backup_calls.clone();
    let backup = RawProvider::start_async(Arc::new(move |request| {
        let b_calls = b_calls.clone();
        Box::pin(async move {
            let body = request.json();
            if request.path.ends_with("/models") {
                return completion(json!({"data": [{"id": "backup-2"}]}));
            }
            if !request.path.ends_with("/chat/completions") {
                return RawAction::Reply((404, vec![], Vec::new()));
            }
            if let Ok(mut calls) = b_calls.lock() {
                calls.push(body.clone());
            }
            completion(json!({
                "choices": [{"finish_reason": "stop", "message": {"content": "Answered by backup-2"}}],
                "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}
            }))
        })
    }))
    .await?;

    let root = TestRoot::new()?;
    let gateway = Gateway {
        stream: Some(true),
        ..Gateway::new(primary.base_url())
    };
    let app = root.start(ServerConfig::new().gateway(gateway)).await?;

    let instance_2 = app
        .post(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "instance-2",
                "kind": "openai-compatible",
                "displayName": "Backup OpenAI",
                "environment": [
                    {"name": "OPENAI_BASE_URL", "value": backup.base_url(), "secret": false},
                    {"name": "OPENAI_STREAM", "value": "false", "secret": false}
                ]
            }),
        )
        .await?;
    ensure!(instance_2["id"] == "instance-2", "instance-2: {instance_2}");

    let agent = app
        .post(
            "/api/agents",
            json!({
                "id": new_id(),
                "name": "Cross-instance",
                "providerInstance": "codex-test-gateway",
                "model": "primary-1",
                "backupProviderInstance": "instance-2",
                "backupModel": "backup-2",
                "backupModelOptions": {"reasoningEffort": "high"},
                "instructions": "Test cross-instance fallback"
            }),
        )
        .await?;
    ensure!(
        agent["backupProviderInstance"] == "instance-2"
            && agent["backupModel"] == "backup-2"
            && agent["backup_model"] == "backup-2"
            && agent["backupModelOptions"]["reasoningEffort"] == "high",
        "cross-instance agent profile: {agent}"
    );
    let agent_id = agent["id"].as_str().ok_or("agent id")?;
    let path = format!("/api/agents/{agent_id}/turns");

    for mode in ["503", "429"] {
        *lock(&primary_mode)? = mode;
        let before_backup = lock(&backup_calls)?.len();
        let id = new_id();
        app.post(&path, json!({"id": id, "text": format!("Cross {mode}")}))
            .await?;
        let row = settle(&app, &path, &id).await?;
        ensure!(row["status"] == "done", "cross {mode}: {row}");
        ensure!(
            row["answer_model"] == "backup-2" && row["activity"]["fallback_model"] == "backup-2",
            "cross {mode} attribution: {row}"
        );
        let calls = lock(&backup_calls)?;
        ensure!(
            calls.len() == before_backup + 1,
            "cross {mode} backup count"
        );
        ensure!(calls[before_backup]["model"] == "backup-2", "backup model");
        ensure!(
            calls[before_backup]["reasoning_effort"] == "high",
            "backup model options not applied: {}",
            calls[before_backup]
        );
    }

    // Partial streamed output must block fallback so truncated text is not replayed.
    *lock(&primary_mode)? = "truncated";
    let before_backup = lock(&backup_calls)?.len();
    let trunc_id = new_id();
    app.post(&path, json!({"id": trunc_id, "text": "Truncated stream"}))
        .await?;
    let trunc = settle(&app, &path, &trunc_id).await?;
    ensure!(trunc["status"] == "failed", "truncated: {trunc}");
    ensure!(
        lock(&backup_calls)?.len() == before_backup,
        "truncated stream unexpectedly fell back"
    );

    // Disabled backup provider instance returns clean failure without calling upstream.
    app.post(
        "/api/provider-instances/instance-2/edit",
        json!({
            "id": new_id(),
            "instanceId": "instance-2",
            "kind": "openai-compatible",
            "displayName": "Backup OpenAI",
            "enabled": false,
            "revision": instance_2["revision"]
        }),
    )
    .await?;
    *lock(&primary_mode)? = "503";
    let disabled_id = new_id();
    app.post(&path, json!({"id": disabled_id, "text": "Disabled backup"}))
        .await?;
    let disabled = settle(&app, &path, &disabled_id).await?;
    ensure!(
        disabled["status"] == "failed",
        "disabled backup: {disabled}"
    );
    ensure!(
        disabled["error"]
            .as_str()
            .is_some_and(|e| e.contains("disabled")),
        "disabled backup error: {disabled}"
    );
    ensure!(
        lock(&backup_calls)?.len() == before_backup,
        "disabled backup still called upstream"
    );
    Ok(())
}
