//! Claude Code over stream-json: launch arguments, startup, tool policy and
//! stream events.

use super::approval::{approve, inside};
use super::execute::{reminder, Flow, Stream, TurnContext};
use super::prepare::Prepared;
use super::sessions::{forget_session, SESSION_MISSING};
use crate::data::{error, string};
use crate::harness::{
    process::{self, Process},
    Result,
};
use crate::mcp::{codegraph, secrets::redact};
use crate::{turns, web::Failure, AppState};
use serde_json::{json, Value};
use std::path::Path;

const CLAUDE_WORKSPACE_SHELL: &str = "Use mcp__minarbot__run_shell for workspace commands. If needed, load it first with ToolSearch (select:mcp__minarbot__run_shell). Use workspace-relative paths or a relative cwd. The sandbox has no host credentials or network.";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ClaudeTool {
    Allow,
    UseWorkspaceShell,
    Approve(&'static str),
}

pub(super) fn claude_tool(
    name: &str,
    args: &Value,
    workspace: &Path,
    writable: bool,
    workspace_shell: bool,
) -> ClaudeTool {
    match name {
        "Bash" if workspace_shell && args["dangerouslyDisableSandbox"] != true => {
            ClaudeTool::UseWorkspaceShell
        }
        "Bash" => ClaudeTool::Approve("command"),
        "WebFetch" | "WebSearch" => ClaudeTool::Approve("network"),
        "ToolSearch" | "TodoWrite" => ClaudeTool::Allow,
        // Minarbot tools enforce workspace grants and approvals on the server.
        name if name.starts_with("mcp__minarbot__") => ClaudeTool::Allow,
        "Read" | "Glob" | "Grep" | "LS" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            let read = matches!(name, "Read" | "Glob" | "Grep" | "LS");
            let path = args["file_path"].as_str().or(args["path"].as_str());
            let glob_outside = name == "Glob"
                && args["pattern"].as_str().is_some_and(|p| {
                    Path::new(p).is_absolute() || p.split('/').any(|part| part == "..")
                });
            if (read || writable)
                && !glob_outside
                && path
                    .or(read.then_some("."))
                    .is_some_and(|p| inside(workspace, p))
            {
                ClaudeTool::Allow
            } else {
                ClaudeTool::Approve("file")
            }
        }
        _ => ClaudeTool::Approve("tool"),
    }
}

/// The failure of a Claude Code error `result`. A `--resume` of a
/// conversation Claude no longer has forgets the saved session and fails with
/// [`SESSION_MISSING`], so the turn can run again in a new conversation.
fn claude_failure(
    state: &AppState,
    turn: &Value,
    workspace: &Path,
    saved: Option<&str>,
    value: &Value,
    secrets: &[String],
) -> Result<Failure> {
    if value["startup_failure_reason"] == "resume_target_not_found" {
        if let Some(id) = saved {
            forget_session(state, turn, "claude", workspace, id)?;
        }
        return Ok(Failure::new(
            502,
            SESSION_MISSING,
            "Claude Code could not find the saved conversation.",
        ));
    }
    // Claude reports failures such as "Not logged in" as the result text, and
    // startup failures in `errors`.
    let mut reason = string(value, "result").trim().to_owned();
    if reason.is_empty() {
        reason = value["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ");
    }
    let reason = crate::turns::diagnostics::text(reason.trim(), secrets);
    if reason.is_empty() {
        return Ok(process::stopped());
    }
    let reason: String = reason.chars().take(500).collect();
    Ok(error(502, format!("Claude Code: {reason}")))
}

