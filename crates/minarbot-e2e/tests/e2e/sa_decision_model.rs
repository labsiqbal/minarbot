//! Settings > Decision model over HTTP: the API key goes to Vault and never
//! comes back, the connection check calls the provider with it, the settings
//! survive a restart, and only the local owner may change them.

use minarbot_testkit::{
    http::Method,
    http_stub::{HttpStub, StubResponse},
    prelude::*,
};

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
            "routing": false, "provider": "auto", "model": ""})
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
