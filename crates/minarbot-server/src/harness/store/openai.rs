//! In-process OpenAI-compatible `/chat/completions` runner with live SSE
//! streaming and tool execution against Minarbot's MCP server.

use super::{
    execute::{finish, reminder, Launch, TurnContext},
    usage::Usage,
};
use crate::{
    data::{
        error, one,
        provider_instances::openai::{
            detect_backend, normalized_base, OpenAiBackend, ENV_API_KEY, ENV_DEFAULT_MODEL,
            ENV_STREAM,
        },
        string,
    },
    harness::{config::TurnClock, snapshot::Snapshot, Result},
    mcp::secrets::redact,
    web::Failure,
};
use axum::{body::Body, http::Request};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_TOOL_BUDGET: usize = 32;

#[derive(Default)]
struct ToolCallDraft {
    id: String,
    name: String,
    arguments: String,
}

struct CompletionRound {
    content: String,
    tool_calls: Vec<(String, String, String)>,
    usage: Option<Usage>,
}

fn clean_messages(messages: &[Value], secrets: &[String]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for raw in messages {
        // A replayed tool call goes as text that names the tool, its
        // arguments and its answer: the endpoint never saw these calls.
        if raw["role"] == "tool" || raw["tool_calls"].is_array() {
            let role = if raw["role"] == "tool" {
                "user"
            } else {
                "assistant"
            };
            let text = redact(&super::prepare::render(raw), secrets, false);
            out.push(json!({"role": role, "content": text}));
            continue;
        }
        let role = match string(raw, "role") {
            "system" | "user" | "assistant" => string(raw, "role"),
            _ => "user",
        };
        let content = match &raw["content"] {
            Value::String(text) => Value::String(redact(text, secrets, false)),
            Value::Array(parts) => Value::Array(
                parts
                    .iter()
                    .map(|part| {
                        if let Some(text) = part["text"].as_str() {
                            let mut copy = part.clone();
                            copy["text"] = Value::String(redact(text, secrets, false));
                            copy
                        } else {
                            part.clone()
                        }
                    })
                    .collect(),
            ),
            other if other.is_null() => Value::String(String::new()),
            other => Value::String(redact(&other.to_string(), secrets, false)),
        };
        out.push(json!({"role": role, "content": content}));
    }
    out
}

async fn mcp_call(ctx: &TurnContext<'_>, method: &str, params: Value) -> Result<Value> {
    let payload = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    }))
    .map_err(|_| Failure::storage())?;
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", format!("Bearer {}", ctx.token))
        .header("content-type", "application/json")
        .body(Body::from(payload))
        .map_err(|_| Failure::storage())?;
    let response = crate::mcp::server::rpc(ctx.state, request).await?;
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|_| Failure::storage())?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::storage())
}

async fn discover_openai_tools(ctx: &TurnContext<'_>) -> Result<Vec<Value>> {
    if ctx.judging || ctx.token.is_empty() {
        return Ok(Vec::new());
    }
    let reply = mcp_call(ctx, "tools/list", json!({})).await?;
    let Some(tools) = reply["result"]["tools"].as_array() else {
        return Ok(Vec::new());
    };
    Ok(tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool["name"],
                    "description": tool["description"],
                    "parameters": tool["inputSchema"],
                }
            })
        })
        .collect())
}

fn turn_paused(ctx: &TurnContext<'_>) -> Result<bool> {
    if ctx.memory {
        return Ok(false);
    }
    let guard = ctx.state.database.lock().map_err(|_| Failure::storage())?;
    Ok(one(
        &guard.connection,
        "SELECT status,paused FROM turns WHERE id=?",
        [string(ctx.turn, "id")],
    )?
    .is_some_and(|row| row["status"] != "running" || row["paused"] == 1))
}

fn parse_json_round(
    payload: &Value,
    snapshot: &mut Snapshot,
    seg_id: &str,
) -> Result<CompletionRound> {
    let usage = Usage::openai(&payload["usage"]);
    let message = &payload["choices"][0]["message"];
    let content = match &message["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    let mut tool_calls = Vec::new();
    if let Some(calls) = message["tool_calls"].as_array() {
        for (idx, call) in calls.iter().enumerate() {
            let id = call["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{idx}"));
            let name = string(&call["function"], "name").to_owned();
            let args = call["function"]["arguments"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| call["function"]["arguments"].to_string());
            if !name.is_empty() {
                tool_calls.push((id, name, args));
            }
        }
    }
    if tool_calls.is_empty() && !content.is_empty() {
        snapshot.text(&content, Some(seg_id), false)?;
    }
    Ok(CompletionRound {
        content,
        tool_calls,
        usage,
    })
}

