//! Fake Pi (`pi`) `--mode rpc` JSON-lines stdio peer.
//!
//! Emulates `--version`, `--help`, `--list-models`, and `--mode rpc` commands:
//! `get_state`, `get_commands`, `get_available_models`, `set_model`,
//! `set_thinking_level`, and `prompt`.

use super::{Args, Out, Result};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead},
    process::ExitCode,
};

fn available_models() -> Value {
    json!([
        {
            "id": "gpt-6.2-sol",
            "name": "GPT-6.2 Sol",
            "provider": "openai-codex",
            "reasoning": true
        },
        {
            "id": "qwen4-35b",
            "name": "Qwen4 35B",
            "provider": "qwen-basalt",
            "reasoning": true
        }
    ])
}

pub async fn main(args: Args) -> Result<ExitCode> {
    if args.has("--version") || args.has("-v") {
        println!("1.9.0");
        return Ok(ExitCode::SUCCESS);
    }
    if args.has("--help") || args.has("-h") || args.nth(1) == Some("help") {
        println!(
            "Usage: pi [options]\n\nOptions:\n  --mode <mode>    Execution mode (interactive, print, rpc)\n  --list-models    List configured models\n  --version        Show version"
        );
        return Ok(ExitCode::SUCCESS);
    }
    if args.has("--list-models") {
        println!("provider  model  context  max-out  thinking  images");
        println!("openai-codex  gpt-6.2-sol  500K  128K  yes  yes");
        println!("qwen-basalt  qwen4-35b  524.3K  32.8K  yes  yes");
        return Ok(ExitCode::SUCCESS);
    }
    if args.value("--mode").as_deref() != Some("rpc") {
        return Err(format!("unexpected pi arguments: {:?}", args.0).into());
    }

    let out = Out::default();
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = serde_json::from_str(&line)?;
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let kind = msg["type"].as_str().unwrap_or("");

        match kind {
            "get_state" => {
                out.send(&json!({
                    "id": id,
                    "type": "response",
                    "command": "get_state",
                    "success": true,
                    "data": {
                        "model": {
                            "id": "gpt-6.2-sol",
                            "name": "GPT-6.2 Sol",
                            "provider": "openai-codex",
                            "reasoning": true
                        },
                        "thinkingLevel": "high",
                        "sessionId": "fake-pi-session"
                    }
                }));
            }
            "get_commands" => {
                out.send(&json!({
                    "id": id,
                    "type": "response",
                    "command": "get_commands",
                    "success": true,
                    "data": {"commands": []}
                }));
            }
            "get_available_models" => {
                out.send(&json!({
                    "id": id,
                    "type": "response",
                    "command": "get_available_models",
                    "success": true,
                    "data": {"models": available_models()}
                }));
            }
            "set_model" => {
                out.send(&json!({
                    "id": id,
                    "type": "response",
                    "command": "set_model",
                    "success": true,
                    "data": {}
                }));
            }
            "set_thinking_level" | "steer" | "follow_up" | "abort" => {
                out.send(&json!({
                    "id": id,
                    "type": "response",
                    "command": kind,
                    "success": true,
                    "data": {}
                }));
            }
            "prompt" => {
                let _prompt_message = msg["message"].as_str().unwrap_or("");
                let reply = std::env::var("FAKE_PI_REPLY")
                    .ok()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "Pi fake reply.".into());
                let content = json!([{"type": "text", "text": reply}]);
                let usage = json!({
                    "input": 12,
                    "output": 8,
                    "cacheRead": 0,
                    "cacheWrite": 0
                });
                out.send(&json!({
                    "type": "message_update",
                    "assistantMessageEvent": {
                        "type": "text_delta",
                        "delta": reply
                    }
                }));
                out.send(&json!({
                    "type": "message_end",
                    "role": "assistant",
                    "stopReason": "stop",
                    "content": content,
                    "usage": usage,
                    "message": {
                        "role": "assistant",
                        "stopReason": "stop",
                        "content": content,
                        "usage": usage
                    }
                }));
                out.send(&json!({"type": "agent_end"}));
            }
            _ => {}
        }
    }
    Ok(ExitCode::SUCCESS)
}
