//! Fake Antigravity (`agy`) ACP stdio peer.
//!
//! Emulates `--version`, `--help`, and `agy acp` JSON-RPC 2.0 session lifecycle:
//! `initialize`, `authenticate`, `session/list`, `session/new`, `session/load`,
//! `session/set_mode`, `session/set_model`, `session/prompt`,
//! `session/request_permission`, and `session/cancel`.

use super::{Args, Out, Result};
use serde_json::{json, Value};
use std::{
    fs::OpenOptions,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

fn append_log(dir: Option<&Path>, entry: &Value) {
    let path = match dir {
        Some(dir) => dir.join("agy-log.jsonl"),
        None => PathBuf::from("agy-log.jsonl"),
    };
    // One write per line, so a test reading the log never sees half an entry.
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(format!("{entry}\n").as_bytes());
    }
}

/// The folder where fake Antigravity records the sessions it started: a
/// `session/load` of one it has no record of fails as `agy` does.
fn sessions(workspace: Option<&Path>) -> PathBuf {
    workspace
        .unwrap_or(Path::new("."))
        .join("fake-agy-sessions")
}

fn available_models() -> Value {
    json!({
        "currentModelId": "gemini-4-neon-high",
        "availableModels": [
            {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)"},
            {"modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon (Medium)"}
        ]
    })
}

fn available_modes() -> Value {
    json!({
        "currentModeId": "default",
        "availableModes": [
            {"id": "default", "name": "Default", "description": "Ask before edits and commands."},
            {"id": "auto", "name": "Auto", "description": "Approve safe edits and commands."}
        ]
    })
}

