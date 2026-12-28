//! Claude Code over stream-json: launch arguments, startup, tool policy and
//! stream events.

use super::approval::{approve, inside, ApprovalOutcome};
use super::execute::{reminder, Flow, Stream, TurnContext};
use super::prepare::Prepared;
use super::sessions::{lost_session, SESSION_MISSING};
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
const CLAUDE_HOST_SHELL: &str = "Bash and mcp__minarbot__run_shell run on this machine as the owner, with their tools, sign-ins and network. Approval follows your permission mode.";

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
        // Other tools that take a command, such as Monitor, run it too.
        _ if args["command"].is_string() => ClaudeTool::Approve("command"),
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
            return lost_session(state, turn, "claude", workspace, id);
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
    let is_guide = ctx.turn["agent"] == crate::mcp::guide::ID;
    let shell = if ctx.host_shell.is_some() {
        CLAUDE_HOST_SHELL.to_owned()
    } else {
        let workspace = if crate::sandbox::SUPPORTED {
            CLAUDE_WORKSPACE_SHELL
        } else {
            "Use Minarbot file tools for workspace tasks."
        };
        format!("{workspace} Native host Bash requires explicit approval.")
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
        // A background call replaces Claude Code's own system prompt, made
        // for tool use it does not have.
        if judging { "--system-prompt" } else { "--append-system-prompt" }.into(),
        if judging {
            instructions.clone()
        } else if is_guide {
            format!("{instructions}\nDiscover tools needed for the task together; reuse loaded tools and their receipts.")
        } else {
            format!("{instructions}\n{shell} Discover tools needed for the task together; reuse loaded tools and their receipts.")
        },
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
    stream.background.claude(value);
    match string(value, "type") {
        "control_request" => control_request(ctx, process, stream, value).await?,
        "stream_event" => stream_event(stream, &value["event"])?,
        "assistant" => assistant(stream, value)?,
        // Claude echoes each message it reads from stdin; steering waits for
        // the command it starts instead.
        _ if compacted(value) => stream.compacted = true,
        "user" if value["isReplay"] == true => (),
        "user" => tool_results(ctx, stream, value)?,
        "command_lifecycle" if value["state"] == "started" => {
            stream.background.replying();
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
            let usage = super::usage::Usage::claude(&value["usage"]);
            stream.usage = match (stream.usage, usage) {
                (Some(old), Some(new)) => Some(old + new),
                (old, new) => new.or(old),
            };
            if stream.steering.pending() {
                stream
                    .steering
                    .late
                    .get_or_insert_with(std::time::Instant::now);
            }
            // Claude Code goes on by itself when background work finishes.
            if stream.background.replied(ctx)? || stream.over() {
                return Ok(Flow::Done);
            }
        }
        _ => (),
    }
    Ok(Flow::Next)
}

