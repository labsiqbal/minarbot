//! End-to-end MCP tests for `create_workflow` and `update_workflow`:
//! session creation, peer creation, revisioned updates, idempotency, scope
//! enforcement, and cross-agent session isolation.

use crate::{
    fx_support::gated,
    rg_support::{mint_session, peer, rpc_call, token, McpClient, ALL_SCOPES, SESSION_SCOPES},
};
use minarbot_testkit::{
    gated::{Answer, Gate, GatedModel},
    prelude::*,
};

fn graph_for(agent: &str, prompt: &str) -> Value {
    json!({
        "entry": "work",
        "maxSteps": 10,
        "nodes": [
            {"id": "work", "kind": "agent", "agent": agent, "prompt": prompt, "next": "out"},
            {"id": "out", "kind": "output"}
        ]
    })
}

#[tokio::test]
async fn mcp_create_and_update_workflow_for_sessions_and_peers() -> Result<()> {
    let model = GatedModel::start().await?;
    let gate = Gate::new();
    let held = gate.clone();
    model.respond(move |request| {
        if request.mentions("HOLD_WORKFLOW_TURN") {
            Answer::after(&held, Answer::text("held"))
        } else {
            Answer::text("ok")
        }
    });
    let root = TestRoot::new()?;
    let app = root.start(gated(&model)).await?;

    let a = app
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Alpha", "role": "", "model": "fixture", "instructions": "Help."}),
        )
        .await?["id"]
        .as_str()
        .ok_or("agent a id")?
        .to_owned();
    let b = app
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Beta", "role": "", "model": "fixture", "instructions": "Help."}),
        )
        .await?["id"]
        .as_str()
        .ok_or("agent b id")?
        .to_owned();

    let turn = app
        .post(
            &format!("/api/agents/{a}/turns"),
            json!({"id": new_id(), "text": "HOLD_WORKFLOW_TURN"}),
        )
        .await?["id"]
        .as_str()
        .ok_or("turn id")?
        .to_owned();
    app.wait_status(&format!("/api/agents/{a}/turns"), &turn, "running")
        .await?;

    let owner = McpClient::connect(&app, &token(&peer(&app, "Owner", &ALL_SCOPES).await?)?).await?;
    let session = McpClient::connect(
        &app,
        &mint_session(&app, &a, Some(&turn), &SESSION_SCOPES, 60_000)?.token,
    )
    .await?;
    let readonly = token(&peer(&app, "ReadOnly", &["workflows:read"]).await?)?;

    // Tools are offered to both owner and session callers.
    let session_tools = session.list_tools().await?;
    ensure!(
        session_tools.iter().any(|t| t == "create_workflow"),
        "missing create_workflow"
    );
    ensure!(
        session_tools.iter().any(|t| t == "update_workflow"),
        "missing update_workflow"
    );

    // Scope enforcement: workflows:read alone cannot create or update.
    for tool in ["create_workflow", "update_workflow"] {
        let resp = rpc_call(&app, &readonly, tool, json!({})).await?;
        ensure!(resp.status == 403, "{tool} expected 403, got {resp:?}");
    }

    // Session creates workflow defaulting agent to itself; repeated requestId is idempotent.
    let create_req = json!({
        "requestId": new_id(),
        "name": "Daily Digest",
        "graph": graph_for(&a, "Collect updates")
    });
    let created = session.call("create_workflow", create_req.clone()).await?;
    let wf_id = created["id"]
        .as_str()
        .ok_or("created workflow id")?
        .to_owned();
    ensure!(created["agent"] == a, "unexpected owner: {created}");
    ensure!(created["revision"] == 1, "unexpected revision: {created}");
    let repeated = session.call("create_workflow", create_req).await?;
    ensure!(repeated == created, "idempotent retry mismatch");

    // Read back via read_workflow.
    let read = session
        .call("read_workflow", json!({"workflow": wf_id}))
        .await?;
    ensure!(read["name"] == "Daily Digest", "read mismatch: {read}");

    // Update name only (preserves existing graph, increments revision to 2).
    let renamed = session
        .call(
            "update_workflow",
            json!({"requestId": new_id(), "workflow": wf_id, "revision": 1, "name": "Digest v2"}),
        )
        .await?;
    ensure!(renamed["revision"] == 2, "rename rev: {renamed}");
    ensure!(renamed["name"] == "Digest v2", "rename name: {renamed}");

    // Update graph (increments revision to 3) and start a run.
    let updated = session
        .call(
            "update_workflow",
            json!({
                "requestId": new_id(),
                "workflow": wf_id,
                "revision": 2,
                "graph": graph_for(&a, "Collect and summarize")
            }),
        )
        .await?;
    ensure!(updated["revision"] == 3, "graph rev: {updated}");
    let run = session
        .call(
            "start_workflow",
            json!({"requestId": new_id(), "workflow": wf_id, "revision": 3, "input": "go"}),
        )
        .await?;
    ensure!(run["id"].is_string(), "run id: {run}");

    // Session cannot create a workflow referencing another agent.
    let cross = session
        .call_tool(
            "create_workflow",
            json!({"requestId": new_id(), "name": "Cross", "graph": graph_for(&b, "Hijack")}),
        )
        .await;
    ensure!(
        matches!(cross, Err(ref e) if e.to_string().contains("MCP authorization failed")),
        "expected cross-agent denial, got {cross:?}"
    );

    // Owner peer token CAN create a multi-agent workflow.
    let multi = owner
        .call(
            "create_workflow",
            json!({
                "requestId": new_id(),
                "agent": a,
                "name": "Multi-agent",
                "graph": {
                    "entry": "s1",
                    "maxSteps": 10,
                    "nodes": [
                        {"id": "s1", "kind": "agent", "agent": a, "prompt": "Draft", "next": "s2"},
                        {"id": "s2", "kind": "agent", "agent": b, "prompt": "Review", "next": "out"},
                        {"id": "out", "kind": "output"}
                    ]
                }
            }),
        )
        .await?;
    ensure!(multi["revision"] == 1, "multi-agent create: {multi}");

    gate.open();
    Ok(())
}