pub async fn main(args: Args) -> Result<ExitCode> {
    if args.has("--version") {
        println!("agy 1.5.25");
        return Ok(ExitCode::SUCCESS);
    }
    if args.has("--help") || args.has("-h") || args.nth(1) == Some("help") {
        println!(
            "Usage: agy <command> [options]\n\nCommands:\n  acp     Run Agent Client Protocol server\n  models  List available models\n\nOptions:\n  --acp               Run ACP stdio server\n  --experimental-acp  Run experimental ACP stdio server"
        );
        return Ok(ExitCode::SUCCESS);
    }
    if args.nth(1) == Some("models") {
        print!("anthropic/claude-sonnet-4-5\nopenai/gpt-5.4\n");
        return Ok(ExitCode::SUCCESS);
    }
    let is_acp = args.nth(1) == Some("acp")
        || args.has("acp")
        || args.has("--acp")
        || args.has("--experimental-acp");
    if !is_acp {
        return Err(format!("unexpected agy arguments: {:?}", args.0).into());
    }
    if args.has("--login") {
        println!("Open this link in a browser to log in with Google:");
        println!("https://accounts.google.com/o/oauth2/auth?client_id=fake-antigravity");
        let mut line = String::new();
        let _ = io::stdin().lock().read_line(&mut line);
        return Ok(ExitCode::SUCCESS);
    }

    let out = Out::default();
    let signed_out = std::env::var("FAKE_AGY_SIGNED_OUT").is_ok_and(|v| v == "1");
    let mut authenticated = !signed_out;
    let mut workspace: Option<PathBuf> = None;
    let mut current_session = String::new();
    let mut mcp_servers = Value::Null;
    let mut current_model = args
        .value("--model")
        .unwrap_or_else(|| String::from("gemini-4-neon-high"));
    let mut counter: u64 = 0;

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    while let Some(line) = lines.next() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = serde_json::from_str(&line)?;
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];

        match method {
            "initialize" => {
                if let Some(id) = id {
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.25"},
                            "agentCapabilities": {"loadSession": true}
                        }
                    }));
                }
            }
            "authenticate" => {
                let method_id = params["methodId"].as_str().unwrap_or("");
                let key_ok = method_id != "gemini-api-key"
                    || std::env::var("GEMINI_API_KEY").is_ok_and(|v| !v.is_empty());
                if signed_out || !key_ok {
                    if let Some(id) = id {
                        out.send(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "Authentication required"}
                        }));
                    }
                } else {
                    authenticated = true;
                    if let Some(id) = id {
                        out.send(&json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                    }
                }
            }
            "session/list" => {
                if let Some(id) = id {
                    if !authenticated {
                        out.send(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "Authentication required"}
                        }));
                    } else {
                        out.send(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"sessions": []}
                        }));
                    }
                }
            }
            "session/new" | "session/load" => {
                if let Some(id) = id {
                    if !authenticated {
                        out.send(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": "Authentication required"}
                        }));
                        continue;
                    }
                    if let Some(cwd) = params["cwd"].as_str() {
                        workspace = Some(PathBuf::from(cwd));
                    }
                    counter += 1;
                    let session_id = params["sessionId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            format!("fake-agy-session-{}-{counter}", std::process::id())
                        });
                    let record = sessions(workspace.as_deref()).join(&session_id);
                    if method == "session/load" && !record.exists() {
                        // As `agy` 1.5 answers a session it does not have.
                        out.send(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32002, "message": format!("Session not found: {session_id}")}
                        }));
                        continue;
                    }
                    if let Some(folder) = record.parent() {
                        let _ = std::fs::create_dir_all(folder);
                    }
                    let _ = std::fs::write(&record, "");
                    current_session.clone_from(&session_id);
                    mcp_servers = params["mcpServers"].clone();
                    append_log(
                        workspace.as_deref(),
                        &json!({
                            "event": method,
                            "sessionId": session_id,
                            "mcpServers": params["mcpServers"]
                        }),
                    );
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": session_id,
                            "models": available_models(),
                            "modes": available_modes()
                        }
                    }));
                }
            }
            "session/set_mode" => {
                append_log(
                    workspace.as_deref(),
                    &json!({"event": "session/set_mode", "modeId": params["modeId"]}),
                );
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                }
            }
            "session/set_model" => {
                if let Some(model_id) = params["modelId"].as_str() {
                    current_model = model_id.to_owned();
                }
                append_log(
                    workspace.as_deref(),
                    &json!({"event": "session/set_model", "modelId": current_model}),
                );
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                }
            }
            "session/set_config_option" => {
                if params["configId"] == "model" {
                    if let Some(model_id) = params["value"].as_str() {
                        current_model = model_id.to_owned();
                    }
                }
                append_log(
                    workspace.as_deref(),
                    &json!({
                        "event": "session/set_config_option",
                        "configId": params["configId"],
                        "value": params["value"]
                    }),
                );
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                }
            }
            "session/prompt" => {
                let Some(prompt_id) = id else {
                    continue;
                };
                let text = params["prompt"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                append_log(
                    workspace.as_deref(),
                    &json!({
                        "event": "session/prompt",
                        "sessionId": current_session,
                        "model": current_model,
                        "text": text
                    }),
                );

                if text.contains("check-own-mcp-tool") {
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": "perm-own-1",
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": current_session,
                            "toolCall": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": "call_own_1",
                                "name": "mcp_minarbot_list_skills",
                                "kind": "other",
                                "title": "Run mcp_minarbot_list_skills",
                                "rawInput": {}
                            },
                            "options": [
                                {"optionId": "allow", "name": "Allow once", "kind": "allow_once"},
                                {"optionId": "reject", "name": "Reject once", "kind": "reject_once"}
                            ]
                        }
                    }));
                    let mut decision = String::from("missing");
                    for next in lines.by_ref() {
                        let next = next?;
                        if next.trim().is_empty() {
                            continue;
                        }
                        let reply: Value = serde_json::from_str(&next)?;
                        if reply["id"] == "perm-own-1" {
                            decision = reply["result"]["outcome"]["optionId"]
                                .as_str()
                                .unwrap_or("cancelled")
                                .to_owned();
                            break;
                        }
                    }
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": current_session,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": format!("own-mcp-decision:{decision}.")}
                            }
                        }
                    }));
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": prompt_id,
                        "result": {"stopReason": "end_turn"}
                    }));
                } else if text.contains("probe-sandbox-network") {
                    let report = super::sandbox_probe::report(&mcp_servers[0]);
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": current_session,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": report.to_string()}
                            }
                        }
                    }));
                    out.send(&json!({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}}));
                } else if text.contains("hold-until-cancel") {
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": current_session,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": "Working on task. "}
                            }
                        }
                    }));
                    for next in lines.by_ref() {
                        let next = next?;
                        if next.trim().is_empty() {
                            continue;
                        }
                        let incoming: Value = serde_json::from_str(&next)?;
                        if incoming["method"] == "session/cancel" {
                            append_log(
                                workspace.as_deref(),
                                &json!({
                                    "event": "session/cancel",
                                    "sessionId": incoming["params"]["sessionId"]
                                }),
                            );
                            out.send(&json!({
                                "jsonrpc": "2.0",
                                "id": prompt_id,
                                "result": {"stopReason": "cancelled"}
                            }));
                            break;
                        }
                    }
                } else if text.contains("Complete the memory request in JSON.") {
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": current_session,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": r#"{"facts":[]}"#
                                }
                            }
                        }
                    }));
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": prompt_id,
                        "result": {"stopReason": "end_turn"}
                    }));
                } else {
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": current_session,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": format!("agy({current_model}) answered.")
                                }
                            }
                        }
                    }));
                    out.send(&json!({
                        "jsonrpc": "2.0",
                        "id": prompt_id,
                        "result": {"stopReason": "end_turn"}
                    }));
                }
            }
            _ => {}
        }
    }
    Ok(ExitCode::SUCCESS)
}