fn apply_sse_data(
    line: &str,
    content: &mut String,
    drafts: &mut BTreeMap<usize, ToolCallDraft>,
    usage: &mut Option<Usage>,
    snapshot: &mut Snapshot,
    seg_id: &str,
) -> Result<()> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(());
    }
    let Ok(chunk) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(());
    };
    if let Some(u) = Usage::openai(&chunk["usage"]) {
        *usage = Some(u);
    }
    let Some(choices) = chunk["choices"].as_array() else {
        return Ok(());
    };
    let Some(choice) = choices.first() else {
        return Ok(());
    };
    let delta = &choice["delta"];
    if let Some(calls) = delta["tool_calls"].as_array() {
        for (pos, tc) in calls.iter().enumerate() {
            let idx = tc["index"].as_u64().map_or(pos, |i| i as usize);
            let entry = drafts.entry(idx).or_default();
            if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                entry.id = id.to_owned();
            }
            if let Some(name) = tc["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                entry.name.push_str(name);
            }
            if let Some(args) = tc["function"]["arguments"].as_str() {
                entry.arguments.push_str(args);
            }
        }
    }
    if let Some(text) = delta["content"].as_str().filter(|s| !s.is_empty()) {
        content.push_str(text);
        if drafts.is_empty() {
            snapshot.text(text, Some(seg_id), false)?;
        }
    }
    Ok(())
}

fn apply_reasoning_effort(body: &mut Value, backend: OpenAiBackend, effort: &str) {
    let effort = effort.trim().to_ascii_lowercase();
    if effort.is_empty() {
        return;
    }
    match backend {
        OpenAiBackend::Vllm => {
            if effort == "none" {
                body["chat_template_kwargs"] = json!({"enable_thinking": false});
            } else {
                let mapped = if effort == "minimal" {
                    "low"
                } else {
                    effort.as_str()
                };
                body["reasoning_effort"] = json!(mapped);
                body["chat_template_kwargs"] = json!({"enable_thinking": true});
            }
        }
        OpenAiBackend::LlamaCpp => {
            if effort == "none" {
                body["reasoning_effort"] = json!("none");
                body["chat_template_kwargs"] = json!({"enable_thinking": false});
            } else {
                let mapped = if effort == "minimal" {
                    "low"
                } else {
                    effort.as_str()
                };
                body["reasoning_effort"] = json!(mapped);
                body["chat_template_kwargs"] = json!({"enable_thinking": true});
            }
        }
        OpenAiBackend::Ollama => {
            let mapped = if effort == "minimal" {
                "low"
            } else {
                effort.as_str()
            };
            body["reasoning_effort"] = json!(mapped);
        }
        OpenAiBackend::Generic => {
            body["reasoning_effort"] = json!(effort);
        }
    }
}