/// Answers a permission hook, tool permission or stop hook request.
async fn control_request(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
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
        // A reply that only waits for background work is not the final one.
        let reason = if stream.background.live.is_empty() {
            reminder(state, turn, profile, phase)?
        } else {
            None
        };
        if let Some(reason) = reason {
            stream.snapshot.discard_unverified_reply()?;
            json!({"decision":"block","reason":reason})
        } else {
            json!({})
        }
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
        let is_guide = turn["agent"] == crate::mcp::guide::ID;
        let worker_read_only = !binding.write
            && state
                .database
                .lock()
                .ok()
                .and_then(|guard| {
                    crate::swarm::is_worker_turn(&guard.connection, string(turn, "id")).ok()
                })
                .unwrap_or(false);
        let policy = claude_tool(
            name,
            &args,
            workspace,
            binding.write,
            crate::sandbox::SUPPORTED && !worker_read_only && !is_guide && ctx.host_shell.is_none(),
        );
        let outcome = if judging {
            ApprovalOutcome::BlockedByRule("Background completions cannot use tools.")
        } else {
            match policy {
                ClaudeTool::Allow => ApprovalOutcome::Allowed,
                ClaudeTool::UseWorkspaceShell => {
                    ApprovalOutcome::BlockedByRule(CLAUDE_WORKSPACE_SHELL)
                }
                ClaudeTool::Approve(kind) => {
                    process
                        .unless_gone(approve(
                            state,
                            string(turn, "id"),
                            kind,
                            args["command"].as_str(),
                            &format!("Claude Code: {name}"),
                            &args,
                            token,
                        ))
                        .await??
                }
            }
        };
        let allow = outcome.is_allowed();
        if let ApprovalOutcome::BlockedByRule(rule_reason) = outcome {
            if !matches!(policy, ClaudeTool::UseWorkspaceShell) {
                if let Some(tool_use_id) = input["tool_use_id"]
                    .as_str()
                    .or_else(|| req["tool_use_id"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    stream
                        .rule_blocked
                        .insert(tool_use_id.to_owned(), rule_reason);
                }
            }
        }
        let reason = match policy {
            ClaudeTool::UseWorkspaceShell => CLAUDE_WORKSPACE_SHELL.to_owned(),
            _ => match outcome {
                ApprovalOutcome::Allowed => "Allowed by Minarbot.".to_owned(),
                ApprovalOutcome::DeclinedByOwner => "Declined by the owner in Minarbot.".to_owned(),
                ApprovalOutcome::BlockedByRule(rule_reason) => {
                    format!("Blocked by Minarbot rule (the owner was not asked): {rule_reason}")
                }
            },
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

/// Resets per-message Claude block tracking when a new assistant message starts.
fn begin_claude_message(stream: &mut Stream, raw_id: &str) {
    stream.snapshot.enable_tail_join();
    stream.claude_message = if raw_id.is_empty() {
        stream.claude_message_seq += 1;
        format!("claude-msg-{}", stream.claude_message_seq)
    } else {
        raw_id.to_owned()
    };
    stream.claude_text_indices.clear();
    stream.claude_assistant_text = 0;
}

/// Maps a Claude stream `event["index"]` to the text-block ordinal within the
/// current message so streamed deltas match per-block `assistant` events even
/// when non-text blocks (like `thinking`) precede the text block.
fn stream_text_ordinal(stream: &mut Stream, raw_index: i64) -> usize {
    if let Some(pos) = stream
        .claude_text_indices
        .iter()
        .position(|&idx| idx == raw_index)
    {
        pos
    } else {
        stream.claude_text_indices.push(raw_index);
        stream.claude_text_indices.len() - 1
    }
}

/// Handles one Claude `stream_event` payload.
pub(super) fn stream_event(stream: &mut Stream, event: &Value) -> Result<()> {
    match string(event, "type") {
        "message_start" => {
            begin_claude_message(stream, string(&event["message"], "id"));
        }
        "content_block_start" if event["content_block"]["type"] == "text" => {
            if stream.claude_message.is_empty() {
                begin_claude_message(stream, "");
            }
            if let Some(raw_index) = event["index"].as_i64() {
                let _ = stream_text_ordinal(stream, raw_index);
            }
        }
        "content_block_delta" if event["delta"]["type"] == "text_delta" => {
            if stream.claude_message.is_empty() {
                begin_claude_message(stream, "");
            }
            let raw_index = event["index"].as_i64().unwrap_or(0);
            let ordinal = stream_text_ordinal(stream, raw_index);
            let id = format!("{}:text-{ordinal}", stream.claude_message);
            stream
                .snapshot
                .text(string(&event["delta"], "text"), Some(&id), false)?;
        }
        _ => (),
    }
    Ok(())
}

fn claude_step_kind(name: &str) -> Option<&'static str> {
    match name {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => Some("edit"),
        "Bash" => Some("execute"),
        "Read" | "Glob" | "Grep" | "LS" => Some("read"),
        "WebSearch" => Some("search"),
        "WebFetch" => Some("fetch"),
        _ => None,
    }
}

/// Records the text and tool calls of a complete or per-block assistant message.
pub(super) fn assistant(stream: &mut Stream, value: &Value) -> Result<()> {
    // A subagent's text goes to the agent that started it, not to the reply.
    let subagent = value["parent_tool_use_id"].is_string();
    let raw_id = string(&value["message"], "id");
    if subagent {
        // The reply it interleaves with keeps its place.
    } else if !raw_id.is_empty() && raw_id != stream.claude_message {
        begin_claude_message(stream, raw_id);
    } else if stream.claude_message.is_empty() {
        begin_claude_message(stream, "");
    }
    let msg_id = stream.claude_message.clone();
    if let Some(content) = value["message"]["content"].as_array() {
        let multi = content.len() > 1;
        let mut local_text = 0usize;
        for block in content {
            if block["type"] == "text" && !subagent {
                let ordinal = if multi {
                    let pos = local_text;
                    local_text += 1;
                    stream.claude_assistant_text = stream.claude_assistant_text.max(local_text);
                    pos
                } else {
                    let pos = stream.claude_assistant_text;
                    stream.claude_assistant_text += 1;
                    pos
                };
                let id = format!("{msg_id}:text-{ordinal}");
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
                stream.snapshot.tool_with_kind(
                    string(block, "id"),
                    string(block, "name"),
                    claude_step_kind(string(block, "name")),
                    "running",
                    &block["input"],
                    &Value::Null,
                )?;
            }
        }
    }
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
                let tool_use_id = string(block, "tool_use_id");
                let blocked = stream.rule_blocked.remove(tool_use_id);
                let is_blocked = blocked.is_some();
                let (state_label, result) = match blocked {
                    Some(reason) => ("blocked", json!({"blockedByRule": true, "reason": reason})),
                    None if block["is_error"] == true => ("failed", block["content"].clone()),
                    None => ("completed", block["content"].clone()),
                };
                stream.snapshot.tool_with_kind(
                    tool_use_id,
                    &name,
                    claude_step_kind(&name),
                    state_label,
                    &Value::Null,
                    &result,
                )?;
                if !is_blocked {
                    if let Some(command) =
                        command.or_else(|| (name == "Read").then(|| "cat file".into()))
                    {
                        let guard = state.database.lock().map_err(|_| Failure::storage())?;
                        turns::harness::command(
                            &guard.connection,
                            string(turn, "id"),
                            tool_use_id,
                            &redact(&command, &ctx.secrets, false),
                            Some(if block["is_error"] == true { 1 } else { 0 }),
                            false,
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether `value` is Claude Code's notice that it summarized the session.
pub(super) fn compacted(value: &Value) -> bool {
    value["type"] == "system" && value["subtype"] == "compact_boundary"
}
