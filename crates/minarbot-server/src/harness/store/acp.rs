//! Session setup, prompts, tool approvals and stream events over ACP for
//! Antigravity, OpenCode and Qwen Code.

use super::approval::{approve, ApprovalOutcome};
use super::execute::{Flow, Stream, TurnContext};
use super::prepare::Prepared;
use super::rpc::{response as rpc_response, rpc};
use crate::data::{error, string};
use crate::harness::{
    antigravity::{self, Account},
    process::{self, Process},
    Result,
};
use crate::mcp::{codegraph, secrets::redact};
use crate::{turns, web::Failure};
use serde_json::{json, Value};

pub(in crate::harness) fn acp_args() -> Vec<String> {
    vec!["acp".into()]
}

async fn select_standard_acp_model(
    runtime: &str,
    process: &mut Process,
    seq: &mut i64,
    session: &str,
    setup: &Value,
    native_model: &str,
) -> Result<()> {
    let set_reply = rpc_response(
        process,
        seq,
        "session/set_model",
        json!({"sessionId": session, "modelId": native_model}),
    )
    .await?;
    let has_models_state = setup.get("models").is_some_and(|v| !v.is_null());
    if set_reply.get("error").is_none() && has_models_state {
        return Ok(());
    }
    let cfg_id = setup["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|opt| string(opt, "id") == "model" || string(opt, "category") == "model")
        .map(|opt| string(opt, "id"))
        .filter(|id| !id.is_empty());
    if let Some(cfg_id) = cfg_id {
        let cfg_reply = rpc_response(
            process,
            seq,
            "session/set_config_option",
            json!({"sessionId": session, "configId": cfg_id, "value": native_model}),
        )
        .await?;
        if cfg_reply.get("error").is_none() || cfg_reply["error"]["code"] == -32601 {
            return Ok(());
        }
        if set_reply.get("error").is_none() {
            return Ok(());
        }
        return Err(error(
            502,
            format!(
                "{} rejected model selection for {native_model}.",
                crate::harness::label(runtime)
            ),
        ));
    }
    if let Some(err) = set_reply.get("error") {
        if err["code"] != -32601 {
            return Err(error(
                502,
                format!(
                    "{} rejected session/set_model for {native_model}.",
                    crate::harness::label(runtime)
                ),
            ));
        }
    }
    Ok(())
}

/// Initializes the harness and opens or loads its session. Returns the session
/// ID and whether its prompts take images and, once the session exists, arms
/// `notification` to cancel it.
pub(super) async fn start(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    seq: &mut i64,
    notification: &mut Option<Value>,
    prepared: &Prepared,
    account: Account,
) -> Result<(String, bool)> {
    let TurnContext {
        state,
        runtime,
        token,
        binding,
        judging,
        memory,
        ..
    } = *ctx;
    let workspace = &binding.directory;
    let mcp_url = ctx.mcp_url();
    let Prepared {
        native_model,
        codegraph,
        ..
    } = prepared;
    let saved = &ctx.saved;

    if runtime == "antigravity" {
        let images =
            super::images::acp_accepts(&antigravity::initialize(process, seq, !judging).await?);
        let mut params = json!({
            "cwd": workspace,
            "mcpServers": [{
                "type": "http",
                "name": "minarbot",
                "url": mcp_url,
                "headers": [{"name": "Authorization", "value": format!("Bearer {token}")}]
            }]
        });
        codegraph::Server::configure(codegraph.as_ref(), runtime, &mut params);
        if judging || memory {
            params["mcpServers"] = json!([]);
        }
        if let Some(id) = saved {
            params["sessionId"] = json!(id);
        }
        let setup = match antigravity::session(
            process,
            seq,
            account,
            if saved.is_some() {
                "session/load"
            } else {
                "session/new"
            },
            params,
        )
        .await
        {
            Err(failure) if failure.code == super::SESSION_MISSING => {
                return Err(match saved {
                    Some(id) => {
                        super::sessions::lost_session(state, ctx.turn, runtime, workspace, id)?
                    }
                    None => failure,
                });
            }
            setup => setup?,
        };
        let session = saved
            .clone()
            .unwrap_or_else(|| string(&setup, "sessionId").into());
        if !memory && !session.is_empty() && session.len() <= 256 {
            *notification = Some(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}),
            );
        }
        let models = antigravity::session_models(&setup);
        {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            db.connection.execute(
                "INSERT INTO harness_catalog VALUES(?,?) ON CONFLICT(runtime) DO UPDATE SET models=excluded.models",
                [runtime, json!(models).to_string().as_str()],
            )?;
        }
        if antigravity::supervised(&setup) {
            rpc(
                process,
                seq,
                "session/set_mode",
                json!({"sessionId":session,"modeId":"default"}),
            )
            .await?;
        } else {
            return Err(error(
                502,
                "Agent engine has no supervised permission mode.",
            ));
        }
        if !native_model.is_empty() {
            rpc(
                process,
                seq,
                "session/set_model",
                json!({"sessionId":session,"modelId":native_model}),
            )
            .await?;
        }
        return Ok((session, images));
    }

    // Standard ACP flow for OpenCode and Qwen Code.
    let init = rpc(
        process,
        seq,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientInfo": {"name": "minarbot", "version": crate::updates::version()},
            "clientCapabilities": {
                "fs": {"readTextFile": !judging, "writeTextFile": !judging},
                "terminal": false
            }
        }),
    )
    .await?;
    if init["protocolVersion"] != 1 {
        return Err(error(
            502,
            format!(
                "{} does not support ACP protocol version 1.",
                crate::harness::label(runtime)
            ),
        ));
    }

    let mut base_params = json!({
        "cwd": workspace,
        "mcpServers": [{
            "type": "http",
            "name": "minarbot",
            "url": mcp_url,
            "headers": [{"name": "Authorization", "value": format!("Bearer {token}")}]
        }]
    });
    codegraph::Server::configure(codegraph.as_ref(), runtime, &mut base_params);
    if judging || memory {
        base_params["mcpServers"] = json!([]);
    }

    let (setup, session) = if let Some(id) = saved {
        let mut load_params = base_params.clone();
        load_params["sessionId"] = json!(id);
        let reply = rpc_response(process, seq, "session/load", load_params).await?;
        if reply.get("error").is_none() && reply.get("result").is_some() {
            let res = reply["result"].clone();
            let sid = if string(&res, "sessionId").is_empty() {
                id.clone()
            } else {
                string(&res, "sessionId").to_owned()
            };
            (res, sid)
        } else {
            // A new session here would hold none of the conversation this
            // turn leaves out, so the turn runs again with all of it.
            return Err(super::sessions::lost_session(
                state, ctx.turn, runtime, workspace, id,
            )?);
        }
    } else {
        let res = rpc(process, seq, "session/new", base_params).await?;
        let sid = string(&res, "sessionId").to_owned();
        (res, sid)
    };
    if session.is_empty() {
        return Err(error(
            502,
            format!(
                "{} did not return a valid ACP session ID.",
                crate::harness::label(runtime)
            ),
        ));
    }
    if !memory && session.len() <= 256 {
        *notification =
            Some(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    }

    let models = crate::harness::protocol::models(&setup);
    if models.as_array().is_some_and(|arr| !arr.is_empty()) {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection.execute(
            "INSERT INTO harness_catalog VALUES(?,?) ON CONFLICT(runtime) DO UPDATE SET models=excluded.models",
            [runtime, models.to_string().as_str()],
        )?;
    }

    let has_mode = |target: &str| {
        setup["modes"]["availableModes"]
            .as_array()
            .is_some_and(|modes| modes.iter().any(|m| m["id"] == target))
    };
    if let Some(mode_id) = ["default", "build"].into_iter().find(|mode| has_mode(mode)) {
        rpc(
            process,
            seq,
            "session/set_mode",
            json!({"sessionId": session, "modeId": mode_id}),
        )
        .await?;
    }

    if !native_model.is_empty() {
        select_standard_acp_model(runtime, process, seq, &session, &setup, native_model).await?;
    }
    Ok((session, super::images::acp_accepts(&init)))
}

