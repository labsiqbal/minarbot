//! Regression tests for Issue #96: router slice bounds, crash-safe cancellation of
//! interrupted workflow and flow runs, and protected `$HOME` credential folders.

use minarbot_testkit::{
    parked::{Answer, ParkedModel, Route},
    prelude::*,
    server::Gateway,
    FIXED_CLOCK,
};
use std::fs;

#[tokio::test]
async fn unmatched_automation_posts_return_404_without_poisoning_database() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    for route in [
        "/api/workflows",
        "/api/workflow-notifications",
        "/api/flows",
        "/api/routines",
    ] {
        app.post_expect(route, json!({"id": new_id()}), 404).await?;
    }
    let workflows = app.get_expect("/api/workflows", 200).await?;
    ensure!(
        workflows["workflows"].is_array(),
        "workflows list still works: {workflows}"
    );
    let flows = app.get_expect("/api/flows", 200).await?;
    ensure!(flows["flows"].is_array(), "flows list still works: {flows}");
    Ok(())
}

#[tokio::test]
async fn restarting_mid_workflow_preserves_interrupted_step_until_cancelled_or_resumed(
) -> Result<()> {
    let model = ParkedModel::start(|request| Route::Park(request.model().to_owned())).await?;
    let root = TestRoot::new()?;
    let config = ServerConfig::new()
        .gateway(Gateway::new(model.base_url()))
        .concurrency(4);
    let mut app = root.start(config).await?;

    let a = app
        .post_expect(
            "/api/agents",
            json!({
                "runtime": "api",
                "id": new_id(),
                "name": "Alpha",
                "model": "alpha",
                "instructions": "Help."
            }),
            201,
        )
        .await?;
    let b = app
        .post_expect(
            "/api/agents",
            json!({
                "runtime": "api",
                "id": new_id(),
                "name": "Beta",
                "model": "beta",
                "instructions": "Help."
            }),
            201,
        )
        .await?;
    let a_id = a["id"].as_str().ok_or("alpha id")?.to_owned();
    let b_id = b["id"].as_str().ok_or("beta id")?.to_owned();

    let graph = json!({
        "entry": "fanout",
        "maxSteps": 6,
        "nodes": [
            {
                "id": "fanout",
                "kind": "parallel",
                "branches": [
                    {"kind": "agent", "agent": a_id, "prompt": "Branch A"},
                    {"kind": "model", "model": "beta", "prompt": "Branch B"}
                ],
                "next": "out"
            },
            {"id": "out", "kind": "output"}
        ]
    });
    let wf = app
        .post_expect(
            &format!("/api/agents/{b_id}/workflows"),
            json!({"id": new_id(), "revision": 0, "name": "RestartSafe", "graph": graph}),
            200,
        )
        .await?;
    let wf_id = wf["id"].as_str().ok_or("workflow id")?.to_owned();
    let run = app
        .post_expect(
            &format!("/api/workflows/{wf_id}/run"),
            json!({"id": new_id(), "revision": 1, "input": "hello"}),
            200,
        )
        .await?;
    let run_id = run["id"].as_str().ok_or("run id")?.to_owned();

    model.wait_parked(&["alpha", "beta"]).await?;
    model.finish("beta", Answer::text("beta ok"))?;
    app.wait_get(&format!("/api/workflow-runs/{run_id}"), |row| {
        row["steps"]
            .as_array()
            .is_some_and(|steps| steps.iter().any(|s| s["status"] == "done"))
    })
    .await?;

    // Restart while `alpha` is in flight: uncertain step stays waiting until cancelled or resumed.
    app.restart().await?;
    let waiting = app
        .get_expect(&format!("/api/workflow-runs/{run_id}"), 200)
        .await?;
    ensure!(
        waiting["status"] == "waiting",
        "expected waiting: {waiting}"
    );
    let revision = waiting["revision"].as_i64().ok_or("run revision")?;

    app.post_expect(
        &format!("/api/workflow-runs/{run_id}/cancel"),
        json!({"id": new_id(), "revision": revision}),
        200,
    )
    .await?;
    let cancelled = app
        .get_expect(&format!("/api/workflow-runs/{run_id}"), 200)
        .await?;
    ensure!(
        cancelled["status"] == "cancelled",
        "expected cancelled: {cancelled}"
    );
    let _ = FIXED_CLOCK;
    Ok(())
}

#[tokio::test]
async fn protected_credential_folders_are_rejected_for_agent_workspaces() -> Result<()> {
    let root = TestRoot::new()?;
    let home = root.dir("home")?;
    for rel in [
        ".kube",
        ".docker",
        ".pki",
        ".netrc",
        ".git-credentials",
        ".local/share/keyrings",
        ".local/share/mise",
    ] {
        fs::create_dir_all(home.join(rel))?;
    }
    let allowed = home.join("projects/demo");
    fs::create_dir_all(&allowed)?;

    let app = root.start(ServerConfig::new()).await?;
    let agent = app
        .post_expect(
            "/api/agents",
            json!({
                "runtime": "api",
                "id": new_id(),
                "name": "FolderCheck",
                "model": "fixture",
                "instructions": "Help."
            }),
            201,
        )
        .await?;
    let agent_id = agent["id"].as_str().ok_or("agent id")?;

    for rel in [
        ".kube",
        ".docker",
        ".pki",
        ".netrc",
        ".git-credentials",
        ".local/share/keyrings",
        ".local/share/mise",
    ] {
        let candidate = home.join(rel);
        app.post_expect(
            &format!("/api/agents/{agent_id}/folder"),
            json!({
                "id": new_id(),
                "revision": 0,
                "path": candidate,
                "mode": "read-only"
            }),
            400,
        )
        .await?;
    }

    app.post_expect(
        &format!("/api/agents/{agent_id}/folder"),
        json!({
            "id": new_id(),
            "revision": 0,
            "path": allowed,
            "mode": "read-only"
        }),
        200,
    )
    .await?;
    Ok(())
}
