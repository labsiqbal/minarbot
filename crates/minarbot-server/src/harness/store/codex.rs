//! The Codex app server: thread setup, prompts, approvals and stream events.

use super::approval::{approve, approve_machine, ApprovalOutcome, PermissionMode};
use super::execute::{Flow, Stream, TurnContext};
use super::prepare::Prepared;
use super::rpc::{rejected, response, rpc};
use super::sessions::lost_session;
use crate::data::{self, error, string};
use crate::harness::{
    process::{self, Process},
    protocol, Result,
};
use crate::mcp::{codegraph, secrets::redact};
use crate::{turns, web::Failure};
use serde_json::{json, Value};
use std::collections::HashMap;

// Codex caps each additionalContext value at 4,000 UTF-8 bytes.
pub(super) fn additional_context(text: &str) -> Value {
    const MAX_BYTES: usize = 4000;
    let mut context = serde_json::Map::new();
    let mut chunk = String::new();
    let mut save = |chunk: &mut String| {
        let key = format!("minarbot_{:03}", context.len() + 1);
        context.insert(
            key,
            json!({"kind":"application","value":std::mem::take(chunk)}),
        );
    };
    for block in text.split_inclusive("\n\n") {
        if !chunk.is_empty() && chunk.len() + block.len() > MAX_BYTES {
            save(&mut chunk);
        }
        let mut rest = block;
        while rest.len() > MAX_BYTES {
            let (head, tail) = rest.split_at(rest.floor_char_boundary(MAX_BYTES));
            chunk.push_str(head);
            save(&mut chunk);
            rest = tail;
        }
        chunk.push_str(rest);
    }
    if !chunk.is_empty() {
        save(&mut chunk);
    }
    Value::Object(context)
}

/// Codex thread-level sandbox mode. On macOS Sandboxed turns Minarbot's outer
/// Seatbelt profile already confines the workspace (read-only or writable), so
/// Codex must not attempt nested `sandbox-exec` (which fails with `rc=71`).
/// A shell that uses this machine in Bypass mode has no sandbox either; in the
/// other modes Codex asks before it leaves its own.
fn unconfined(sandboxed: bool, macos: bool, host_shell: Option<PermissionMode>) -> bool {
    sandboxed && macos || host_shell == Some(PermissionMode::Bypass)
}

fn sandbox_mode(unconfined: bool, write: bool) -> &'static str {
    if unconfined {
        "danger-full-access"
    } else if write {
        "workspace-write"
    } else {
        "read-only"
    }
}

/// Codex turn-level `sandboxPolicy` matching [`sandbox_mode`].
fn turn_sandbox_policy(unconfined: bool, workspace: &std::path::Path, write: bool) -> Value {
    if unconfined {
        json!({"type": "dangerFullAccess"})
    } else if write {
        json!({
            "type": "workspaceWrite",
            "writableRoots": [workspace],
            "networkAccess": false,
            "excludeTmpdirEnvVar": true,
            "excludeSlashTmp": true
        })
    } else {
        json!({"type": "readOnly"})
    }
}

