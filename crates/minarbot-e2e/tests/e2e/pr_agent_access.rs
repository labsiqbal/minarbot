//! Agent access: with the owner's grant on the machine that runs the agents,
//! a paired machine uses them through the full agent API, forwarded over the
//! pairing. Without it, or outside agent routes, requests are refused.

use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
    server::start_pair,
    wait::until_value,
};

const ACCESS: &str = "/api/machines/agent-access";

async fn grant(app: &Server, machine: &Value, allowed: bool) -> Result<Value> {
    call(
        app,
        ACCESS,
        Some(json!({"id": new_id(), "environmentId": machine, "allowed": allowed})),
        200,
    )
    .await
}

#[tokio::test]
async fn a_granted_machine_uses_the_peers_agents_through_the_full_api() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Hello from the other machine"));
    let (a, b) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &TestRoot::new()?,
        ServerConfig::new().model(&model),
    )
    .await?;
    let agent = b
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Remote", "model": "fixture", "instructions": "Help"}),
        )
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let (b_on_a, ..) = pair(&a, &b).await?;
    let a_on_b = first_machine(&b).await?;
    let forward = format!(
        "/api/machines/{}/forward",
        b_on_a["id"].as_str().ok_or("machine")?
    );

    // Off by default, on both sides.
    ensure!(
        first_machine(&a).await?["agentAccess"] == false && a_on_b["allowAgentAccess"] == false,
        "access on by default"
    );
    let off = call(&a, &format!("{forward}/agents"), None, 403).await?;
    ensure!(
        off["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Agent access is off")),
        "denied: {off}"
    );

    // The owner of the agents grants it; the other machine learns it from
    // its next roster read.
    ensure!(
        grant(&b, &a_on_b["id"], true).await?["allowAgentAccess"] == true,
        "grant not shown"
    );
    until_value(
        "agent access on the paired machine",
        || async { first_machine(&a).await },
        |machine| machine["agentAccess"] == true,
    )
    .await?;

    let listed = call(&a, &format!("{forward}/agents"), None, 200).await?;
    ensure!(
        listed["agents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|item| item["id"] == agent.as_str())),
        "forwarded agent list: {listed}"
    );

    // A message runs on the other machine and its reply comes back.
    let turns = format!("{forward}/agents/{agent}/turns");
    let turn = new_id();
    call(&a, &turns, Some(json!({"id": turn, "text": "hi"})), 202).await?;
    let done = a
        .wait_row(&turns, &turn, |row| row["status"] == "done")
        .await?;
    ensure!(
        done["reply"] == "Hello from the other machine",
        "forwarded turn: {done}"
    );
    let local = b
        .wait_row(&format!("/api/agents/{agent}/turns"), &turn, |row| {
            row["status"] == "done"
        })
        .await?;
    ensure!(local["origin"].is_null(), "owner turn origin: {local}");

    // Live updates stream through.
    let stream = a
        .client()?
        .get(a.url(&format!("{turns}/stream")))
        .send()
        .await?;
    ensure!(
        stream.status() == 200
            && stream
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                == Some("text/event-stream"),
        "stream: {} {:?}",
        stream.status(),
        stream.headers()
    );
    drop(stream);

    // The full agent form works there: provider instances, then a new agent
    // that the roster lists at once.
    call(&a, &format!("{forward}/provider-instances"), None, 200).await?;
    let created = call(
        &a,
        &format!("{forward}/agents"),
        Some(json!({"runtime": "api", "id": new_id(), "name": "Made here", "model": "fixture", "instructions": "Help"})),
        201,
    )
    .await?;
    let roster = first_machine(&a).await?;
    ensure!(
        roster["agents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|item| item["id"] == created["id"])),
        "created agent in the roster: {roster}"
    );

    // Its pages open under the machine. CI builds no web app, so only a
    // missing route fails here.
    let page = a
        .client()?
        .get(a.url(&format!(
            "/machines/{}/agents/{agent}/conversations/{}",
            b_on_a["id"].as_str().ok_or("machine")?,
            new_id()
        )))
        .send()
        .await?;
    ensure!(page.status() != 404, "conversation page: {}", page.status());

    // Hiding the agent shows in the roster the paired machine reads.
    let visibility = format!("{forward}/agents/{agent}/visibility");
    call(
        &a,
        &visibility,
        Some(json!({"id": new_id(), "hidden": true, "revision": 0})),
        200,
    )
    .await?;
    until_value(
        "hidden agent in the roster",
        || async { first_machine(&a).await },
        |machine| {
            machine["agents"].as_array().is_some_and(|agents| {
                agents
                    .iter()
                    .any(|item| item["id"] == agent.as_str() && item["hidden"] == true)
            })
        },
    )
    .await?;

    // Restoring it there uses the revision the roster carries.
    let revision = first_machine(&a).await?["agents"]
        .as_array()
        .and_then(|agents| agents.iter().find(|item| item["id"] == agent.as_str()))
        .and_then(|item| item["visibilityRevision"].as_u64())
        .ok_or("roster visibility revision")?;
    let restored = call(
        &a,
        &visibility,
        Some(json!({"id": new_id(), "hidden": false, "revision": revision})),
        200,
    )
    .await?;
    let listed = b.get("/api/agents").await?;
    ensure!(
        listed["agents"].as_array().is_some_and(|agents| agents
            .iter()
            .any(|item| item["id"] == agent.as_str() && item["hidden"] == false)),
        "restored: {restored} {listed}"
    );

    // Reading folder status and resetting to the managed workspace pass, while
    // binding arbitrary host folders or reading host-only subroutes is refused.
    call(&a, &format!("{forward}/agents/{agent}/folder"), None, 200).await?;
    call(
        &a,
        &format!("{forward}/agents/{agent}/folder/reset"),
        Some(json!({"id": new_id(), "revision": 0})),
        200,
    )
    .await?;
    call(
        &a,
        &format!("{forward}/agents/{agent}/folder"),
        Some(json!({"id": new_id(), "revision": 1, "path": "/tmp", "mode": "read-only"})),
        404,
    )
    .await?;
    call(&a, &format!("{forward}/agents/{agent}/email"), None, 404).await?;

    // Only agent routes pass, and a request must carry a granted token.
    call(&a, &format!("{forward}/vault"), None, 404).await?;
    call(&a, &format!("{forward}/settings/decisions"), None, 404).await?;
    call(&a, &format!("{forward}/agents/{agent}/computer"), None, 404).await?;
    let forged = b
        .client()?
        .get(b.url("/api/agents"))
        .header("x-minarbot-agent-access", "1")
        .bearer_auth("not-a-peer-token")
        .send()
        .await?;
    ensure!(forged.status() == 401, "forged token: {}", forged.status());

    // Revoking takes effect at once on the machine that runs the agents.
    grant(&b, &a_on_b["id"], false).await?;
    let revoked = call(&a, &format!("{forward}/agents"), None, 403).await?;
    ensure!(
        revoked["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Agent access is off")),
        "revoked: {revoked}"
    );
    Ok(())
}
