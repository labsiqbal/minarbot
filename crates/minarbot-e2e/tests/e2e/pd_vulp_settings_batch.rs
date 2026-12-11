//! Vulp full settings tools, Batch Apply (`propose_batch_changes`), Swarm/Fallback
//! agent configuration, Auto-Section project handoffs, `recentCompleted` activity,
//! and 0-token Auto-Report back to Vulp.

use minarbot_testkit::{
    http::Method,
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

const VULP_ID: &str = "00000000-0000-4000-8000-000000000005";

async fn browser(app: &Server, path: &str, body: Option<Value>, status: u16) -> Result<Value> {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let mut request = app
        .client()?
        .request(method, app.url(path))
        .header("Origin", app.origin())
        .header("Content-Type", "application/json")
        .header("Sec-Fetch-Site", "same-origin");
    if let Some(body) = body {
        request = request.body(body.to_string());
    }
    let response = request.send().await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(code == status, "{path}: HTTP {code} {raw}");
    Ok(serde_json::from_str(&raw)?)
}

async fn send_turn(app: &Server, path: &str, text: &str) -> Result<Value> {
    let id = new_id();
    browser(app, path, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(path, &id, |row| row["status"] == "done").await
}

#[tokio::test]
async fn vulp_batch_apply_settings_auto_section_and_zero_token_report() -> Result<()> {
    let project_id_slot: Arc<Mutex<String>> = Arc::default();
    let kira_id = new_id();
    let kira_for_model = kira_id.clone();
    let proj_for_model = project_id_slot.clone();
    let captured_activity: Arc<Mutex<Option<Value>>> = Arc::default();
    let activity_ref = captured_activity.clone();

    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let user = request.last_user_text();
        let last_is_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if last_is_tool {
            if user == "check activity" {
                if let Some(content) = request
                    .messages()
                    .last()
                    .and_then(|m| m["content"].as_str())
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                {
                    if let Ok(mut slot) = activity_ref.lock() {
                        *slot = Some(content);
                    }
                }
            }
            return Reply::text("Done.");
        }
        match user.as_str() {
            "batch setup" => Reply::tool(
                "propose_batch_changes",
                json!({
                    "requestId": new_id(),
                    "title": "Set up Launchpad project",
                    "steps": [
                        {
                            "tool": "create_project",
                            "args": {
                                "name": "Launchpad",
                                "description": "Product launch workspace"
                            }
                        },
                        {
                            "tool": "add_project_member",
                            "args": {
                                "project": "$step:0",
                                "agent": kira_for_model,
                                "write": true
                            }
                        },
                        {
                            "tool": "add_project_section",
                            "args": {
                                "project": "$step:0",
                                "name": "Design System"
                            }
                        },
                        {
                            "tool": "update_device_pairing_policy",
                            "args": {
                                "required": true
                            }
                        }
                    ]
                }),
            ),
            "configure swarm and fallback" => Reply::tool(
                "update_agent",
                json!({
                    "requestId": new_id(),
                    "agent": kira_for_model,
                    "revision": 1,
                    "name": "Kira",
                    "role": "Frontend",
                    "model": "fixture",
                    "instructions": "Build UI.",
                    "swarmEnabled": true,
                    "swarmModel": "fixture-fast",
                    "swarmMaxParallel": 8,
                    "backupModel": "fixture-backup"
                }),
            ),
            "dispatch hero task" => {
                let project = proj_for_model.lock().map(|g| g.clone()).unwrap_or_default();
                Reply::tool(
                    "handoff_to_project_section",
                    json!({
                        "requestId": new_id(),
                        "project": project,
                        "sectionTitle": "Hero Redesign",
                        "agent": kira_for_model,
                        "task": "Build the animated hero section."
                    }),
                )
            }
            "check activity" => Reply::tool("list_workspace_activity", json!({})),
            _ => Reply::text("Built the animated hero section in index.html."),
        }
    });

    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;

    // Configure Vulp to use the fixture API model and create specialist Kira.
    let initial = browser(&app, "/api/agents", None, 200).await?;
    let guide_rev = initial["guide"]["revision"].as_u64().unwrap_or(1);
    browser(
        &app,
        &format!("/api/agents/{VULP_ID}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide_rev,
            "name": "Vulp",
            "role": "Chief of Staff",
            "model": "fixture",
            "runtime": "api",
            "confirmRuntime": true,
            "instructions": ""
        })),
        200,
    )
    .await?;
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

    // 1. Batch Apply: create project + add member + add section + require device pairing in 1 card.
    let batch_turn =
        send_turn(&app, &format!("/api/agents/{VULP_ID}/turns"), "batch setup").await?;
    let changes = batch_turn["guide"]["changes"]
        .as_array()
        .ok_or("expected batch guide changes")?;
    ensure!(changes.len() == 1, "expected 1 batch card: {changes:?}");
    let change_id = changes[0]["id"].as_str().ok_or("change id")?;
    ensure!(
        changes[0]["change"]["tool"] == "propose_batch_changes",
        "unexpected batch card: {}",
        changes[0]
    );
    let applied = browser(
        &app,
        &format!("/api/guide/changes/{change_id}"),
        Some(json!({"action": "apply", "change": changes[0]["change"]})),
        200,
    )
    .await?;
    ensure!(
        applied["status"] == "applied" && applied["appliedSteps"] == 4,
        "batch apply receipt: {applied}"
    );

    let projects = browser(&app, "/api/projects", None, 200).await?;
    let launchpad = projects["projects"]
        .as_array()
        .and_then(|rows| rows.iter().find(|p| p["name"] == "Launchpad"))
        .ok_or("Launchpad project missing after batch apply")?;
    let project_id = launchpad["id"].as_str().ok_or("project id")?.to_owned();
    *project_id_slot.lock().map_err(|_| "lock")? = project_id.clone();

    let project_detail = browser(&app, &format!("/api/projects/{project_id}"), None, 200).await?;
    ensure!(
        project_detail["members"].as_array().is_some_and(|m| m
            .iter()
            .any(|row| row["agent"] == kira_id && row["write"] == true)),
        "Kira should be write member: {project_detail}"
    );
    ensure!(
        project_detail["sections"]
            .as_array()
            .is_some_and(|s| s.iter().any(|row| row["name"] == "Design System")),
        "Design System section missing: {project_detail}"
    );

    // 2. Update agent with Swarm model + Backup fallback model via Vulp review card.
    let swarm_turn = send_turn(
        &app,
        &format!("/api/agents/{VULP_ID}/turns"),
        "configure swarm and fallback",
    )
    .await?;
    let swarm_change = &swarm_turn["guide"]["changes"][0];
    let swarm_change_id = swarm_change["id"].as_str().ok_or("swarm change id")?;
    let swarm_applied = browser(
        &app,
        &format!("/api/guide/changes/{swarm_change_id}"),
        Some(json!({"action": "apply", "change": swarm_change["change"]})),
        200,
    )
    .await?;
    ensure!(
        swarm_applied["status"] == "applied",
        "swarm update apply failed: {swarm_applied}"
    );
    let agents_after = browser(&app, "/api/agents", None, 200).await?;
    let kira_row = agents_after["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|a| a["id"] == kira_id))
        .ok_or("Kira missing")?;
    ensure!(
        kira_row["swarmEnabled"] == true
            && kira_row["swarmModel"] == "fixture-fast"
            && kira_row["swarmMaxParallel"] == 8
            && kira_row["backupModel"] == "fixture-backup",
        "Swarm/backup settings did not persist: {kira_row}"
    );

    // 3. Auto-Section handoff: omitting `section` creates a fresh "Hero Redesign" section.
    let handoff_turn = send_turn(
        &app,
        &format!("/api/agents/{VULP_ID}/turns"),
        "dispatch hero task",
    )
    .await?;
    let handoff = &handoff_turn["guide"]["handoffs"][0];
    ensure!(
        handoff["sectionName"] == "Hero Redesign",
        "expected auto-created Hero Redesign section: {handoff}"
    );
    let section_id = handoff["section"].as_str().ok_or("section id")?;
    let target_turn = handoff["targetTurn"].as_str().ok_or("target turn")?;

    // Wait for Kira's turn in the newly created section to finish.
    app.wait_row(
        &format!("/api/channels/{section_id}/turns"),
        target_turn,
        |row| row["status"] == "done",
    )
    .await?;

    // 4. Verify 0-token Auto-Report arrived in Vulp's main chat.
    let mut report = None;
    for _ in 0..40 {
        let turns = browser(&app, &format!("/api/agents/{VULP_ID}/turns"), None, 200).await?;
        let rows = turns.as_array().or_else(|| turns["turns"].as_array());
        if let Some(found) = rows.and_then(|rows| {
            rows.iter().find(|t| {
                t["reply"]
                    .as_str()
                    .is_some_and(|r| r.contains("Handoff completed") && r.contains("Hero Redesign"))
            })
        }) {
            report = Some(found.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let report = report.ok_or("expected Vulp auto-report turn")?;
    ensure!(
        report["status"] == "done" && report["text"] == "",
        "auto-report should be a zero-token completed message: {report}"
    );

    // 5. Verify list_workspace_activity exposes recentCompleted handoffs.
    send_turn(
        &app,
        &format!("/api/agents/{VULP_ID}/turns"),
        "check activity",
    )
    .await?;
    let activity = captured_activity
        .lock()
        .map_err(|_| "activity lock")?
        .clone()
        .ok_or("expected list_workspace_activity tool output")?;
    ensure!(
        activity["recentCompleted"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| {
                r["targetTurn"] == target_turn
                    && r["sectionName"] == "Hero Redesign"
                    && r["status"] == "done"
            })),
        "missing recentCompleted entry: {activity}"
    );

    Ok(())
}