/// Sends the prompt with the Minarbot context and its images. Returns the
/// prompt request ID.
pub(super) async fn prompt(
    process: &mut Process,
    stream: &mut Stream,
    instructions: &str,
    prompt: &str,
    images: &[super::images::Image],
) -> Result<Value> {
    stream.seq += 1;
    let prompt_id = json!(stream.seq);
    stream.acp_segment += 1;
    // Empty `instructions`: the session already holds them.
    let blocks: Vec<Value> = (!instructions.is_empty())
        .then(|| json!({"type":"text","text":format!("<minarbot_context>\n{instructions}\n</minarbot_context>")}))
        .into_iter()
        .chain([json!({"type":"text","text":prompt})])
        .chain(super::images::acp(images))
        .collect();
    process.send(json!({"jsonrpc":"2.0","id":stream.seq,"method":"session/prompt","params":{"sessionId":stream.session,"prompt":blocks}})).await?;
    Ok(prompt_id)
}

/// Handles one message from the harness.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    prompt_id: &Value,
    value: &Value,
) -> Result<Flow> {
    if value["id"] == *prompt_id {
        if value["result"]["stopReason"] != "end_turn" {
            return Err(process::stopped());
        }
        stream.usage = super::usage::Usage::acp(&value["result"]["usage"]);
        return Ok(Flow::Done);
    }
    let p = &value["params"];
    if value.get("id").is_some() {
        request(ctx, process, stream, value).await?;
        return Ok(Flow::Next);
    }
    if value["method"] != "session/update" || p["sessionId"] != stream.session {
        return Ok(Flow::Next);
    }
    let update = &p["update"];
    if update["sessionUpdate"] == "agent_message_chunk" && update["content"]["type"] == "text" {
        stream.snapshot.text(
            string(&update["content"], "text"),
            Some(&format!("acp-{}", stream.acp_segment)),
            false,
        )?;
    }
    if ["tool_call", "tool_call_update"].contains(&string(update, "sessionUpdate")) {
        if update["sessionUpdate"] == "tool_call" {
            stream.acp_segment += 1;
            stream.tool_calls += 1;
        }
        let tool_id = string(update, "toolCallId");
        let raw_status = string(update, "status");
        let entry = stream.acp_tools.entry(tool_id.to_owned()).or_default();
        if acp_server_tool(update, "minarbot").is_some() {
            entry.own_minarbot = true;
        }
        if let Some(kind) = acp_step_kind(update) {
            entry.kind = Some(kind);
        }
        if let Some(cmd) = update["rawInput"]["command"]
            .as_str()
            .or_else(|| update["rawInput"]["CommandLine"].as_str())
            .or_else(|| update["rawInput"]["cmd"].as_str())
            .filter(|s| !s.is_empty())
        {
            entry.command = Some(cmd.to_owned());
        }
        let own_minarbot = entry.own_minarbot;
        let effective_kind = (!own_minarbot).then(|| entry.kind.clone()).flatten();
        let command = entry.command.clone();
        let terminal = matches!(
            raw_status,
            "completed"
                | "done"
                | "failed"
                | "declined"
                | "denied"
                | "cancelled"
                | "rejected"
                | "error"
        );
        let blocked = terminal
            .then(|| stream.rule_blocked.remove(tool_id))
            .flatten();
        let is_blocked = blocked.is_some();
        let (status, output) = if let Some(reason) = blocked {
            ("blocked", json!({"blockedByRule": true, "reason": reason}))
        } else {
            (raw_status, update["rawOutput"].clone())
        };
        stream.snapshot.tool_with_kind(
            tool_id,
            string(update, "title"),
            effective_kind.as_deref(),
            status,
            &update["rawInput"],
            &output,
        )?;
        if terminal {
            stream.acp_tools.remove(tool_id);
            if !is_blocked && !own_minarbot && effective_kind.as_deref() == Some("execute") {
                if let Some(command) = command {
                    let failed = matches!(
                        status,
                        "failed" | "declined" | "denied" | "cancelled" | "rejected" | "error"
                    ) || crate::turns::diagnostics::tool_failed(&update["rawOutput"]);
                    let guard = ctx.state.database.lock().map_err(|_| Failure::storage())?;
                    turns::harness::command(
                        &guard.connection,
                        string(ctx.turn, "id"),
                        tool_id,
                        &redact(&command, &ctx.secrets, false),
                        Some(if failed { 1 } else { 0 }),
                        false,
                    )?;
                }
            }
        }
    }
    Ok(Flow::Next)
}