/// The command line for a Claude Code turn.
pub(super) fn args(
    ctx: &TurnContext<'_>,
    prepared: &Prepared,
    session: &str,
) -> Result<Vec<String>> {
    let TurnContext {
        runtime, judging, ..
    } = *ctx;
    let Prepared {
        native_model,
        instructions,
        codegraph,
        ..
    } = prepared;
    let (saved, model_options) = (&ctx.saved, &ctx.model_options);
    let shim = std::env::current_exe().map_err(|_| Failure::storage())?;
    let mut mcp =
        json!({"mcpServers":{"minarbot":{"type":"stdio","command":shim,"args":["--mcp-stdio"]}}});
    codegraph::Server::configure(codegraph.as_ref(), runtime, &mut mcp);
    let shell = if crate::platform::LINUX_SANDBOX {
        CLAUDE_WORKSPACE_SHELL
    } else {
        "Use Minarbot file tools for workspace tasks."
    };
    let mut args = [
        "--print",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
        "--permission-mode",
        "default",
        "--setting-sources",
        "",
        "--strict-mcp-config",
    ]
    .map(str::to_owned)
    .to_vec();
    if judging {
        mcp = json!({"mcpServers":{}});
        args.extend([
            "--tools".into(),
            String::new(),
            "--no-session-persistence".into(),
        ]);
    }
    args.extend([
        "--append-system-prompt".into(),
        if judging {instructions.clone()} else {format!("{instructions}\n{shell} Native host Bash requires explicit approval. Discover tools needed for the task together; reuse loaded tools and their receipts.")},
        "--mcp-config".into(),
        mcp.to_string(),
    ]);
    if codegraph.is_some() {
        args.extend(["--allowedTools".into(), "mcp__codegraph__*".into()]);
    }
    args.extend([
        if saved.is_some() {
            "--resume".into()
        } else {
            "--session-id".into()
        },
        session.to_owned(),
    ]);
    if !native_model.is_empty() {
        args.extend(["--model".into(), native_model.clone()]);
    }
    if let Some(effort) = model_options["effort"].as_str() {
        args.extend(["--effort".into(), effort.into()]);
    }
    if model_options["fastMode"] == true || model_options["fast"] == true {
        args.extend(["--settings".into(), json!({"fastMode":true}).to_string()]);
    }
    Ok(args)
}

/// Initializes Claude Code with fail-closed permission hooks.
pub(super) async fn start(ctx: &TurnContext<'_>, process: &mut Process) -> Result<()> {
    let TurnContext { state, turn, .. } = *ctx;
    let workspace = &ctx.binding.directory;
    // Claude can exit at startup, before it reads the initialize request,
    // and explain why on stdout. Read that answer before reporting a failed
    // write.
    let sent = process.send(json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize","hooks":{"PreToolUse":[{"hookCallbackIds":["approval"],"onFailure":"block"}],"Stop":[{"hookCallbackIds":["stop"]}]}}})).await;
    loop {
        let value = match process.next().await {
            Ok(value) => value,
            Err(failure) => return Err(sent.err().unwrap_or(failure)),
        };
        if value["type"] == "control_response"
            && (value["response"]["subtype"] != "success"
                || value["response"]["response"]["hook_on_failure_supported"] != true)
        {
            return Err(error(502,"Claude Code lacks fail-closed permission hooks. Update the host executable before using this runtime."));
        }
        if value["type"] == "control_response" && value["response"]["request_id"] == "init" {
            break;
        }
        // Claude answers a `--resume` of a missing conversation with an
        // error result before the initialize response, then exits.
        if value["type"] == "result" {
            return Err(claude_failure(
                state,
                turn,
                workspace,
                ctx.saved.as_deref(),
                &value,
                &ctx.secrets,
            )?);
        }
    }
    Ok(())
}

/// Handles one Claude Code stream message.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    value: &Value,
) -> Result<Flow> {
    let TurnContext { state, turn, .. } = *ctx;
    let workspace = &ctx.binding.directory;
    match string(value, "type") {
        "control_request" => control_request(ctx, process, value).await?,
        "stream_event" => {
            let event = &value["event"];
            if event["type"] == "message_start" {
                stream.claude_message = string(&event["message"], "id").into();
            }
            if event["type"] == "content_block_delta" && event["delta"]["type"] == "text_delta" {
                let id = (!stream.claude_message.is_empty())
                    .then(|| format!("{}:{}", stream.claude_message, event["index"]));
                stream
                    .snapshot
                    .text(string(&event["delta"], "text"), id.as_deref(), false)?;
            }
        }
        "assistant" => assistant(stream, value)?,
        // Claude echoes each message it reads from stdin; steering waits for
        // the command it starts instead.
        "user" if value["isReplay"] == true => (),
        "user" => tool_results(ctx, stream, value)?,
        "command_lifecycle" if value["state"] == "started" => {
            super::steer::answered(ctx, stream, string(value, "command_uuid"), true)?;
        }
        "result" => {
            if value["subtype"] != "success" || value["is_error"] == true {
                return Err(claude_failure(
                    state,
                    turn,
                    workspace,
                    ctx.saved.as_deref(),
                    value,
                    &ctx.secrets,
                )?);
            }
            // A message sent as the reply finished starts one more reply.
            let add = |old: Option<i64>, new: Option<i64>| match (old, new) {
                (Some(old), Some(new)) => Some(old + new),
                (old, new) => new.or(old),
            };
            stream.usage = [
                add(stream.usage[0], value["usage"]["input_tokens"].as_i64()),
                add(stream.usage[1], value["usage"]["output_tokens"].as_i64()),
            ];
            if stream.steering.pending() {
                stream
                    .steering
                    .late
                    .get_or_insert_with(std::time::Instant::now);
                return Ok(Flow::Next);
            }
            return Ok(Flow::Done);
        }
        _ => (),
    }
    Ok(Flow::Next)
}

