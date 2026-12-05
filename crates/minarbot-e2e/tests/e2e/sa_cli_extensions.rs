//! A coding CLI agent may use the skills and MCP servers its CLI already
//! has, and still shows things in the conversation with Minarbot's tools.

use minarbot_testkit::{
    fakes::{self, Fake},
    model::{Reply, ScriptedModel},
    prelude::*,
    providers::AgentSpec,
};

#[tokio::test]
async fn a_cli_agent_hears_its_own_skills_may_apply_but_shows_with_minarbot() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.catalog(["fixture"]);
    model.respond(|_| Reply::text("Done."));
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": "cli", "kind": "codex", "displayName": "CLI",
            "enabled": true, "binaryPath": fakes::path(Fake::Gateway)?,
            "environment": [{"name": "MINARBOT_GATEWAY_BASE_URL", "value": model.base_url(), "secret": false}]}),
        201,
    )
    .await?;
    let agent = AgentSpec::new("Coder")
        .field("model", "fixture")
        .instance("cli")
        .create(&app)
        .await?;
    let turns = format!(
        "/api/agents/{}/turns",
        agent["id"].as_str().ok_or("agent id")?
    );
    let id = new_id();
    app.post_expect(&turns, json!({"id": id, "text": "Plan a trip"}), 202)
        .await?;
    let row = app
        .wait_row(&turns, &id, |row| {
            ["done", "failed"].contains(&row["status"].as_str().unwrap_or_default())
        })
        .await?;
    ensure!(row["status"] == "done", "turn: {row}");
    let system = model.requests().first().ok_or("no model request")?.system();
    for phrase in [
        "Never install or configure these in the provider's own config",
        "Skills and MCP servers your CLI already has may also be available",
        "show things in the conversation with Minarbot's tools",
    ] {
        ensure!(system.contains(phrase), "missing {phrase:?}");
    }
    ensure!(
        !system.contains("neither loads"),
        "says Minarbot ignores CLI config"
    );
    Ok(())
}
