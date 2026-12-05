//! Pi over its RPC mode: launch arguments, model selection and stream events.

use super::approval::approve;
use super::execute::{Flow, Stream, TurnContext};
use crate::data::{error, string};
use crate::harness::{
    process::{self, ProbeHome, Process},
    Result,
};
use crate::web::Failure;
use serde_json::{json, Value};

/// The command line for a Pi turn, and the folder that holds its permission
/// extension for as long as the turn runs.
pub(super) fn args(judging: bool, instructions: &str) -> Result<(Vec<String>, Option<ProbeHome>)> {
    let extension_home = if !judging {
        Some(ProbeHome::new().map_err(|_| Failure::storage())?)
    } else {
        None
    };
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
        "--no-session".into(),
    ];
    if judging {
        args.push("--no-tools".into());
    }
    if let Some(extension_home) = extension_home.as_ref() {
        let extension = extension_home.0.join("minarbot-pi.mjs");
        std::fs::write(
            &extension,
            include_str!("../../../../../app/third-party/pi-harness-extension.mjs"),
        )
        .map_err(|_| Failure::storage())?;
        args.extend([
            "--extension".into(),
            extension.to_string_lossy().into_owned(),
            "--append-system-prompt".into(),
            instructions.to_owned(),
        ]);
    }
    Ok((args, extension_home))
}

/// Checks that Pi answers and selects the requested model.
pub(super) async fn start(process: &mut Process, native_model: &str) -> Result<()> {
    process.send(json!({"id":1,"type":"get_state"})).await?;
    if process.next().await?["success"] != true {
        return Err(process::stopped());
    }
    process.send(json!({"id":2,"type":"get_commands"})).await?;
    if process.next().await?["success"] != true {
        return Err(process::stopped());
    }
    if !native_model.is_empty() {
        process
            .send(json!({"id":3,"type":"get_available_models"}))
            .await?;
        let models = process.next().await?;
        let model = models["data"]["models"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| format!("{}/{}", string(m, "provider"), string(m, "id")) == native_model)
            .ok_or_else(|| error(502, "Selected Pi model is unavailable."))?;
        process.send(json!({"id":4,"type":"set_model","provider":model["provider"],"modelId":model["id"]})).await?;
        if process.next().await?["success"] != true {
            return Err(process::stopped());
        }
    }
    Ok(())
}

/// Handles one Pi event.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<Flow> {
    let TurnContext {
        state, turn, token, ..
    } = *ctx;
    if value["type"] == "extension_error" {
        return Err(error(502, "Pi permission extension failed."));
    }
    if value["type"] == "message_update" && value["assistantMessageEvent"]["type"] == "text_delta" {
        stream.snapshot.text(
            string(&value["assistantMessageEvent"], "delta"),
            None,
            false,
        )?;
    }
    if value["type"] == "extension_ui_request" {
        let allow = if value["method"] == "confirm" && value["title"] == "Minarbot tool approval" {
            let args: Value =
                serde_json::from_str(string(value, "message")).map_err(|_| process::stopped())?;
            approve(
                state,
                string(turn, "id"),
                match string(&args, "toolName") {
                    "bash" | "powershell" => "command",
                    "read" | "write" | "edit" | "grep" | "find" | "ls" => "file",
                    _ => "tool",
                },
                args["input"]["command"].as_str(),
                "Pi: tool approval",
                &args,
                token,
            )
            .await?
        } else {
            false
        };
        process.send(json!({"type":"extension_ui_response","id":value["id"],"confirmed":allow,"cancelled":!allow})).await?;
    }
    if value["type"] == "message_end" && value["message"]["role"] == "assistant" {
        let message = &value["message"];
        if matches!(message["stopReason"].as_str(), Some("error" | "aborted")) {
            return Err(process::stopped());
        }
        if let Some(content) = message["content"].as_array() {
            for block in content {
                if block["type"] == "text" {
                    stream.snapshot.text(string(block, "text"), None, true)?;
                }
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
        stream.snapshot.tool(
            string(value, "toolCallId"),
            string(value, "toolName"),
            if value["type"] == "tool_execution_end" {
                if value["isError"] == true {
                    "failed"
                } else {
                    "completed"
                }
            } else {
                "running"
            },
            &value["args"],
            &value["result"],
        )?;
    }
    if value["type"] == "agent_end" {
        return Ok(Flow::Done);
    }
    Ok(Flow::Next)
}
