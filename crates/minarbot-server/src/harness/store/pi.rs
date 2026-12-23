//! Pi over its RPC mode: launch arguments, persistent session binding, model
//! selection, tool approvals and stream events.

use super::approval::{approve, ApprovalOutcome};
use super::execute::{Flow, Stream, TurnContext};
use super::prepare::Prepared;
use crate::data::{error, string};
use crate::harness::{
    process::{self, ProbeHome, Process},
    Result,
};
use crate::mcp::secrets::redact;
use crate::{turns, web::Failure};
use serde_json::{json, Value};
use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Duration,
};

const EXTENSION_SOURCE: &str =
    include_str!("../../../../../app/third-party/pi-harness-extension.mjs");

fn pi_sessions_root(ctx: &TurnContext<'_>, sandbox_home: Option<&Path>) -> PathBuf {
    if let Some(home) = sandbox_home {
        return home.join("pi-sessions");
    }
    let base = ctx
        .state
        .config
        .remaining_data
        .data_dir
        .clone()
        .or_else(|| {
            ctx.state
                .config
                .database
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("pi-sessions")
}

fn thinking_level(options: &Value) -> Option<&str> {
    options["thinking"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            options["reasoningEffort"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
        })
        .map(str::trim)
        .filter(|level| {
            matches!(
                *level,
                "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        })
}

/// The command line for a Pi turn, and the temporary folder that holds its
/// permission extension for as long as the turn runs.
pub(super) fn args(
    ctx: &TurnContext<'_>,
    prepared: &Prepared,
    session: &str,
    sandbox_home: Option<&Path>,
) -> Result<(Vec<String>, Option<ProbeHome>)> {
    let mut args: Vec<String> = vec![
        "--mode".into(),
        "rpc".into(),
        "--offline".into(),
        "--no-extensions".into(),
        "--no-skills".into(),
        "--no-prompt-templates".into(),
        "--no-themes".into(),
        "--no-context-files".into(),
        "--no-mcp".into(),
        "--no-approve".into(),
    ];
    if ctx.judging || ctx.memory {
        args.push("--no-tools".into());
        args.push("--no-session".into());
        if !prepared.instructions.is_empty() {
            args.extend([
                "--append-system-prompt".into(),
                prepared.instructions.clone(),
            ]);
        }
        return Ok((args, None));
    }

    let sessions_dir = pi_sessions_root(ctx, sandbox_home);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&sessions_dir)
        .map_err(|_| Failure::storage())?;
    args.extend([
        "--session-dir".into(),
        sessions_dir.to_string_lossy().into_owned(),
        "--session-id".into(),
        session.to_owned(),
    ]);

    if let Some(level) = thinking_level(&ctx.model_options) {
        args.extend(["--thinking".into(), level.to_owned()]);
    }

    let (extension_path, extension_home) = if let Some(home) = sandbox_home {
        (home.join("minarbot-pi.mjs"), None)
    } else {
        let probe = ProbeHome::new().map_err(|_| Failure::storage())?;
        let path = probe.0.join("minarbot-pi.mjs");
        (path, Some(probe))
    };
    std::fs::write(&extension_path, EXTENSION_SOURCE).map_err(|_| Failure::storage())?;
    args.extend([
        "--extension".into(),
        extension_path.to_string_lossy().into_owned(),
        "--append-system-prompt".into(),
        prepared.instructions.clone(),
    ]);
    Ok((args, extension_home))
}

async fn rpc_reply(process: &mut Process, id: i64, command: &str) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let value = process.next().await?;
            if value["id"] == id || (value["type"] == "response" && value["command"] == command) {
                return Ok(value);
            }
        }
    })
    .await
    .map_err(|_| {
        error(
            502,
            format!("Pi timed out during {command}. No automatic replay."),
        )
    })?
}

/// Checks that Pi answers and selects the requested model. Returns whether
/// that model reads images.
pub(super) async fn start(process: &mut Process, native_model: &str) -> Result<bool> {
    process.send(json!({"id": 1, "type": "get_state"})).await?;
    let state = rpc_reply(process, 1, "get_state").await?;
    if state["success"] != true {
        return Err(process::stopped());
    }
    let mut images = super::images::pi_accepts(&state["data"]["model"]);
    process
        .send(json!({"id": 2, "type": "get_commands"}))
        .await?;
    if rpc_reply(process, 2, "get_commands").await?["success"] != true {
        return Err(process::stopped());
    }
    if !native_model.is_empty() {
        process
            .send(json!({"id": 3, "type": "get_available_models"}))
            .await?;
        let models = rpc_reply(process, 3, "get_available_models").await?;
        let list = models["data"]["models"].as_array();
        let matched = list
            .into_iter()
            .flatten()
            .find(|m| format!("{}/{}", string(m, "provider"), string(m, "id")) == native_model)
            .or_else(|| {
                list.into_iter()
                    .flatten()
                    .find(|m| string(m, "id") == native_model)
            })
            .ok_or_else(|| error(502, "Selected Pi model is unavailable."))?;
        process
            .send(json!({
                "id": 4,
                "type": "set_model",
                "provider": matched["provider"],
                "modelId": matched["id"]
            }))
            .await?;
        if rpc_reply(process, 4, "set_model").await?["success"] != true {
            return Err(process::stopped());
        }
        images = super::images::pi_accepts(matched);
    }
    Ok(images)
}