fn acp_step_kind(update: &Value) -> Option<String> {
    if let Some(kind) = update["kind"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(kind.to_ascii_lowercase());
    }
    let raw_name = update["name"]
        .as_str()
        .or_else(|| update["_meta"]["toolName"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let lower = raw_name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "patch"
            | "apply_patch"
            | "write_file"
            | "edit_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "delete_file"
            | "replace"
    ) || lower.contains("apply_patch")
    {
        return Some("edit".into());
    }
    if matches!(
        lower.as_str(),
        "run_command" | "bash" | "shell" | "exec_command"
    ) {
        return Some("execute".into());
    }
    None
}

fn match_server_tool<'a>(raw: &'a str, server: &str) -> Option<&'a str> {
    let tool = raw
        .strip_prefix("mcp__")
        .and_then(|s| s.strip_prefix(server))
        .and_then(|s| s.strip_prefix("__"))
        .or_else(|| {
            raw.strip_prefix("mcp_")
                .and_then(|s| s.strip_prefix(server))
                .and_then(|s| s.strip_prefix('_'))
        })
        .or_else(|| raw.strip_prefix(server).and_then(|s| s.strip_prefix('_')))
        .or_else(|| raw.strip_prefix(server).and_then(|s| s.strip_prefix('/')));
    tool.filter(|t| !t.is_empty())
}

