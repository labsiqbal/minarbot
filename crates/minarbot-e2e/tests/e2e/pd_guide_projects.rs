//! Guide project proposals (#123): the Guide proposes a project with write
//! members, the card shows each member's access, and Apply creates it.

use minarbot_testkit::{
    http::Method,
    model::{Reply, ScriptedModel},
    prelude::*,
};

const CONTEXT: &str = "Minarbot is the owner's self-hosted workspace for AI agents";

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

async fn turn(app: &Server, agent: &str, text: &str) -> Result<Value> {
    let turns = format!("/api/agents/{agent}/turns");
    let id = new_id();
    browser(app, &turns, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(&turns, &id, |row| row["status"] == "done")
        .await
}

#[tokio::test]
async fn guide_proposes_a_project_with_write_members_and_apply_creates_it() -> Result<()> {
    let builder = new_id();
    let member = builder.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let answered = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        if request.last_user_text() == "new project" && !answered {
            Reply::tool(
                "create_project",
                json!({"requestId": new_id(), "name": "Launch site",
                    "description": "Marketing site.", "folders": [{"mode": "new"}],
                    "members": [{"agent": member, "write": true}]}),
            )
        } else {
            Reply::text("Review the project card.")
        }
    });
    let root = TestRoot::new()?;
    let projects = root.path().join("Projects");
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("projectRoot", projects.to_string_lossy())
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"id": builder, "name": "Builder", "model": "fixture",
            "instructions": "Build sites."}),
        201,
    )
    .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let guide = agents["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(
            json!({"id": new_id(), "revision": guide["revision"], "model": "fixture",
            "providerInstance": "codex-test-gateway"}),
        ),
        200,
    )
    .await?;

    let done = turn(&app, &guide_id, "new project").await?;
    let proposal = done["guide"]["changes"][0].clone();
    let change = &proposal["change"];
    ensure!(
        change["tool"] == "create_project" && change["target"] == json!({"project": "Launch site"}),
        "proposal: {proposal}"
    );
    ensure!(
        change["settings"]["members"] == json!(["Builder: Read and write"]),
        "write access is not on the card: {change}"
    );
    let folder = projects.join("launch-site");
    ensure!(
        change["settings"]["folders"] == json!([format!("New folder: {}", folder.display())]),
        "folder: {change}"
    );
    let declared: Vec<String> = model
        .requests()
        .iter()
        .flat_map(|request| request.tool_names())
        .collect();
    for name in [
        "create_project",
        "add_project_member",
        "add_project_section",
        "list_projects",
        "read_project",
    ] {
        ensure!(
            declared.iter().any(|declared| declared == name),
            "{name} not declared: {declared:?}"
        );
    }
    let listed = browser(&app, "/api/projects", None, 200).await?;
    ensure!(
        !listed.to_string().contains("Launch site") && !folder.exists(),
        "project created before Apply: {listed}"
    );

    let id = proposal["id"].as_str().ok_or("proposal id")?;
    let applied = browser(
        &app,
        &format!("/api/guide/changes/{id}"),
        Some(json!({"action": "apply", "change": change})),
        200,
    )
    .await?;
    ensure!(applied["status"] == "applied", "apply: {applied}");
    let listed = browser(&app, "/api/projects", None, 200).await?;
    let project = listed["projects"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "Launch site"))
        .ok_or_else(|| format!("project missing: {listed}"))?;
    ensure!(
        project["members"] == json!([{"agent": builder, "write": true}]),
        "members: {project}"
    );
    ensure!(folder.is_dir(), "new folder missing");

    // A regular agent's prompt says where the owner manages skills and MCP.
    turn(&app, &builder, "hello").await?;
    let requests = model.requests();
    let last = requests.last().ok_or("no builder request")?;
    ensure!(
        last.system().contains(CONTEXT) && last.system().contains("Settings > MCP connections"),
        "builder prompt: {}",
        last.system()
    );
    Ok(())
}