/// Initializes Codex and starts or resumes its thread. Returns the thread ID.
pub(super) async fn start(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    seq: &mut i64,
    prepared: &Prepared,
    sandbox_shell_env: Option<&HashMap<String, String>>,
) -> Result<String> {
    let TurnContext {
        state,
        turn,
        runtime,
        judging,
        meter,
        binding,
        ..
    } = *ctx;
    let workspace = &binding.directory;
    let mcp_url = ctx.mcp_url();
    let Prepared {
        native_model,
        codegraph,
        ..
    } = prepared;
    let (saved, model_options) = (&ctx.saved, &ctx.model_options);
    rpc(process,seq,"initialize",json!({"clientInfo":{"name":"minarbot","title":"Minarbot","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await?;
    process.send(json!({"method":"initialized"})).await?;
    let environment = if judging {
        HashMap::new()
    } else {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        data::environment::values(
            state,
            &guard.connection,
            string(turn, "id"),
            string(turn, "agent"),
        )?
    };
    let sandbox = sandbox_mode(
        unconfined(ctx.sandboxed, cfg!(target_os = "macos"), ctx.host_shell),
        binding.write,
    );
    let mut params = json!({"cwd":workspace,"approvalPolicy":"on-request","sandbox":sandbox,"config":{"mcp_servers":{"minarbot":{"url":mcp_url,"bearer_token_env_var":"MINARBOT_MCP_TOKEN","tool_timeout_sec":crate::files::components::FORM_WAIT_SECONDS+10}},"approvals_reviewer":"user","project_doc_max_bytes":0,"shell_environment_policy.inherit":"none","shell_environment_policy.set":{"PATH":crate::harness::path(state),"LANG":"C.UTF-8","HOME":workspace},"shell_environment_policy.exclude":["MINARBOT_PROVIDER_KEY","MINARBOT_MCP_TOKEN","ANTHROPIC_API_KEY"]}});
    if ctx.host_shell.is_some() {
        for (key, value) in turns::host_shell::environment(state) {
            params["config"]["shell_environment_policy.set"][key] = json!(value);
        }
    }
    if let Some(shell_env) = sandbox_shell_env {
        for key in [
            "PATH",
            "HOME",
            "TMPDIR",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
            "NODE_USE_ENV_PROXY",
        ] {
            if let Some(value) = shell_env.get(key) {
                params["config"]["shell_environment_policy.set"][key] = json!(value);
            }
        }
    }
    codegraph::Server::configure(codegraph.as_ref(), runtime, &mut params);
    if judging {
        params["approvalPolicy"] = json!("never");
        params["config"]["mcp_servers"] = json!({});
        params["config"]["features.shell_tool"] = json!(false);
        params["config"]["web_search"] = json!("disabled");
        params["ephemeral"] = json!(true);
    }
    for (name, value) in environment {
        params["config"]["shell_environment_policy.set"][name] = json!(value);
    }
    if !native_model.is_empty() {
        params["model"] = json!(native_model);
    }
    if let Some(provider) = meter.and_then(|meter| meter.codex_provider.as_deref()) {
        params["modelProvider"] = json!(provider);
    }
    if let Some(effort) = model_options["reasoningEffort"].as_str() {
        params["modelReasoningEffort"] = json!(effort);
    }
    if let Some(tier) = model_options["serviceTier"].as_str() {
        params["serviceTier"] = json!(tier);
    }
    if let Some(id) = saved {
        params["threadId"] = json!(id);
        // Otherwise Codex returns the whole history, generated images
        // included, and Minarbot reads only the thread ID.
        params["excludeTurns"] = json!(true);
    }
    let method = if saved.is_some() {
        "thread/resume"
    } else {
        "thread/start"
    };
    let reply = response(process, seq, method, params).await?;
    if let Some(failure) = reply.get("error") {
        return Err(match saved {
            // Codex cannot resume the saved thread: it has no record of it
            // (deleted, or another home folder), the owner archived it, or its
            // record no longer loads. Each later turn would fail the same way,
            // so the conversation goes on in a new thread.
            Some(id) => lost_session(state, turn, runtime, workspace, id)?,
            None => rejected(method, failure),
        });
    }
    Ok(string(&reply["result"]["thread"], "id").into())
}

/// Starts a Codex turn with the prompt and its images.
pub(super) async fn prompt(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    instructions: &str,
    prompt: &str,
    images: &[super::images::Image],
) -> Result<()> {
    let TurnContext {
        judging, binding, ..
    } = *ctx;
    let workspace = &binding.directory;
    let context = additional_context(instructions);
    let mut input = vec![json!({"type":"text","text":prompt})];
    input.extend(super::images::codex(images));
    let sandbox_policy = turn_sandbox_policy(
        unconfined(ctx.sandboxed, cfg!(target_os = "macos"), ctx.host_shell),
        workspace,
        binding.write,
    );
    let result=super::rpc::rpc_keeping(process,&mut stream.seq,"turn/start",json!({"threadId":stream.session,"additionalContext":context,"input":input,"cwd":workspace,"approvalPolicy":if judging{"never"}else{"on-request"},"sandboxPolicy":sandbox_policy}),&mut stream.early).await?;
    let Some(id) = result["turn"]["id"].as_str() else {
        return Err(process::stopped());
    };
    stream.steering.codex_turn = id.to_owned();
    Ok(())
}

/// Handles one Codex notification or request.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<Flow> {
    let TurnContext { state, turn, .. } = *ctx;
    let method = string(value, "method");
    let p = &value["params"];
    if value.get("id").is_some() && value.get("method").is_some() {
        request(ctx, process, stream, value).await?;
        return Ok(Flow::Next);
    }
    if value.get("id").is_some() {
        super::steer::codex_response(ctx, stream, value)?;
        return Ok(Flow::Next);
    }
    // Subagents write to threads of their own.
    stream
        .background
        .codex(method, p, &stream.session, &ctx.secrets);
    if p["threadId"]
        .as_str()
        .is_some_and(|id| id != stream.session)
    {
        return Ok(Flow::Next);
    }
    if compacted(method, p) {
        stream.compacted = true;
    }
    if method == "item/agentMessage/delta" {
        stream
            .snapshot
            .text(string(p, "delta"), p["itemId"].as_str(), false)?;
    }
    if method == "item/completed" && p["item"]["type"] == "agentMessage" {
        stream
            .snapshot
            .text(string(&p["item"], "text"), p["item"]["id"].as_str(), true)?;
    }
    if ["item/started", "item/completed"].contains(&method)
        && p["item"]["type"].as_str().is_some_and(|v| {
            matches!(
                v,
                "commandExecution"
                    | "fileChange"
                    | "mcpToolCall"
                    | "dynamicToolCall"
                    | "webSearch"
                    | "imageView"
                    | "imageGeneration"
                    | "collabAgentToolCall"
            )
        })
    {
        tool_item(ctx, stream, method, &p["item"])?;
    }
    if method == "item/completed" && p["item"]["type"] == "commandExecution" {
        let item = &p["item"];
        if item.get("exitCode").is_some() {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            turns::harness::command(
                &guard.connection,
                string(turn, "id"),
                string(item, "id"),
                &redact(string(item, "command"), &ctx.secrets, false),
                item["exitCode"].as_i64(),
                false,
            )?;
        }
    }
    if method == "thread/tokenUsage/updated" {
        stream.usage = super::usage::Usage::codex_update(&p["tokenUsage"], &mut stream.codex_start);
    }
    if method == "turn/completed" {
        if p["turn"]["status"] != "completed" {
            return Err(process::stopped());
        }
        // The turn takes no more messages; they wait for the next one.
        stream.steering.codex_turn.clear();
        if stream.background.replied(ctx)? || stream.background.settled() {
            return Ok(Flow::Done);
        }
        if stream.steering.pending() {
            stream.steering.late = Some(std::time::Instant::now());
        }
    }
    if method == "error" && p["willRetry"] != true {
        let message = p["error"]["message"].as_str().unwrap_or("");
        return Err(if message.is_empty() {
            process::stopped()
        } else {
            error(502, redact(message, &ctx.secrets, false))
        });
    }
    Ok(Flow::Next)
}

/// Answers an approval, elicitation or unsupported request from Codex.
async fn request(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<()> {
    let TurnContext {
        state,
        turn,
        token,
        judging,
        ..
    } = *ctx;
    let session = stream.session.clone();
    let method = string(value, "method");
    let p = &value["params"];
    if judging {
        return Err(error(502, "Private completion attempted to use a tool."));
    }
    if ![
        "mcpServer/elicitation/request",
        "item/commandExecution/requestApproval",
        "item/fileChange/requestApproval",
        "item/permissions/requestApproval",
    ]
    .contains(&method)
    {
        process.send(json!({"id":value["id"],"error":{"code":-32601,"message":"Request unavailable in this Minarbot session."}})).await?;
        return Ok(());
    }
    let result = if method == "mcpServer/elicitation/request" {
        if p["threadId"] == session {
            protocol::elicitation(p)
        } else {
            json!({"action":"decline"})
        }
    } else {
        if p["threadId"] != session {
            process.send(json!({"id":value["id"],"error":{"code":-32601,"message":"Unsupported approval request."}})).await?;
            return Ok(());
        }
        let kind = if method.contains("permissions") {
            if p["permissions"]["network"].is_null() {
                "file"
            } else {
                "network"
            }
        } else if method.contains("fileChange") {
            "file"
        } else {
            "command"
        };
        let id = string(turn, "id");
        let command = p["command"].as_str();
        let reason = p["reason"].as_str().unwrap_or("Allow Codex tool?");
        // Granted permissions widen the sandbox of the commands that follow.
        let outcome = if method.contains("permissions") {
            let ask = approve_machine(state, id, kind, command, reason, p, token);
            process.unless_gone(ask).await??
        } else {
            let ask = approve(state, id, kind, command, reason, p, token);
            process.unless_gone(ask).await??
        };
        if let ApprovalOutcome::BlockedByRule(reason) = outcome {
            if let Some(item_id) = p["itemId"].as_str().filter(|s| !s.is_empty()) {
                stream.rule_blocked.insert(item_id.to_owned(), reason);
            }
            // Codex's approval response has no reason field and reports "decline"
            // to the model as rejected by the user. Steer the active turn first so
            // the model knows Minarbot's rule blocked the request, not the owner.
            if !stream.steering.codex_turn.is_empty() {
                stream.seq += 1;
                process
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": stream.seq,
                        "method": "turn/steer",
                        "params": {
                            "threadId": session,
                            "expectedTurnId": stream.steering.codex_turn,
                            "input": [{
                                "type": "text",
                                "text": format!(
                                    "Minarbot rule blocked that request (the owner was not asked and did not decline): {reason} Do not tell the owner they rejected or declined it."
                                )
                            }]
                        }
                    }))
                    .await?;
            }
        }
        let allow = outcome.is_allowed();
        if method.contains("permissions") {
            json!({"permissions":if allow{p["permissions"].clone()}else{json!({})},"scope":"turn"})
        } else {
            json!({"decision":if allow{"accept"}else{"decline"}})
        }
    };
    process
        .send(json!({"id":value["id"],"result":result}))
        .await?;
    Ok(())
}

/// Records a started or completed Codex tool item.
fn tool_item(ctx: &TurnContext<'_>, stream: &mut Stream, method: &str, item: &Value) -> Result<()> {
    let TurnContext { state, turn, .. } = *ctx;
    let kind = string(item, "type");
    let completed = method == "item/completed";
    let arguments = match kind {
        "commandExecution" => {
            json!({"command": item["command"], "cwd": item["cwd"]})
        }
        "fileChange" => item["changes"].clone(),
        "webSearch" => json!({"query": item["query"]}),
        _ => item["arguments"].clone(),
    };
    let result = match kind {
        "commandExecution" if completed => {
            json!({"output": item["aggregatedOutput"], "exitCode": item["exitCode"]})
        }
        "mcpToolCall" => item
            .get("error")
            .filter(|value| !value.is_null())
            .cloned()
            .map(|error| json!({"error": error}))
            .unwrap_or_else(|| mcp_result(&item["result"])),
        "dynamicToolCall" if completed => {
            json!({"content": item["contentItems"], "isError": item["success"] == false})
        }
        _ => Value::Null,
    };
    let blocked = completed
        .then(|| stream.rule_blocked.remove(string(item, "id")))
        .flatten();
    let (status, result) = if let Some(reason) = blocked {
        ("blocked", json!({"blockedByRule": true, "reason": reason}))
    } else {
        (
            item["status"]
                .as_str()
                .unwrap_or(if completed { "completed" } else { "running" }),
            result,
        )
    };
    let step_name = item["tool"].as_str().unwrap_or(kind);
    let step_kind = match kind {
        "fileChange" => Some("edit"),
        "commandExecution" => Some("execute"),
        "webSearch" => Some("search"),
        "imageView" => Some("read"),
        _ if step_name.to_ascii_lowercase().contains("apply_patch") => Some("edit"),
        _ => None,
    };
    stream.snapshot.tool_with_kind(
        string(item, "id"),
        step_name,
        step_kind,
        status,
        &arguments,
        &result,
    )?;
    if completed && kind == "mcpToolCall" {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        guard.connection.execute(
            "UPDATE turns SET tool_budget_used=tool_budget_used+1,tool_budget_stopped=CASE WHEN tool_budget_used+1 >= (SELECT tool_budget FROM agents WHERE agents.id=turns.agent) THEN tool_budget_used+1 ELSE tool_budget_stopped END WHERE id=?",
            [string(turn, "id")],
        )?;
    }
    Ok(())
}

/// The result an MCP tool call returned. Minarbot's own tools send an object
/// result once, as the JSON text of their only content block.
fn mcp_result(result: &Value) -> Value {
    if result["structuredContent"].is_object() {
        return result["structuredContent"].clone();
    }
    match result["content"].as_array().map(Vec::as_slice) {
        Some([only]) if only["type"] == "text" => {
            serde_json::from_str::<Value>(string(only, "text"))
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| result.clone())
        }
        _ => result.clone(),
    }
}

