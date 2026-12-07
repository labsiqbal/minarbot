//! End-to-end OpenAI-compatible provider (`vLLM`, `Ollama`, `OpenRouter`):
//! encrypted API key redaction, `/models` discovery, connection test, live SSE
//! tool-calling agent turns, and offloading background memory work from
//! Antigravity agents without touching primary CLI quotas.

use minarbot_testkit::{
    fakes::Fake,
    prelude::*,
    providers::{self, AgentSpec},
    relay::{Answer, Relay},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const SECRET_KEY: &str = "sk-openai-test-secret-987654321";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

#[tokio::test]
async fn openai_compatible_provider_runs_tool_turns_and_offloads_background_memory() -> Result<()> {
    let seen_models: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen_clone = seen_models.clone();

    let server = Relay::start(move |exchange| {
        let seen = seen_clone.clone();
        async move {
            let auth = exchange.header("authorization").unwrap_or("");
            if auth != format!("Bearer {SECRET_KEY}") {
                return Ok(Answer::bytes(
                    401,
                    vec![("content-type".into(), "application/json".into())],
                    br#"{"error":{"message":"invalid api key"}}"#.to_vec(),
                ));
            }
            if exchange.path == "/v1/models" {
                let payload = json!({
                    "object": "list",
                    "data": [
                        {"id": "qwen3-worker-32b", "name": "Qwen3 Worker 32B"},
                        {"id": "qwen3-bg-8b", "name": "Qwen3 Background 8B"},
                    ]
                });
                return Ok(Answer::bytes(
                    200,
                    vec![("content-type".into(), "application/json".into())],
                    payload.to_string().into_bytes(),
                ));
            }
            if exchange.path == "/v1/chat/completions" {
                let req: Value = serde_json::from_slice(&exchange.body).unwrap_or(Value::Null);
                let model = req["model"].as_str().unwrap_or("").to_owned();
                lock(&seen).push(model.clone());

                if model == "qwen3-bg-8b" {
                    let reply = json!({
                        "id": "chatcmpl-bg",
                        "choices": [{
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": "{\"facts\":[]}"
                            },
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 18, "completion_tokens": 6}
                    });
                    return Ok(Answer::bytes(
                        200,
                        vec![("content-type".into(), "application/json".into())],
                        reply.to_string().into_bytes(),
                    ));
                }

                let messages = req["messages"].as_array().cloned().unwrap_or_default();
                let tool_msg = messages.iter().find(|m| m["role"] == "tool");
                if let Some(tool_msg) = tool_msg {
                    let tool_text = tool_msg["content"].as_str().unwrap_or("");
                    let saw_worker = tool_text.contains("AGY Interactive");
                    let answer = format!(
                        "Roster verified ({saw_worker}); key {SECRET_KEY} must stay masked."
                    );
                    let sse = format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        json!({
                            "choices": [{"index": 0, "delta": {"content": answer}}]
                        }),
                        json!({
                            "choices": [],
                            "usage": {"prompt_tokens": 50, "completion_tokens": 16}
                        }),
                    );
                    return Ok(Answer::bytes(
                        200,
                        vec![("content-type".into(), "text/event-stream".into())],
                        sse.into_bytes(),
                    ));
                }

                // First worker round: invoke Minarbot's built-in `list_agents` tool via SSE tool_calls.
                let sse = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "call_list_1",
                                    "type": "function",
                                    "function": {"name": "list_agents", "arguments": "{}"}
                                }]
                            }
                        }]
                    }),
                    json!({
                        "choices": [],
                        "usage": {"prompt_tokens": 30, "completion_tokens": 10}
                    }),
                );
                return Ok(Answer::bytes(
                    200,
                    vec![("content-type".into(), "text/event-stream".into())],
                    sse.into_bytes(),
                ));
            }
            Ok(Answer::empty(404, Vec::new()))
        }
    })
    .await?;

    let base_url = format!("{}/v1", server.origin());
    let root = TestRoot::new()?;
    let agy_ws = root.dir("agy-workspace")?;
    let agy_agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .option("timeout", 15_000)
                .option("testMemoryExtraction", true)
                .workspace(&agy_agent, &agy_ws, true),
        )
        .await?;

    // 1. Create OpenAI-compatible provider instance with encrypted API key.
    let created = app
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "local-vllm",
                "kind": "openai-compatible",
                "displayName": "Local vLLM",
                "enabled": true,
                "environment": [
                    {"name": "OPENAI_BASE_URL", "value": base_url, "secret": false},
                    {"name": "OPENAI_API_KEY", "value": SECRET_KEY, "secret": true},
                    {"name": "OPENAI_DEFAULT_MODEL", "value": "qwen3-worker-32b", "secret": false}
                ]
            }),
            201,
        )
        .await?;
    ensure!(
        created["installed"] == true
            && created["auth"]["status"] == "authenticated"
            && !created.to_string().contains(SECRET_KEY),
        "unexpected provider payload: {created}"
    );

    // 2. Test connection & discover models.
    let tested = app
        .post_expect(
            "/api/provider-instances/local-vllm/test",
            json!({"id": new_id(), "instanceId": "local-vllm"}),
            200,
        )
        .await?;
    ensure!(
        tested["ok"] == true && tested["modelsCount"] == 2,
        "unexpected connection test response: {tested}"
    );
    let catalog = app
        .get_expect("/api/provider-instances/local-vllm/models", 200)
        .await?;
    ensure!(
        catalog["models"] == json!(["qwen3-worker-32b", "qwen3-bg-8b"]),
        "unexpected model catalog: {catalog}"
    );

    providers::fake_instance(&app, "agy-primary", Fake::Antigravity).await?;
    AgentSpec::new("AGY Interactive")
        .field("id", agy_agent.clone())
        .field("model", "gemini-4-carbon-medium")
        .field("learnFromConversations", true)
        .instance("agy-primary")
        .create(&app)
        .await?;

    // 3. Run an agent turn directly on the OpenAI-compatible provider (with built-in tool call).
    let worker_id = new_id();
    AgentSpec::new("OpenAI Worker")
        .field("id", worker_id.clone())
        .field("model", "qwen3-worker-32b")
        .field("learnFromConversations", false)
        .instance("local-vllm")
        .create(&app)
        .await?;

    let worker_turns = format!("/api/agents/{worker_id}/turns");
    let wt1 = new_id();
    app.post_expect(
        &worker_turns,
        json!({"id": wt1, "text": "Check the agent roster using your tools."}),
        202,
    )
    .await?;
    let done = app
        .wait_row(&worker_turns, &wt1, |row| row["status"] == "done")
        .await?;
    let reply_text = done["reply"].as_str().unwrap_or("");
    ensure!(
        reply_text.contains("Roster verified (true)")
            && reply_text.contains("[REDACTED]")
            && !reply_text.contains(SECRET_KEY),
        "unexpected worker turn reply: {done}"
    );

    // 4. Configure `local-vllm` (`qwen3-bg-8b`) as the dedicated Background model,
    // then run an Antigravity turn and confirm background memory extraction hits `qwen3-bg-8b`.
    let bg_saved = app
        .post_expect(
            "/api/provider-instances/background",
            json!({
                "id": new_id(),
                "enabled": true,
                "providerInstance": "local-vllm",
                "model": "qwen3-bg-8b",
                "revision": 0
            }),
            200,
        )
        .await?;
    ensure!(
        bg_saved["enabled"] == true
            && bg_saved["providerInstance"] == "local-vllm"
            && bg_saved["model"] == "qwen3-bg-8b",
        "unexpected saved background settings: {bg_saved}"
    );

    let agy_turns = format!("/api/agents/{agy_agent}/turns");
    let at1 = new_id();
    app.post_expect(
        &agy_turns,
        json!({"id": at1, "text": "Remember that our self-hosted server runs on Ubuntu 22.04 GLIBC 2.35."}),
        202,
    )
    .await?;
    app.wait_row(&agy_turns, &at1, |row| row["status"] == "done")
        .await?;

    // Wait up to 8s for the 2s memory worker tick to route background extraction to `qwen3-bg-8b`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if lock(&seen_models).iter().any(|m| m == "qwen3-bg-8b") {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "background memory worker never routed to qwen3-bg-8b; seen={:?}",
            *lock(&seen_models)
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}
