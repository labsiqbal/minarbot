//! Settings > Decision model over HTTP: the API key goes to Vault and never
//! comes back, the connection check calls the provider with it, the settings
//! survive a restart, and only the local owner may change them. With the
//! decision model on, the reply format it picks reaches the agent.

use minarbot_testkit::{
    http::Method,
    http_stub::{HttpStub, StubResponse},
    model::{ModelRequest, Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

const PATH: &str = "/api/settings/decisions";
const KEY: &str = "sk-or-e2e-decision-key";

#[tokio::test]
async fn decision_model_settings_keep_the_key_private_and_check_the_provider() -> Result<()> {
    let provider = HttpStub::start(|_| {
        StubResponse::json(
            &json!({"answers": {"check": {"type": "noul", "noul": 0.97}},
            "usage": {"input_tokens": 30, "output_tokens": 0}}),
        )
    })
    .await?;
    let root = TestRoot::new()?;
    let mut app = root
        .start(
            ServerConfig::new()
                .option("testKeyring", json!({}))
                .option("decisionOrigin", provider.origin()),
        )
        .await?;
    let empty = app.get(PATH).await?;
    ensure!(
        empty["enabled"] == false && empty["active"].is_null() && empty["revision"] == 0,
        "defaults: {empty}"
    );
    app.post_expect(&format!("{PATH}/check"), json!({"id": new_id()}), 409)
        .await?;
    let settings = |revision: i64| {
        json!({"id": new_id(), "revision": revision, "enabled": true, "memory": true,
            "routing": false, "ui": true, "provider": "auto", "model": ""})
    };
    let mut keyed = settings(0);
    keyed["key"] = json!({"provider": "openrouter", "value": KEY});
    let saved = app.post_expect(PATH, keyed, 200).await?;
    ensure!(
        saved["keys"] == json!({"typesafe": false, "openrouter": true})
            && saved["active"] == "openrouter"
            && saved["routing"] == false
            && !saved.to_string().contains(KEY),
        "saved: {saved}"
    );
    app.post_expect(PATH, settings(0), 409).await?;
    let checked = app
        .post_expect(&format!("{PATH}/check"), json!({"id": new_id()}), 200)
        .await?;
    ensure!(
        checked["provider"] == "openrouter"
            && checked["model"] == "~typesafe/jev-latest"
            && checked["yes"] == 0.97,
        "check: {checked}"
    );
    let requests = provider.requests();
    ensure!(
        requests.len() == 1
            && requests[0].path() == "/api/alpha/decisions"
            && requests[0].header("authorization") == Some(&format!("Bearer {KEY}")),
        "provider requests: {requests:?}"
    );
    // Another site may not read or change the settings.
    let foreign = app
        .client()?
        .get(app.url(PATH))
        .header("origin", "https://example.com")
        .send()
        .await?;
    ensure!(
        foreign.status() == 403,
        "foreign origin: {}",
        foreign.status()
    );
    // The test keyring lives in memory, so after a restart Vault cannot open
    // the key: the settings stay and the key reads as missing, not an error.
    app.restart().await?;
    let restored = app.get(PATH).await?;
    ensure!(
        restored["enabled"] == true
            && restored["revision"] == 1
            && restored["routing"] == false
            && restored["active"].is_null(),
        "after restart: {restored}"
    );
    // The page route exists: unknown pages are 404. Without a built web
    // client, as in CI's e2e jobs, a known page answers 503 instead of 200.
    let page = app.call(Method::GET, "/settings/decisions", None).await?;
    ensure!(page.status != 404, "settings page: {}", page.status);
    Ok(())
}

#[tokio::test]
async fn the_chosen_reply_format_reaches_the_agent_with_the_message() -> Result<()> {
    let provider = HttpStub::start(|_| {
        StubResponse::json(&json!({"answers": {"format": {"type": "choice",
            "choice": "interactive", "probabilities": {"interactive": 0.9, "text": 0.1}}}}))
    })
    .await?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let model = ScriptedModel::start().await?;
    let messages = seen.clone();
    model.respond(move |request: &ModelRequest| {
        if let Ok(mut messages) = messages.lock() {
            messages.push(request.last_user_text().to_owned());
        }
        Reply::text("Noted")
    });
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("testKeyring", json!({}))
                .option("decisionOrigin", provider.origin()),
        )
        .await?;
    app.post_expect(
        PATH,
        json!({"id": new_id(), "revision": 0, "enabled": true, "memory": false,
            "routing": false, "ui": true, "provider": "auto", "model": "",
            "key": {"provider": "typesafe", "value": KEY}}),
        200,
    )
    .await?;
    let agent = app
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "A", "model": "fixture", "instructions": "Help"}),
        )
        .await?;
    let turns = format!("/api/agents/{}/turns", agent["id"].as_str().ok_or("agent")?);
    let id = new_id();
    app.post(&turns, json!({"id": id, "text": "Book me a trip"}))
        .await?;
    app.wait_row(&turns, &id, |row| row["status"] == "done")
        .await?;
    let requests = provider.requests();
    ensure!(
        requests.len() == 1
            && requests[0].path() == "/v1/systemone"
            && requests[0].json()["state"]["message"] == "Book me a trip",
        "decision requests: {requests:?}"
    );
    let seen = seen.lock().map_err(|_| "poisoned")?.clone();
    ensure!(
        seen.first()
            .is_some_and(|text| text.starts_with("Book me a trip")
                && text.contains(
                    "Reply format note from Minarbot: Ask for what you need with show_surface"
                )),
        "model saw: {seen:?}"
    );
    Ok(())
}
