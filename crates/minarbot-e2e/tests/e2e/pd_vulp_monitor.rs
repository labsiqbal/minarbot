use minarbot_testkit::{
    http::Client,
    model::{Reply, ScriptedModel},
    prelude::*,
};

const VULP_ID: &str = "00000000-0000-4000-8000-000000000005";

#[tokio::test]
async fn vulp_monitor_api_reports_kpis_topology_swarms_and_health() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Ready."));

    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;

    let kira_id = new_id();
    app.post_expect(
        "/api/agents",
        json!({
            "runtime": "api",
            "id": kira_id,
            "name": "Kira",
            "role": "Frontend",
            "model": "fixture",
            "instructions": "Build UI."
        }),
        201,
    )
    .await?;

    let project = app
        .post_expect(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": "Promo Q1",
                "members": [{"agent": kira_id, "write": false}]
            }),
            200,
        )
        .await?;
    let project_id = project["id"]
        .as_str()
        .or_else(|| project["project"]["id"].as_str())
        .ok_or("project id")?
        .to_owned();

    // Vulp panel has no personal computer; its Monitor replaces Computer.
    let panel = app.get(&format!("/api/agents/{VULP_ID}/panel")).await?;
    ensure!(
        panel["computer"].is_null(),
        "Vulp should not expose a personal computer: {panel}"
    );

    let mon = app.get("/api/vulp/monitor").await?;
    ensure!(mon["vulp"]["id"] == VULP_ID, "vulp header: {mon}");
    ensure!(
        mon["kpi"]["totalAgents"] == 1 && mon["kpi"]["maxDesktops"] == 2,
        "unexpected kpi: {mon}"
    );
    ensure!(
        mon["projects"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|p| p["id"] == project_id && p["name"] == "Promo Q1")),
        "missing project in topology: {mon}"
    );
    ensure!(
        mon["agents"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|a| {
                a["id"] == kira_id && a["name"] == "Kira" && a["projectId"] == project_id
            })),
        "missing specialist agent linked to project: {mon}"
    );

    // Reject cross-origin reads to protect live telemetry.
    let bad = Client::new()
        .get(app.url("/api/vulp/monitor"))
        .header("origin", "https://evil.example")
        .send()
        .await?;
    ensure!(
        bad.status().as_u16() == 403,
        "expected 403 for foreign origin: {}",
        bad.status()
    );
    Ok(())
}
