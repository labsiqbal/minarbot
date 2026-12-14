//! A routine or flow step whose agent cannot run fails on its own: its run
//! says why, its next run is scheduled as usual, and other automation goes
//! ahead.

use crate::sa_support::{api_agent, id};
use minarbot_testkit::{
    fakes::Fake,
    model::{Reply, ScriptedModel},
    prelude::*,
    providers::{fake_instance, AgentSpec},
    wait, Server, FIXED_CLOCK,
};
use std::time::Duration;

const HOUR: i64 = 3_600_000;
const DISABLED: &str = "This provider instance is disabled.";

async fn started(model: &ScriptedModel) -> Result<Server> {
    model.respond(|_| Reply::text("Routine complete"));
    let root = TestRoot::new()?;
    root.start(ServerConfig::new().model(model)).await
}

/// An agent whose provider instance the owner has disabled.
async fn blocked_agent(app: &Server) -> Result<String> {
    let instance = fake_instance(app, "off", Fake::Codex).await?;
    let agent = AgentSpec::new("Blocked")
        .instance("off")
        .create(app)
        .await?;
    app.post_expect(
        "/api/provider-instances/off/update",
        json!({"id": new_id(), "instanceId": "off", "enabled": false,
            "revision": instance["revision"]}),
        200,
    )
    .await?;
    id(&agent)
}

/// An hourly routine of `agent`, next due at `at`.
async fn routine(app: &Server, agent: &str, name: &str, at: i64, report: &str) -> Result<String> {
    let routine = app
        .post_expect(
            &format!("/api/agents/{agent}/routines"),
            json!({"id": new_id(), "name": name, "prompt": "Check the inbox.", "nextAt": at,
                "intervalSeconds": 3600, "reportTo": report, "enabled": true}),
            200,
        )
        .await?;
    id(&routine)
}

fn runs(routine: &str) -> String {
    format!("/api/routines/{routine}/runs")
}

#[tokio::test]
async fn a_routine_whose_agent_cannot_run_fails_alone() -> Result<()> {
    let model = ScriptedModel::start().await?;
    let app = started(&model).await?;
    let blocked = blocked_agent(&app).await?;
    let working = id(&api_agent(&app, "Working").await?)?;
    // Due first, so the pass meets it before the other routine.
    let broken = routine(&app, &blocked, "Broken", FIXED_CLOCK - 2000, "direct").await?;
    let healthy = routine(&app, &working, "Healthy", FIXED_CLOCK - 1000, "run").await?;
    app.wait_get(&runs(&healthy), |rows| rows[0]["status"] == "done")
        .await?;
    let failed = app
        .wait_get(&runs(&broken), |rows| rows[0]["status"] == "failed")
        .await?;
    ensure!(failed[0]["error"] == DISABLED, "failed run: {failed}");
    ensure!(
        failed[0]["scheduled_at"] == FIXED_CLOCK - 2000,
        "failed run: {failed}"
    );
    let current = app.get(&format!("/api/routines/{broken}")).await?;
    ensure!(
        current["next_at"] == FIXED_CLOCK - 2000 + HOUR && current["enabled"] == 1,
        "next run: {current}"
    );
    let direct = format!("/api/agents/{blocked}/turns");
    let reports = app
        .wait_get(&direct, |rows| {
            rows.as_array().is_some_and(|rows| !rows.is_empty())
        })
        .await?;
    ensure!(
        reports[0]["reply"] == format!("Broken · Failed\n\n{DISABLED}"),
        "report: {reports}"
    );
    wait::never(
        "a second failed run before the next scheduled time",
        Duration::from_secs(3),
        || async {
            Ok(app
                .get(&runs(&broken))
                .await?
                .as_array()
                .map_or(0, Vec::len)
                > 1)
        },
    )
    .await?;
    Ok(())
}

fn step(runs: &Value, agent: &str) -> Value {
    runs[0]["steps"]
        .as_array()
        .and_then(|steps| steps.iter().find(|step| step["agent"] == agent).cloned())
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn a_flow_step_whose_agent_cannot_run_fails_alone() -> Result<()> {
    let model = ScriptedModel::start().await?;
    let app = started(&model).await?;
    let blocked = blocked_agent(&app).await?;
    let working = id(&api_agent(&app, "Working").await?)?;
    let flow = routine(&app, &working, "Flow", FIXED_CLOCK + HOUR, "run").await?;
    app.post_expect(
        &format!("/api/routines/{flow}/flow"),
        json!({"id": new_id(), "revision": 0, "links": [{"from": working, "to": blocked}]}),
        200,
    )
    .await?;
    let revision = app.get(&format!("/api/routines/{flow}")).await?["revision"].clone();
    app.post_expect(
        &format!("/api/routines/{flow}/test"),
        json!({"id": new_id(), "revision": revision}),
        200,
    )
    .await?;
    let flow_runs = app
        .wait_get(&format!("/api/routines/{flow}/flow-runs"), |rows| {
            step(rows, &blocked)["status"] == "failed"
        })
        .await?;
    ensure!(
        step(&flow_runs, &blocked)["result"] == DISABLED,
        "flow: {flow_runs}"
    );
    ensure!(
        step(&flow_runs, &working)["status"] == "done",
        "flow: {flow_runs}"
    );
    let later = routine(&app, &working, "Later", FIXED_CLOCK - 1000, "run").await?;
    app.wait_get(&runs(&later), |rows| rows[0]["status"] == "done")
        .await?;
    Ok(())
}