fn acp_server_tool<'a>(call: &'a Value, server: &str) -> Option<&'a str> {
    if let Some(tool) = antigravity::server_tool(call, server) {
        return Some(tool);
    }
    if let Some(name) = call["name"].as_str() {
        return match_server_tool(name.trim(), server);
    }
    if let Some(meta_name) = call["_meta"]["toolName"].as_str() {
        if let Some(tool) = match_server_tool(meta_name.trim(), server) {
            return Some(tool);
        }
    }
    if let Some(title) = call["title"].as_str() {
        let candidate = title.trim().strip_prefix("Run ").unwrap_or(title.trim());
        return match_server_tool(candidate, server);
    }
    None
}

/// Whether the harness asks to run a tool Minarbot itself gave the session.
/// Those tools enforce workspace grants and approvals on the server, so the
/// owner is not asked a second time here.
async fn own_tool(state: &crate::AppState, token: &str, call: &Value) -> bool {
    if let Some(tool) = acp_server_tool(call, "minarbot") {
        return crate::mcp::offers(state, token, tool).await;
    }
    acp_server_tool(call, "codegraph").is_some_and(|tool| {
        minarbot_codegraph::mcp_tools()
            .as_array()
            .is_some_and(|tools| tools.iter().any(|spec| spec["name"] == tool))
    })
}