/// Answers a permission hook, tool permission or stop hook request.
async fn control_request(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    value: &Value,
) -> Result<()> {
    let TurnContext {
        state,
        turn,
        profile,
        phase,
        token,
        judging,
        binding,
        ..
    } = *ctx;
    let workspace = &binding.directory;
    let req = &value["request"];
    let input = &req["input"];
    let result = if input["hook_event_name"] == "Stop" {
        reminder(state, turn, profile, phase)?
            .map(|reason| json!({"decision":"block","reason":reason}))
            .unwrap_or(json!({}))
    } else if req["subtype"] == "hook_callback" || req["subtype"] == "can_use_tool" {
        let name = input["tool_name"]
            .as_str()
            .or(req["tool_name"].as_str())
            .unwrap_or("");
        let args = input
            .get("tool_input")
            .or(req.get("input"))
            .cloned()
            .unwrap_or(json!({}));
        let policy = claude_tool(
            name,
            &args,
            workspace,
            binding.write,
            crate::platform::LINUX_SANDBOX,
        );
        let allow = !judging
            && match policy {
                ClaudeTool::Allow => true,
                ClaudeTool::UseWorkspaceShell => false,
                ClaudeTool::Approve(kind) => {
                    approve(
                        state,
                        string(turn, "id"),
                        kind,
                        args["command"].as_str(),
                        &format!("Claude Code: {name}"),
                        &args,
                        token,
                    )
                    .await?
                }
            };
        let reason = match policy {
            ClaudeTool::UseWorkspaceShell => CLAUDE_WORKSPACE_SHELL,
            _ if allow => "Allowed by Minarbot.",
            _ => "Not allowed in Minarbot.",
        };
        if req["subtype"] == "can_use_tool" {
            if allow {
                json!({"behavior":"allow","updatedInput":args})
            } else {
                json!({"behavior":"deny","message":reason})
            }
        } else {
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":if allow{"allow"}else{"deny"},"permissionDecisionReason":reason}})
        }
    } else {
        json!({})
    };
    process.send(json!({"type":"control_response","response":{"subtype":"success","request_id":value["request_id"],"response":result}})).await?;
    Ok(())
}

/// Records the text and tool calls of a complete assistant message.
fn assistant(stream: &mut Stream, value: &Value) -> Result<()> {
    if let Some(content) = value["message"]["content"].as_array() {
        for (index, block) in content.iter().enumerate() {
            if block["type"] == "text" {
                let id = format!("{}:{index}", string(&value["message"], "id"));
                stream
                    .snapshot
                    .text(string(block, "text"), Some(&id), true)?;
            }
            if block["type"] == "tool_use" {
                stream.claude_tools.insert(
                    string(block, "id").into(),
                    (
                        string(block, "name").into(),
                        (block["name"] == "Bash")
                            .then(|| string(&block["input"], "command").to_owned()),
                    ),
                );
                stream.snapshot.tool(
                    string(block, "id"),
                    string(block, "name"),
                    "running",
                    &block["input"],
                    &Value::Null,
                )?;
            }
        }
    }
    stream.claude_message.clear();
    Ok(())
}

/// Records the results of the tool calls in a user message.
fn tool_results(ctx: &TurnContext<'_>, stream: &mut Stream, value: &Value) -> Result<()> {
    let TurnContext { state, turn, .. } = *ctx;
    if let Some(content) = value["message"]["content"].as_array() {
        for block in content {
            if block["type"] == "tool_result" {
                let Some((name, command)) =
                    stream.claude_tools.remove(string(block, "tool_use_id"))
                else {
                    continue;
                };
                stream.snapshot.tool(
                    string(block, "tool_use_id"),
                    &name,
                    if block["is_error"] == true {
                        "failed"
                    } else {
                        "completed"
                    },
                    &Value::Null,
                    &block["content"],
                )?;
                if let Some(command) =
                    command.or_else(|| (name == "Read").then(|| "cat file".into()))
                {
                    let guard = state.database.lock().map_err(|_| Failure::storage())?;
                    turns::harness::command(
                        &guard.connection,
                        string(turn, "id"),
                        string(block, "tool_use_id"),
                        &redact(&command, &ctx.secrets, false),
                        Some(if block["is_error"] == true { 1 } else { 0 }),
                        false,
                    )?;
                }
            }
        }
    }
    Ok(())
}