async fn send_round(
    client: &reqwest::Client,
    url: &str,
    api_key: Option<&str>,
    body: &Value,
    snapshot: &mut Snapshot,
    seg_id: &str,
    clock: Option<&TurnClock>,
) -> Result<CompletionRound> {
    let mut attempt_body = body.clone();
    let mut resp = loop {
        let mut req = client.post(url).json(&attempt_body);
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|_| {
            error(
                502,
                "Could not reach the OpenAI-compatible /chat/completions endpoint.",
            )
        })?;
        let status = resp.status();
        if matches!(
            status,
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::UNPROCESSABLE_ENTITY
        ) {
            if attempt_body
                .as_object_mut()
                .is_some_and(|m| m.remove("chat_template_kwargs").is_some())
            {
                continue;
            }
            if attempt_body
                .as_object_mut()
                .is_some_and(|m| m.remove("reasoning_effort").is_some())
            {
                continue;
            }
        }
        break resp;
    };
    if let Some(clock) = clock {
        clock.activity();
    }
    let status = resp.status();
    if !status.is_success() {
        let detail = resp
            .bytes()
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| {
                v["error"]["message"]
                    .as_str()
                    .or_else(|| v["message"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(error(
            502,
            format!("OpenAI-compatible model call failed ({detail})."),
        ));
    }
    let is_sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream"));
    if !is_sse {
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| error(502, "Failed reading OpenAI-compatible model response."))?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(error(502, "OpenAI-compatible response exceeded 8 MiB."));
        }
        let text = String::from_utf8_lossy(&bytes);
        if !text.trim_start().starts_with("data:") {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| error(502, "OpenAI-compatible endpoint returned invalid JSON."))?;
            return parse_json_round(&value, snapshot, seg_id);
        }
        let mut content = String::new();
        let mut drafts = BTreeMap::new();
        let mut usage = None;
        for line in text.lines() {
            if let Some(data) = line.trim_start().strip_prefix("data:") {
                apply_sse_data(
                    data,
                    &mut content,
                    &mut drafts,
                    &mut usage,
                    snapshot,
                    seg_id,
                )?;
            }
        }
        let tool_calls = drafts
            .into_iter()
            .filter(|(_, d)| !d.name.is_empty())
            .map(|(idx, d)| {
                let id = if d.id.is_empty() {
                    format!("call_{idx}")
                } else {
                    d.id
                };
                (id, d.name, d.arguments)
            })
            .collect();
        return Ok(CompletionRound {
            content,
            tool_calls,
            usage,
        });
    }

    let mut buffer = String::new();
    let mut content = String::new();
    let mut drafts = BTreeMap::new();
    let mut usage = None;
    let mut total_bytes = 0usize;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| error(502, "OpenAI-compatible stream interrupted."))?
    {
        if let Some(clock) = clock {
            clock.activity();
        }
        total_bytes += chunk.len();
        if total_bytes > 8 * 1024 * 1024 {
            return Err(error(502, "OpenAI-compatible stream exceeded 8 MiB."));
        }
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(newline) = buffer.find('\n') {
            let line = buffer[..newline].trim_end_matches('\r').to_owned();
            buffer.drain(..=newline);
            if let Some(data) = line.trim_start().strip_prefix("data:") {
                apply_sse_data(
                    data,
                    &mut content,
                    &mut drafts,
                    &mut usage,
                    snapshot,
                    seg_id,
                )?;
            }
        }
    }
    if let Some(data) = buffer.trim().strip_prefix("data:") {
        apply_sse_data(
            data,
            &mut content,
            &mut drafts,
            &mut usage,
            snapshot,
            seg_id,
        )?;
    }
    let tool_calls = drafts
        .into_iter()
        .filter(|(_, d)| !d.name.is_empty())
        .map(|(idx, d)| {
            let id = if d.id.is_empty() {
                format!("call_{idx}")
            } else {
                d.id
            };
            (id, d.name, d.arguments)
        })
        .collect();
    Ok(CompletionRound {
        content,
        tool_calls,
        usage,
    })
}

