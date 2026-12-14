//! A backup restores to a working Minarbot: stored secrets keep working (or
//! are cleared for re-entry), agent files come along, and a missing key file is
//! reported instead of replaced.

use minarbot_testkit::{
    backup,
    http_stub::{HttpStub, StubResponse},
    prelude::*,
};

const PROVIDER_KEY: &str = "sk-backup-provider-key";

async fn models_stub() -> Result<HttpStub> {
    HttpStub::start(|request| {
        if request.header("authorization") == Some(&format!("Bearer {PROVIDER_KEY}")) {
            StubResponse::json(&json!({"object": "list", "data": [{"id": "fixture-model"}]}))
        } else {
            StubResponse::status(401)
        }
    })
    .await
}

async fn provider_instance(app: &Server, stub: &HttpStub, instance: &str) -> Result<Value> {
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": instance, "kind": "openai-compatible",
            "displayName": instance, "enabled": true,
            "environment": [
                {"name": "OPENAI_BASE_URL", "value": format!("{}/v1", stub.origin()), "secret": false},
                {"name": "OPENAI_API_KEY", "value": PROVIDER_KEY, "secret": true}
            ]}),
        201,
    )
    .await
}

async fn test_instance(app: &Server, instance: &str) -> Result<minarbot_testkit::http::Reply> {
    app.call(
        minarbot_testkit::http::Method::POST,
        &format!("/api/provider-instances/{instance}/test"),
        Some(json!({"id": new_id(), "instanceId": instance})),
    )
    .await
}

#[tokio::test]
async fn restored_backup_uses_its_provider_key_and_agent_files() -> Result<()> {
    let stub = models_stub().await?;
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    provider_instance(&app, &stub, "keyed").await?;
    let agent = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Keeper", "model": "fixture", "instructions": "Help."}),
        201,
    )
    .await?;
    let managed = root.path().join("data/agent-workspaces").join(&agent);
    std::fs::create_dir_all(&managed)?;
    std::fs::write(managed.join("notes.txt"), "kept across machines")?;

    let restored = backup::restore_into_new_root(&app).await?;
    let copy = restored.start(ServerConfig::new()).await?;
    let mut problems = Vec::new();
    let tested = test_instance(&copy, "keyed").await?;
    if !(tested.status == 200 && tested.body["ok"] == true) {
        problems.push(format!("provider key: {} {}", tested.status, tested.body));
    }
    let file = copy
        .call(
            minarbot_testkit::http::Method::GET,
            &format!("/api/agents/{agent}/workspace/file?path=notes.txt"),
            None,
        )
        .await?;
    if file.body["text"] != "kept across machines" {
        problems.push(format!("agent file: {} {}", file.status, file.body));
    }
    ensure!(problems.is_empty(), "after restore: {problems:?}");
    Ok(())
}

#[tokio::test]
async fn a_missing_provider_key_file_is_reported_not_replaced() -> Result<()> {
    let stub = models_stub().await?;
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    provider_instance(&app, &stub, "first").await?;
    app.shutdown().await?;
    let key = root.path().join("data/state.sqlite.provider-key");
    std::fs::remove_file(&key)?;
    app.restart().await?;
    let second = app
        .call(
            minarbot_testkit::http::Method::POST,
            "/api/provider-instances",
            Some(json!({"id": new_id(), "instanceId": "second", "kind": "openai-compatible",
                "displayName": "second", "enabled": true,
                "environment": [
                    {"name": "OPENAI_BASE_URL", "value": format!("{}/v1", stub.origin()), "secret": false},
                    {"name": "OPENAI_API_KEY", "value": PROVIDER_KEY, "secret": true}
                ]})),
        )
        .await?;
    ensure!(
        second.status == 409
            && second.body["error"]
                .as_str()
                .is_some_and(|message| message.contains("state.sqlite.provider-key")),
        "save without the key file: {} {}",
        second.status,
        second.body
    );
    ensure!(!key.exists(), "a new provider key file was created");
    let first = test_instance(&app, "first").await?;
    ensure!(
        first.status == 409
            && first.body["error"]
                .as_str()
                .is_some_and(|message| message.contains("state.sqlite.provider-key")),
        "use without the key file: {} {}",
        first.status,
        first.body
    );
    Ok(())
}