/// Whether a notification says Codex summarized the thread: the finished
/// `contextCompaction` item, or the `thread/compacted` notice older versions
/// send.
pub(super) fn compacted(method: &str, params: &Value) -> bool {
    method == "thread/compacted"
        || method == "item/completed" && params["item"]["type"] == "contextCompaction"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_mcp_result_carried_once_as_text_still_shows_a_failed_command() {
        let once =
            json!({"content": [{"type": "text", "text": r#"{"output":"no","exitCode":1}"#}]});
        assert_eq!(mcp_result(&once), json!({"output": "no", "exitCode": 1}));
        assert!(crate::turns::diagnostics::tool_failed(&mcp_result(&once)));
        let structured = json!({"content": [], "structuredContent": {"ok": true}});
        assert_eq!(mcp_result(&structured), json!({"ok": true}));
        let plain = json!({"content": [{"type": "text", "text": "plain words"}]});
        assert_eq!(mcp_result(&plain), plain);
    }

    #[test]
    fn codex_drops_its_sandbox_only_inside_another_or_when_the_owner_opened_the_machine() {
        let ws = std::path::Path::new("/tmp/workspace");
        for (sandboxed, macos, host_shell, expected) in [
            // The outer Seatbelt profile carries read-only and writable.
            (true, true, None, true),
            (true, false, None, false),
            (false, true, None, false),
            (false, false, None, false),
            (false, false, Some(PermissionMode::Bypass), true),
            (false, false, Some(PermissionMode::AutoEdits), false),
            (false, false, Some(PermissionMode::Ask), false),
        ] {
            assert_eq!(unconfined(sandboxed, macos, host_shell), expected);
        }
        for write in [true, false] {
            assert_eq!(sandbox_mode(true, write), "danger-full-access");
            assert_eq!(
                turn_sandbox_policy(true, ws, write),
                json!({"type": "dangerFullAccess"})
            );
        }
        assert_eq!(sandbox_mode(false, true), "workspace-write");
        assert_eq!(sandbox_mode(false, false), "read-only");
        assert_eq!(
            turn_sandbox_policy(false, ws, true)["type"],
            json!("workspaceWrite")
        );
        assert_eq!(
            turn_sandbox_policy(false, ws, false),
            json!({"type": "readOnly"})
        );
    }
}
