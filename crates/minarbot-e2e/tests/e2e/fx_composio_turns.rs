//! A turn runs whatever happens to its connected-app tools: an agent with no
//! app turned on never touches Composio, a failure leaves the turn without
//! the tools and says so, and one bad tool is left out on its own.

use crate::fx_composio::tool_name;
use crate::fx_support::id;
use minarbot_testkit::{
    bridge::Bridge,
    model::{Reply, ScriptedModel},
    prelude::*,
    stub::{Stub, StubReply, StubRequest},
    Server,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

const KEY: &str = "ak_fixture_connected_apps";

fn tool(slug: &str, version: &str) -> Value {
    json!({"slug": slug, "name": slug, "description": slug, "toolkit": {"slug": "gmail"},
        "version": version, "tags": ["readOnlyHint"],
        "input_parameters": {"type": "object", "properties": {}}})
}

fn remote(failing: &AtomicBool, request: &StubRequest) -> StubReply {
    match request.path() {
        "/api/v3.1/connected_accounts" => StubReply::ok(
            json!({"items": [{"id": "ca_1", "toolkit": {"slug": "gmail"}, "status": "ACTIVE"}]}),
        ),
        "/api/v3.1/tools" if failing.load(Ordering::SeqCst) => {
            StubReply::Json(500, json!({"error": "unavailable"}))
        }
        // A tool whose version Minarbot cannot pin, and the good one twice.
        "/api/v3.1/tools" => StubReply::ok(json!({"items": [
            tool("GMAIL_FETCH_EMAILS", "20261113_00"),
            tool("GMAIL_UNPINNED", "latest"),
            tool("GMAIL_FETCH_EMAILS", "20261113_00"),
        ]})),
        _ => StubReply::ok(json!({"items": []})),
    }
}

async fn turn(app: &Server, agent: &str) -> Result<Value> {
    let turns = format!("/api/agents/{agent}/turns");
    let id = new_id();
    app.post_expect(&turns, json!({"id": id, "text": "Check my mail."}), 202)
        .await?;
    app.wait_row(&turns, &id, |row| {
        ["done", "failed"].contains(&row["status"].as_str().unwrap_or_default())
    })
    .await
}

fn notes(turn: &Value) -> Vec<String> {
    turn["activity"]["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| name.contains("onnected app"))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn connected_app_failures_leave_the_turn_running_without_them() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done."));
    let failing = Arc::new(AtomicBool::new(false));
    let flag = failing.clone();
    let remote = Stub::start(move |request| remote(&flag, request)).await?;
    let bridge = Bridge::composio_key_cell(Arc::new(Mutex::new(String::new()))).await?;
    let root = TestRoot::new()?;
    let config = ServerConfig::new()
        .model(&model)
        .composio(&format!("{}/api/v3.1", remote.origin()), &bridge);
    let mut app = root.start(config.clone()).await?;
    let mut agents = Vec::new();
    for name in ["Apps", "Plain"] {
        agents.push(id(&app
            .post_expect(
                "/api/agents",
                json!({"runtime": "api", "id": new_id(), "name": name, "model": "fixture",
                    "instructions": "Help."}),
                201,
            )
            .await?)?);
    }
    let (apps, plain) = (agents[0].clone(), agents[1].clone());
    app.post(
        "/api/connected-apps/key",
        json!({"id": new_id(), "revision": 0, "key": KEY}),
    )
    .await?;
    app.post(
        &format!("/api/agents/{apps}/connected-apps/gmail"),
        json!({"id": new_id(), "revision": 0, "enabled": true}),
    )
    .await?;

    // One tool Minarbot cannot offer is left out; the others stay.
    let done = turn(&app, &apps).await?;
    ensure!(done["status"] == "done", "turn with one bad tool: {done}");
    let offered = model
        .requests()
        .last()
        .map(|r| r.tool_names())
        .unwrap_or_default();
    ensure!(
        offered.contains(&tool_name("GMAIL_FETCH_EMAILS"))
            && !offered.contains(&tool_name("GMAIL_UNPINNED")),
        "offered tools: {offered:?}"
    );
    ensure!(notes(&done).is_empty(), "notes: {:?}", notes(&done));

    // Composio failing leaves the turn without the tools, and it says so.
    failing.store(true, Ordering::SeqCst);
    let done = turn(&app, &apps).await?;
    ensure!(
        done["status"] == "done",
        "turn while Composio fails: {done}"
    );
    let offered = model
        .requests()
        .last()
        .map(|r| r.tool_names())
        .unwrap_or_default();
    ensure!(
        !offered.iter().any(|name| name.starts_with("composio__")),
        "offered tools: {offered:?}"
    );
    ensure!(
        notes(&done)
            .iter()
            .any(|note| note.starts_with("Connected apps unavailable: ")),
        "notes: {:?}",
        notes(&done)
    );

    // A stored key that cannot be read, as after restoring only the
    // database, does not concern an agent with no app turned on.
    app.shutdown().await?;
    let mut sidecar = root.database().into_os_string();
    sidecar.push(".composio-key");
    std::fs::remove_file(sidecar)?;
    app.start_stopped(config).await?;
    let calls = remote.requests().len();
    let done = turn(&app, &plain).await?;
    ensure!(
        done["status"] == "done",
        "turn of an agent without apps: {done}"
    );
    ensure!(remote.requests().len() == calls, "Composio called");
    let done = turn(&app, &apps).await?;
    ensure!(
        done["status"] == "done",
        "turn with an unreadable key: {done}"
    );
    ensure!(
        notes(&done)
            .iter()
            .any(|note| note.contains("the key file state.sqlite.composio-key is missing")),
        "notes: {:?}",
        notes(&done)
    );
    Ok(())
}