pub(super) async fn execute(
    ctx: &TurnContext<'_>,
    launch: &Launch<'_>,
    clock: Option<TurnClock>,
) -> Result<String> {
    let base = normalized_base(&launch.env)?;
    let url = format!("{base}/chat/completions");
    let api_key = launch
        .env
        .get(ENV_API_KEY)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let model = if !ctx.model.trim().is_empty() {
        ctx.model.trim()
    } else {
        launch
            .env
            .get(ENV_DEFAULT_MODEL)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                error(
                    400,
                    "Choose a model ID for this OpenAI-compatible provider.",
                )
            })?
    };
    let stream_enabled = launch
        .env
        .get(ENV_STREAM)
        .map(|v| !matches!(v.trim(), "0" | "false" | "FALSE"))
        .unwrap_or(true);
    let tool_budget = launch
        .env
        .get("MINARBOT_TOOL_BUDGET")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| (1..=200).contains(n))
        .unwrap_or(DEFAULT_TOOL_BUDGET);

    let reasoning_effort = ctx.model_options["reasoningEffort"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let backend = if reasoning_effort.is_some() {
        detect_backend(&base, api_key).await
    } else {
        OpenAiBackend::Generic
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|_| Failure::storage())?;

    let mut conversation = clean_messages(ctx.messages, &ctx.secrets);
    let estimated_input = (serde_json::to_string(&conversation)
        .map(|s| s.len())
        .unwrap_or(0) as i64
        + 3)
        / 4;
    let tools = discover_openai_tools(ctx).await?;
    let mut snapshot = Snapshot::new(
        ctx.state,
        ctx.call,
        string(ctx.turn, "id"),
        ctx.secrets.clone(),
    )
    .private(ctx.judging);
    let mut total_usage: Option<Usage> = None;
    let mut tools_used = 0usize;
    let mut segment_seq = 0usize;

    for pass in 0..2 {
        loop {
            if !ctx.memory {
                let effect = crate::computer::hub::before_effect(
                    ctx.state,
                    string(ctx.turn, "id"),
                    "provider",
                    json!({"model": model, "phase": ctx.phase}),
                )
                .await?;
                crate::computer::hub::finish_effect(ctx.state, effect, "succeeded").await?;
            }
            segment_seq += 1;
            let seg_id = format!("openai-{segment_seq}");
            let mut body = json!({
                "model": model,
                "messages": conversation,
                "stream": stream_enabled,
            });
            if stream_enabled {
                body["stream_options"] = json!({"include_usage": true});
            }
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools.clone());
            }
            if let Some(effort) = reasoning_effort {
                apply_reasoning_effort(&mut body, backend, effort);
            }

            let round = send_round(
                &client,
                &url,
                api_key,
                &body,
                &mut snapshot,
                &seg_id,
                clock.as_ref(),
            )
            .await?;
            if let Some(u) = round.usage {
                total_usage = Some(total_usage.map_or(u, |prev| prev + u));
            }
            if round.tool_calls.is_empty() || tools.is_empty() {
                conversation.push(json!({
                    "role": "assistant",
                    "content": round.content,
                }));
                break;
            }

            let assistant_calls = round
                .tool_calls
                .iter()
                .map(|(id, name, args)| {
                    json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": if args.is_empty() { "{}" } else { args.as_str() },
                        }
                    })
                })
                .collect::<Vec<_>>();
            conversation.push(json!({
                "role": "assistant",
                "content": if round.content.is_empty() { Value::Null } else { Value::String(round.content) },
                "tool_calls": assistant_calls,
            }));

            for (call_id, name, raw_args) in round.tool_calls {
                tools_used += 1;
                if tools_used > tool_budget {
                    return Err(error(
                        502,
                        "OpenAI-compatible turn exceeded its tool step budget.",
                    ));
                }
                let parsed_args = serde_json::from_str::<Value>(&raw_args)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                snapshot.tool(&call_id, &name, "running", &parsed_args, &Value::Null)?;
                let rpc_reply = mcp_call(
                    ctx,
                    "tools/call",
                    json!({"name": name, "arguments": parsed_args}),
                )
                .await;
                if let Some(clock) = clock.as_ref() {
                    clock.activity();
                }
                let (failed, output_text, result_value) = match rpc_reply {
                    Ok(val) if val.get("error").is_some() => {
                        let msg = val["error"]["message"]
                            .as_str()
                            .unwrap_or("Tool call failed.")
                            .to_owned();
                        (true, msg.clone(), json!({"error": msg}))
                    }
                    Ok(val) => {
                        let is_err = val["result"]["isError"] == true;
                        let text = val["result"]["content"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| item["text"].as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| val["result"].to_string());
                        (
                            is_err,
                            text.clone(),
                            if is_err {
                                json!({"error": text})
                            } else {
                                json!({"output": text})
                            },
                        )
                    }
                    Err(failure) => (
                        true,
                        failure.message.clone(),
                        json!({"error": failure.message}),
                    ),
                };
                snapshot.tool(
                    &call_id,
                    &name,
                    if failed { "failed" } else { "completed" },
                    &parsed_args,
                    &result_value,
                )?;
                conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": redact(&output_text, &ctx.secrets, false),
                }));
                if turn_paused(ctx)? {
                    return finish(ctx, snapshot, total_usage, estimated_input);
                }
            }
        }

        if pass == 0 {
            if let Some(reason) = reminder(ctx.state, ctx.turn, ctx.profile, ctx.phase)? {
                snapshot.discard_unverified_reply()?;
                conversation.push(json!({"role": "user", "content": reason}));
                continue;
            }
        }
        break;
    }

    finish(ctx, snapshot, total_usage, estimated_input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_reasoning_effort_per_backend() {
        let mut vllm_off = json!({"model": "qwen4-35b"});
        apply_reasoning_effort(&mut vllm_off, OpenAiBackend::Vllm, "none");
        assert_eq!(vllm_off["chat_template_kwargs"]["enable_thinking"], false);
        assert!(vllm_off.get("reasoning_effort").is_none());

        let mut vllm_high = json!({"model": "qwen4-35b"});
        apply_reasoning_effort(&mut vllm_high, OpenAiBackend::Vllm, "high");
        assert_eq!(vllm_high["reasoning_effort"], "high");
        assert_eq!(vllm_high["chat_template_kwargs"]["enable_thinking"], true);

        let mut llama_off = json!({"model": "qwen"});
        apply_reasoning_effort(&mut llama_off, OpenAiBackend::LlamaCpp, "none");
        assert_eq!(llama_off["reasoning_effort"], "none");
        assert_eq!(llama_off["chat_template_kwargs"]["enable_thinking"], false);

        let mut ollama_min = json!({"model": "qwen3"});
        apply_reasoning_effort(&mut ollama_min, OpenAiBackend::Ollama, "minimal");
        assert_eq!(ollama_min["reasoning_effort"], "low");
        assert!(ollama_min.get("chat_template_kwargs").is_none());

        let mut generic = json!({"model": "o3"});
        apply_reasoning_effort(&mut generic, OpenAiBackend::Generic, "medium");
        assert_eq!(generic["reasoning_effort"], "medium");
    }
}