/// Answers a file, permission or unsupported request from the harness.
async fn request(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<()> {
    let TurnContext {
        state,
        turn,
        runtime,
        token,
        judging,
        binding,
        ..
    } = *ctx;
    let session = stream.session.clone();
    if judging {
        return Err(error(502, "Private completion attempted to use a tool."));
    }
    let p = &value["params"];
    if p["sessionId"] != session {
        process.send(json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":"Request unavailable in this Minarbot session."}})).await?;
        return Ok(());
    }
    if value["method"] == "fs/read_text_file" || value["method"] == "fs/write_text_file" {
        let result = process
            .unless_gone(crate::harness::fs::request(
                state,
                turn,
                binding,
                value["method"] == "fs/write_text_file",
                p,
                token,
            ))
            .await?;
        let reply = match result {
            Ok(v) => json!({"jsonrpc":"2.0","id":value["id"],"result":v}),
            Err(failure) => {
                json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":failure.message}})
            }
        };
        process.send(reply).await?;
        return Ok(());
    }
    if value["method"] != "session/request_permission" {
        process.send(json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32601,"message":"Request unavailable in this Minarbot session."}})).await?;
        return Ok(());
    }
    let input = &p["toolCall"];
    let fallback_prompt = format!("Allow {} tool?", crate::harness::label(runtime));
    let description = input["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback_prompt);
    let command = ["command", "CommandLine", "cmd"]
        .into_iter()
        .find_map(|key| input["rawInput"][key].as_str());
    let outcome = if own_tool(state, token, input).await {
        ApprovalOutcome::Allowed
    } else {
        process
            .unless_gone(approve(
                state,
                string(turn, "id"),
                match string(input, "kind") {
                    "execute" => "command",
                    "fetch" => "network",
                    "other" if command.is_some() => "command",
                    "other" | "switch_mode" => "tool",
                    _ => "file",
                },
                command,
                description,
                input,
                token,
            ))
            .await??
    };
    if let ApprovalOutcome::BlockedByRule(reason) = outcome {
        if let Some(call_id) = input["toolCallId"].as_str().filter(|s| !s.is_empty()) {
            stream.rule_blocked.insert(call_id.to_owned(), reason);
        }
        process
            .send(json!({
                "jsonrpc": "2.0",
                "id": value["id"],
                "error": {
                    "code": -32000,
                    "message": format!("Blocked by Minarbot rule (the owner was not asked): {reason}")
                }
            }))
            .await?;
        return Ok(());
    }
    let allow = outcome.is_allowed();
    let option = p["options"].as_array().and_then(|opts| {
        opts.iter()
            .find(|o| o["kind"] == if allow { "allow_once" } else { "reject_once" })
            .or_else(|| {
                (!allow)
                    .then(|| opts.iter().find(|o| o["kind"] == "reject_always"))
                    .flatten()
            })
    });
    let result = option
        .map(|o| json!({"outcome":{"outcome":"selected","optionId":o["optionId"]}}))
        .unwrap_or(json!({"outcome":{"outcome":"cancelled"}}));
    process
        .send(json!({"jsonrpc":"2.0","id":value["id"],"result":result}))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_own_mcp_tool_naming_conventions_across_acp_engines() {
        for raw in [
            "mcp_minarbot_read_provider_settings",
            "mcp__minarbot__read_provider_settings",
            "minarbot_read_provider_settings",
            "minarbot/read_provider_settings",
        ] {
            assert_eq!(
                acp_server_tool(&json!({"name": raw}), "minarbot"),
                Some("read_provider_settings"),
                "{raw}"
            );
        }
        assert_eq!(
            acp_server_tool(&json!({"title": "minarbot/run_shell"}), "minarbot"),
            Some("run_shell")
        );
        assert_eq!(
            acp_server_tool(&json!({"name": "codegraph/search"}), "codegraph"),
            Some("search")
        );
        assert_eq!(
            acp_server_tool(&json!({"name": "mina_read_provider_settings"}), "minarbot"),
            None
        );
        assert_eq!(
            acp_server_tool(&json!({"name": "run_command"}), "minarbot"),
            None
        );
    }
}