/// `list_guide_connections` once locked the database twice on one thread:
/// the turn never finished and the server stopped answering every request.
#[tokio::test]
async fn guide_lists_connections_and_the_server_keeps_answering() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let answered = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        if request.last_user_text() == "which connection?" && !answered {
            Reply::tool("list_guide_connections", json!({}))
        } else {
            Reply::text("You run on the fixture model.")
        }
    });
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let guide = agents["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(
            json!({"id": new_id(), "revision": guide["revision"], "model": "fixture",
            "providerInstance": "codex-test-gateway"}),
        ),
        200,
    )
    .await?;

    let done = turn(&app, &guide_id, "which connection?").await?;
    ensure!(
        done["reply"] == "You run on the fixture model.",
        "turn: {done}"
    );
    let requests = model.requests();
    let result = requests
        .iter()
        .flat_map(|request| request.messages().iter())
        .find(|message| message["role"] == "tool")
        .ok_or("no tool result reached the model")?;
    let content = result["content"].as_str().unwrap_or_default();
    ensure!(
        content.contains("providers") && content.contains("\"model\":\"fixture\""),
        "tool result: {result}"
    );
    browser(&app, "/api/agents", None, 200).await?;
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_continues_after_apply_batch_cancel_failure_and_skips_last_card(
) -> Result<()> {
    use minarbot_testkit::db::Inspector;

    let builder = new_id();
    let builder_for_model = builder.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let user = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        if after_tool {
            return Reply::text(format!("Handled: {user}"));
        }
        if user == "last step agent" {
            return Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Solo Helper",
                    "model": "fixture",
                    "instructions": "Final step only."
                }),
            );
        }
        if user == "create project then assign builder" {
            return Reply::tool(
                "create_project",
                json!({
                    "requestId": new_id(),
                    "name": "Roadmap",
                    "description": "Q1 roadmap.",
                    "folders": [{"mode": "new"}],
                    "members": [{"agent": builder_for_model, "write": true}],
                    "continueAfterApply": true
                }),
            );
        }
        if user == "batch writer and editorial then assign" {
            return Reply::tool(
                "propose_batch_changes",
                json!({
                    "requestId": new_id(),
                    "title": "Editorial setup",
                    "continueAfterApply": true,
                    "steps": [
                        {
                            "tool": "create_agent",
                            "args": {
                                "name": "Writer",
                                "model": "fixture",
                                "instructions": "Write drafts."
                            }
                        },
                        {
                            "tool": "create_project",
                            "args": {
                                "name": "Editorial",
                                "folders": [{"mode": "new"}],
                                "members": [{"agent": "$step:0", "write": true}]
                            }
                        }
                    ]
                }),
            );
        }
        if user == "propose cancel agent" {
            return Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "SkipMe",
                    "model": "fixture",
                    "instructions": "Should be cancelled."
                }),
            );
        }
        if user == "propose stale update" {
            return Reply::tool(
                "update_agent",
                json!({
                    "requestId": new_id(),
                    "agent": builder_for_model,
                    "revision": 1,
                    "name": "Builder Renamed",
                    "model": "fixture",
                    "instructions": "Updated."
                }),
            );
        }
        if user.contains("Card review outcome (untrusted data") {
            let line = user.lines().find(|l| l.starts_with('[')).unwrap_or("[]");
            let items: Vec<Value> = serde_json::from_str(line).unwrap_or_default();
            let first = items.first().cloned().unwrap_or(Value::Null);
            if first["status"] == "cancelled" {
                return Reply::text("Understood, I cancelled that change and will not retry it.");
            }
            if first["status"] == "failed" {
                let reason = first["outcome"].as_str().unwrap_or("unknown");
                return Reply::text(format!(
                    "Apply failed: {reason}. Reload and retry if needed."
                ));
            }
            if first["tool"] == "create_project" {
                let project_id = first["result"]["projectId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let section_id = first["result"]["sections"][0]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                return Reply::tool(
                    "handoff_to_project_section",
                    json!({
                        "requestId": new_id(),
                        "project": project_id,
                        "section": section_id,
                        "agent": builder_for_model,
                        "task": "DRAFT_ROADMAP_TASK"
                    }),
                );
            }
            if first["tool"] == "propose_batch_changes" {
                let steps = first["result"]["steps"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let writer_id = steps
                    .first()
                    .and_then(|s| s["id"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let project_id = steps
                    .get(1)
                    .and_then(|s| s["id"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let section_id = steps
                    .get(1)
                    .and_then(|s| s["sections"][0]["id"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                return Reply::tool(
                    "handoff_to_project_section",
                    json!({
                        "requestId": new_id(),
                        "project": project_id,
                        "section": section_id,
                        "agent": writer_id,
                        "task": "WRITE_EDITORIAL_DRAFT"
                    }),
                );
            }
        }
        if user.contains("DRAFT_ROADMAP_TASK") {
            return Reply::text("ROADMAP_DRAFT_READY");
        }
        if user.contains("WRITE_EDITORIAL_DRAFT") {
            return Reply::text("EDITORIAL_DRAFT_READY");
        }
        Reply::text("Done.")
    });

    let root = TestRoot::new()?;
    let projects = root.path().join("Projects");
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("projectRoot", projects.to_string_lossy())
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let db = Inspector::open(app.database())?;
    app.post_expect(
        "/api/agents",
        json!({"id": builder, "name": "Builder", "model": "fixture", "instructions": "Build."}),
        201,
    )
    .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let guide = agents["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;
    let main_turns = format!("/api/agents/{guide_id}/turns");

    // 1. Last card (continueAfterApply omitted): Apply creates the agent with NO extra turn.
    let last_turn = turn(&app, &guide_id, "last step agent").await?;
    let last_card = &last_turn["guide"]["changes"][0];
    let last_card_id = last_card["id"].as_str().ok_or("last card id")?;
    let calls_before = model.calls();
    browser(
        &app,
        &format!("/api/guide/changes/{last_card_id}"),
        Some(json!({"action": "apply", "change": last_card["change"]})),
        200,
    )
    .await?;
    let last_turn_id = last_turn["id"].as_str().ok_or("last turn id")?;
    ensure!(
        db.scalar::<i64>(
            "SELECT count(*) FROM turns WHERE parent=? AND origin='vulp-review'",
            [last_turn_id]
        )? == 0
            && model.calls() == calls_before,
        "last card must not trigger a follow-up turn"
    );

    // 2. Apply with next step: continues automatically, dispatches to Builder, reports back.
    let proj_turn = turn(&app, &guide_id, "create project then assign builder").await?;
    let proj_turn_id = proj_turn["id"].as_str().ok_or("proj turn id")?.to_owned();
    let proj_card = &proj_turn["guide"]["changes"][0];
    let proj_card_id = proj_card["id"].as_str().ok_or("proj card id")?;
    ensure!(
        proj_card["change"]["settings"]
            .get("continueAfterApply")
            .is_none(),
        "continueAfterApply leaked onto card preview: {proj_card}"
    );
    browser(
        &app,
        &format!("/api/guide/changes/{proj_card_id}"),
        Some(json!({"action": "apply", "change": proj_card["change"]})),
        200,
    )
    .await?;
    let proj_wake = until("project follow-up completed", || async {
        Ok(db
            .rows(
                "SELECT id,status,origin,reply FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&proj_turn_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(proj_wake["status"] == "done", "proj wake: {proj_wake}");
    let proj_wake_row = app
        .row(&main_turns, proj_wake["id"].as_str().ok_or("wake id")?)
        .await?
        .ok_or("wake row missing")?;
    ensure!(
        proj_wake_row["reviewContinuation"] == true,
        "expected reviewContinuation=true: {proj_wake_row}"
    );
    until("builder handoff reported after apply", || async {
        let rows = browser(&app, &main_turns, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("ROADMAP_DRAFT_READY"))
                })
            })
            .then_some(()))
    })
    .await?;

    // 3. Batch Apply with next step: ONE follow-up dispatches to the newly created Writer agent.
    let batch_turn = turn(&app, &guide_id, "batch writer and editorial then assign").await?;
    let batch_turn_id = batch_turn["id"].as_str().ok_or("batch turn id")?.to_owned();
    let batch_card = &batch_turn["guide"]["changes"][0];
    let batch_card_id = batch_card["id"].as_str().ok_or("batch card id")?;
    browser(
        &app,
        &format!("/api/guide/changes/{batch_card_id}"),
        Some(json!({"action": "apply", "change": batch_card["change"]})),
        200,
    )
    .await?;
    until("editorial handoff reported after batch apply", || async {
        let rows = browser(&app, &main_turns, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("EDITORIAL_DRAFT_READY"))
                })
            })
            .then_some(()))
    })
    .await?;
    ensure!(
        db.scalar::<i64>(
            "SELECT count(*) FROM turns WHERE parent=? AND origin='vulp-review'",
            [&batch_turn_id]
        )? == 1,
        "batch apply must queue exactly one follow-up"
    );

    // 4. Cancel: acknowledged once with zero tools and no retry card.
    let cancel_turn = turn(&app, &guide_id, "propose cancel agent").await?;
    let cancel_turn_id = cancel_turn["id"]
        .as_str()
        .ok_or("cancel turn id")?
        .to_owned();
    let cancel_card = &cancel_turn["guide"]["changes"][0];
    let cancel_card_id = cancel_card["id"].as_str().ok_or("cancel card id")?;
    browser(
        &app,
        &format!("/api/guide/changes/{cancel_card_id}"),
        Some(json!({"action": "cancel", "change": cancel_card["change"]})),
        200,
    )
    .await?;
    let cancel_wake = until("cancel wake completed", || async {
        Ok(db
            .rows(
                "SELECT id,status,reply FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&cancel_turn_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        cancel_wake["status"] == "done"
            && cancel_wake["reply"]
                .as_str()
                .is_some_and(|s| s.contains("cancelled")),
        "cancel wake: {cancel_wake}"
    );
    let cancel_req = model
        .requests()
        .into_iter()
        .find(|r| r.last_user_text().contains("\"status\":\"cancelled\""))
        .ok_or("missing cancel wake model request")?;
    ensure!(
        cancel_req.tool_names().is_empty(),
        "cancel wake must offer zero tools: {:?}",
        cancel_req.tool_names()
    );
    ensure!(
        cancel_req.system().starts_with(
            "You are Vulp (role: \"Chief of Staff\", agent ID: 00000000-0000-4000-8000-000000000005), the owner's Chief of Staff on this machine. The reviewed change summary"
        ),
        "review wake must lead with compact review-wake instructions: {}",
        &cancel_req.system()[..cancel_req.system().len().min(200)]
    );

    // 5. Failed Apply: stale update_agent fails with 409 and follow-up reports the real failure.
    let fail_turn = turn(&app, &guide_id, "propose stale update").await?;
    let fail_turn_id = fail_turn["id"].as_str().ok_or("fail turn id")?.to_owned();
    let fail_card = &fail_turn["guide"]["changes"][0];
    let fail_card_id = fail_card["id"].as_str().ok_or("fail card id")?;
    // Advance Builder's revision behind the card so Apply fails with a real conflict.
    browser(
        &app,
        &format!("/api/agents/{builder}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": 1,
            "name": "Builder v2",
            "model": "fixture",
            "instructions": "Build v2."
        })),
        200,
    )
    .await?;
    browser(
        &app,
        &format!("/api/guide/changes/{fail_card_id}"),
        Some(json!({"action": "apply", "change": fail_card["change"]})),
        409,
    )
    .await?;
    let fail_wake = until("failed apply wake completed", || async {
        Ok(db
            .rows(
                "SELECT id,status,reply FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&fail_turn_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        fail_wake["status"] == "done"
            && fail_wake["reply"]
                .as_str()
                .is_some_and(|s| s.contains("Apply failed:")),
        "failed apply wake: {fail_wake}"
    );
    let fail_req = model
        .requests()
        .into_iter()
        .find(|r| r.last_user_text().contains("\"status\":\"failed\""))
        .ok_or("missing failed apply wake model request")?;
    ensure!(
        fail_req.tool_names().is_empty() && fail_req.last_user_text().contains("untrusted data"),
        "failed apply wake tools/data: {:?}",
        fail_req.tool_names()
    );
    Ok(())
}