/// Handles one Pi RPC event.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<Flow> {
    let TurnContext {
        state,
        turn,
        token,
        judging,
        ..
    } = *ctx;
    if value["type"] == "extension_error" {
        return Err(error(502, "Pi permission extension failed."));
    }
    if value["type"] == "response" && value["command"] == "prompt" && value["success"] == false {
        return Err(process::stopped());
    }
    if value["type"] == "message_update" && value["assistantMessageEvent"]["type"] == "text_delta" {
        let seg_id = format!("pi-{}", stream.acp_segment);
        stream.snapshot.text(
            string(&value["assistantMessageEvent"], "delta"),
            Some(&seg_id),
            false,
        )?;
    }
    if value["type"] == "extension_ui_request" {
        if judging {
            return Err(error(502, "Private completion attempted to use a tool."));
        }
        let outcome = if value["method"] == "confirm" && value["title"] == "Minarbot tool approval"
        {
            let args: Value =
                serde_json::from_str(string(value, "message")).map_err(|_| process::stopped())?;
            let tool_name = string(&args, "toolName").to_owned();
            let outcome = process
                .unless_gone(approve(
                    state,
                    string(turn, "id"),
                    match tool_name.as_str() {
                        "bash" | "powershell" => "command",
                        "read" | "write" | "edit" | "grep" | "find" | "ls" => "file",
                        _ => "tool",
                    },
                    args["input"]["command"].as_str(),
                    "Pi: tool approval",
                    &args,
                    token,
                ))
                .await??;
            if let ApprovalOutcome::BlockedByRule(reason) = outcome {
                stream
                    .rule_blocked
                    .insert(format!("pi:{tool_name}"), reason);
            }
            outcome
        } else {
            ApprovalOutcome::DeclinedByOwner
        };
        let allow = outcome.is_allowed();
        process
            .send(json!({
                "type": "extension_ui_response",
                "id": value["id"],
                "confirmed": allow,
                "cancelled": !allow
            }))
            .await?;
    }
    if value["type"] == "message_end" && value["message"]["role"] == "assistant" {
        let message = &value["message"];
        if matches!(message["stopReason"].as_str(), Some("error" | "aborted")) {
            return Err(process::stopped());
        }
        if let Some(content) = message["content"].as_array() {
            let full_text: String = content
                .iter()
                .filter(|block| block["type"] == "text")
                .map(|block| string(block, "text"))
                .collect::<Vec<_>>()
                .join("");
            if !full_text.is_empty() {
                let seg_id = format!("pi-{}", stream.acp_segment);
                stream.snapshot.text(&full_text, Some(&seg_id), true)?;
                stream.acp_segment += 1;
            }
        }
        // Each assistant message is one model call; the prompt sums them.
        if let Some(call) = super::usage::Usage::pi(&message["usage"]) {
            stream.usage = Some(stream.usage.unwrap_or_default() + call);
        }
    }
    if matches!(
        value["type"].as_str(),
        Some("tool_execution_start" | "tool_execution_update" | "tool_execution_end")
    ) {
        let tool_id = string(value, "toolCallId");
        let tool_name = string(value, "toolName");
        let step_kind = match tool_name {
            "write" | "edit" => Some("edit"),
            "bash" | "powershell" => Some("execute"),
            "read" | "grep" | "find" | "ls" => Some("read"),
            _ => None,
        };
        if matches!(tool_name, "bash" | "powershell") {
            if let Some(cmd) = value["args"]["command"]
                .as_str()
                .or_else(|| value["args"]["cmd"].as_str())
                .filter(|s| !s.is_empty())
            {
                stream
                    .pi_commands
                    .insert(tool_id.to_owned(), cmd.to_owned());
            }
        }
        let is_end = value["type"] == "tool_execution_end";
        let is_error = value["isError"] == true;
        let blocked = (is_end && is_error)
            .then(|| stream.rule_blocked.remove(&format!("pi:{tool_name}")))
            .flatten();
        let is_blocked = blocked.is_some();
        let (state_label, result) = if let Some(reason) = blocked {
            ("blocked", json!({"blockedByRule": true, "reason": reason}))
        } else if is_end {
            (
                if is_error { "failed" } else { "completed" },
                value["result"].clone(),
            )
        } else {
            ("running", value["result"].clone())
        };
        stream.snapshot.tool_with_kind(
            tool_id,
            tool_name,
            step_kind,
            state_label,
            &value["args"],
            &result,
        )?;
        if is_end {
            let command = if matches!(tool_name, "bash" | "powershell") {
                stream.pi_commands.remove(tool_id).or_else(|| {
                    value["args"]["command"]
                        .as_str()
                        .or_else(|| value["args"]["cmd"].as_str())
                        .map(str::to_owned)
                })
            } else if tool_name == "read" && !is_error {
                Some("cat file".into())
            } else {
                None
            };
            if !is_blocked {
                if let Some(command) = command {
                    let guard = state.database.lock().map_err(|_| Failure::storage())?;
                    turns::harness::command(
                        &guard.connection,
                        string(turn, "id"),
                        tool_id,
                        &redact(&command, &ctx.secrets, false),
                        Some(if is_error { 1 } else { 0 }),
                        false,
                    )?;
                }
            }
        }
    }
    if value["type"] == "agent_end" {
        return Ok(Flow::Done);
    }
    Ok(Flow::Next)
}
