//! Vulp workspace error diagnostics with automatic secret/path redaction and
//! Apply-gated GitHub Issue reporting.

use minarbot_testkit::{
    http::Method,
    http_stub::{HttpStub, StubResponse},
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

const VULP_ID: &str = "00000000-0000-4000-8000-000000000005";

async fn browser(app: &Server, path: &str, body: Option<Value>, status: u16) -> Result<Value> {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let mut request = app
        .client()?
        .request(method, app.url(path))
        .header("Origin", app.origin())
        .header("Content-Type", "application/json")
        .header("Sec-Fetch-Site", "same-origin");
    if let Some(body) = body {
        request = request.body(body.to_string());
    }
    let response = request.send().await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(code == status, "{path}: HTTP {code} {raw}");
    Ok(serde_json::from_str(&raw)?)
}

async fn send_turn(app: &Server, path: &str, text: &str) -> Result<Value> {
    let id = new_id();
    browser(app, path, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(path, &id, |row| row["status"] == "done").await
}

#[tokio::test]
async fn vulp_diagnostics_redacts_secrets_and_files_sanitized_github_issue() -> Result<()> {
    let filed_payloads: Arc<Mutex<Vec<Value>>> = Arc::default();
    let filed_ref = filed_payloads.clone();
    let github_stub = HttpStub::start(move |req| {
        if req.method == "POST" && req.path() == "/repos/labsiqbal/minarbot/issues" {
            if let Ok(parsed) = serde_json::from_slice::<Value>(&req.body) {
                if let Ok(mut guard) = filed_ref.lock() {
                    guard.push(parsed);
                }
            }
            return StubResponse::json(&json!({
                "number": 999,
                "html_url": "https://github.com/labsiqbal/minarbot/issues/999"
            }));
        }
        StubResponse::json(&json!({"error": "not found"}))
    })
    .await?;

    let captured_diag: Arc<Mutex<Option<Value>>> = Arc::default();
    let diag_ref = captured_diag.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let user = request.last_user_text();
        let last_is_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if last_is_tool {
            if user == "inspect diagnostics" {
                if let Some(content) = request
                    .messages()
                    .last()
                    .and_then(|m| m["content"].as_str())
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                {
                    if let Ok(mut slot) = diag_ref.lock() {
                        *slot = Some(content);
                    }
                }
            }
            return Reply::text("Reviewed diagnostics.");
        }
        match user.as_str() {
            "inspect diagnostics" => Reply::tool("inspect_workspace_diagnostics", json!({})),
            "file bug report" => Reply::tool(
                "propose_github_issue_report",
                json!({
                    "requestId": new_id(),
                    "title": "Provider failed with token sk-proj-9999888877776666abcd",
                    "body": "Crash reading /home/alice/project with ghp_1234567890abcdefghij1234",
                    "labels": ["bug", "diagnostics"],
                    "includeDiagnostics": true
                }),
            ),
            _ => Reply::text("Ready."),
        }
    });

    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .env("MINARBOT_GITHUB_API_BASE", github_stub.origin()),
        )
        .await?;

    // Write a server.log containing a fake token and home path under the server's data dir.
    let data_dir = root.path().join("data");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::write(
        data_dir.join("server.log"),
        "INFO startup ok\nERROR upstream auth failed: Bearer super_secret_jwt_token_12345 at /home/alice/minarbot\n",
    )?;

    // Configure Vulp to use the fixture model.
    let initial = browser(&app, "/api/agents", None, 200).await?;
    let rev = initial["guide"]["revision"].as_u64().unwrap_or(1);
    browser(
        &app,
        &format!("/api/agents/{VULP_ID}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": rev,
            "name": "Vulp",
            "role": "Chief of Staff",
            "model": "fixture",
            "runtime": "api",
            "confirmRuntime": true,
            "instructions": ""
        })),
        200,
    )
    .await?;

    // 1. Inspect sanitized diagnostics.
    send_turn(
        &app,
        &format!("/api/agents/{VULP_ID}/turns"),
        "inspect diagnostics",
    )
    .await?;
    let diag = captured_diag
        .lock()
        .map_err(|_| "diag lock")?
        .clone()
        .ok_or("expected diagnostics tool output")?;
    let diag_str = diag.to_string();
    ensure!(
        diag["version"].as_str().is_some_and(|v| !v.is_empty())
            && !diag_str.contains("super_secret_jwt_token_12345")
            && !diag_str.contains("/home/alice"),
        "diagnostics leaked sensitive data or missing version: {diag}"
    );
    ensure!(
        diag["logExcerpts"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|l| {
                l.as_str()
                    .is_some_and(|s| s.contains("[REDACTED_TOKEN]") && s.contains("$HOME"))
            })),
        "expected redacted server.log excerpt: {diag}"
    );

    // 2. Propose GitHub issue report -> preview card must already be redacted.
    let report_turn = send_turn(
        &app,
        &format!("/api/agents/{VULP_ID}/turns"),
        "file bug report",
    )
    .await?;
    let change = &report_turn["guide"]["changes"][0];
    let change_id = change["id"].as_str().ok_or("change id")?;
    let preview_str = change["change"].to_string();
    ensure!(
        change["change"]["tool"] == "propose_github_issue_report"
            && !preview_str.contains("sk-proj-9999888877776666abcd")
            && !preview_str.contains("ghp_1234567890abcdefghij1234")
            && !preview_str.contains("/home/alice")
            && preview_str.contains("[REDACTED_TOKEN]")
            && preview_str.contains("Sanitized Diagnostics"),
        "preview card not properly sanitized: {change}"
    );

    // 3. Apply the card -> files sanitized issue against GitHub API stub.
    let receipt = browser(
        &app,
        &format!("/api/guide/changes/{change_id}"),
        Some(json!({"action": "apply", "change": change["change"]})),
        200,
    )
    .await?;
    ensure!(
        receipt["status"] == "applied"
            && receipt["redirect_url"] == "https://github.com/labsiqbal/minarbot/issues/999",
        "unexpected issue apply receipt: {receipt}"
    );
    let filed = filed_payloads
        .lock()
        .map_err(|_| "filed lock")?
        .first()
        .cloned()
        .ok_or("expected GitHub stub to receive issue POST")?;
    let filed_str = filed.to_string();
    ensure!(
        !filed_str.contains("sk-proj-9999888877776666abcd")
            && !filed_str.contains("ghp_1234567890abcdefghij1234")
            && !filed_str.contains("/home/alice")
            && filed_str.contains("[REDACTED_TOKEN]"),
        "filed GitHub issue leaked secrets: {filed}"
    );

    Ok(())
}
