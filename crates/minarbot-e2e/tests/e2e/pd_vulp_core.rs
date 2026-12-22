//! Built-in Vulp (Chief of Staff): editable profile & Swarm persistence,
//! visible Project Handoff threads, live workspace activity, and Decision
//! Model intake routing.

use minarbot_testkit::{
    http::Method,
    http_stub::{HttpStub, StubResponse},
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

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
async fn vulp_profile_edits_swarm_persistence_and_delete_guard() -> Result<()> {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let offered_tools: Arc<Mutex<Vec<String>>> = Arc::default();
    let captured = prompts.clone();
    let offered_ref = offered_tools.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        if let Ok(mut guard) = offered_ref.lock() {
            if guard.is_empty() {
                *guard = request.tool_names();
            }
        }
        if let Ok(mut guard) = captured.lock() {
            let system = request
                .messages()
                .iter()
                .find(|m| m["role"] == "system")
                .and_then(|m| m["content"].as_str())
                .unwrap_or("")
                .to_owned();
            guard.push(system);
        }
        if request.last_user_text() == "render card"
            && !request
                .messages()
                .last()
                .is_some_and(|m| m["role"] == "tool")
        {
            return Reply::tool(
                "render_component",
                json!({
                    "tree": {
                        "type": "stack",
                        "children": [{"type": "metric", "title": "Workspace", "data": "summary"}]
                    },
                    "data": {"summary": {"value": "Ready"}},
                    "actions": []
                }),
            );
        }
        Reply::text("Chief of Staff ready.")
    });
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;

    let initial = browser(&app, "/api/agents", None, 200).await?;
    let guide = initial["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    ensure!(
        guide["name"] == "Vulp"
            && guide["role"] == "Chief of Staff"
            && guide["builtin"] == true
            && guide["instructions"] == "",
        "unexpected default Vulp profile: {guide}"
    );

    // Edit Vulp name, role, layered custom instructions, and Swarm toggle.
    let edited = browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide["revision"],
            "name": "Chief Vulp",
            "role": "Operations",
            "model": "fixture",
            "providerInstance": "codex-test-gateway",
            "instructions": "Always delegate UI work to Kira.",
            "swarmEnabled": true,
            "swarmMaxParallel": 4
        })),
        200,
    )
    .await?;
    ensure!(
        edited["name"] == "Chief Vulp"
            && edited["role"] == "Operations"
            && edited["instructions"] == "Always delegate UI work to Kira."
            && edited["swarmEnabled"] == true
            && edited["swarmMaxParallel"] == 4,
        "edited Vulp: {edited}"
    );

    // Cannot delete built-in Vulp, even after editing.
    browser(
        &app,
        &format!("/api/agents/{guide_id}/delete"),
        Some(json!({"id": new_id()})),
        409,
    )
    .await?;

    // Hide & restore works normally.
    let vis_rev = edited["visibility_revision"].as_u64().unwrap_or(0);
    let hidden = browser(
        &app,
        &format!("/api/agents/{guide_id}/visibility"),
        Some(json!({"id": new_id(), "hidden": true, "revision": vis_rev})),
        200,
    )
    .await?;
    ensure!(hidden["hidden"] == true, "expected hidden=true: {hidden}");
    let restored = browser(
        &app,
        &format!("/api/agents/{guide_id}/visibility"),
        Some(json!({"id": new_id(), "hidden": false, "revision": hidden["revision"]})),
        200,
    )
    .await?;
    ensure!(
        restored["hidden"] == false,
        "expected hidden=false: {restored}"
    );

    // Restart server and verify owner edits were not overwritten by initialize().
    app.restart().await?;
    let after_restart = browser(&app, "/api/agents", None, 200).await?;
    let persisted = after_restart["guide"].clone();
    ensure!(
        persisted["name"] == "Chief Vulp"
            && persisted["role"] == "Operations"
            && persisted["instructions"] == "Always delegate UI work to Kira."
            && persisted["swarmEnabled"] == true
            && persisted["swarmMaxParallel"] == 4,
        "Vulp edits lost after restart: {persisted}"
    );

    // Send a turn and verify layered instructions include both core ops and custom instructions.
    send_turn(&app, &format!("/api/agents/{guide_id}/turns"), "status?").await?;
    let recorded = prompts
        .lock()
        .map_err(|_| "prompt lock")?
        .last()
        .cloned()
        .ok_or("no system prompt captured")?;
    ensure!(
        recorded.contains("You are Chief Vulp")
            && recorded.contains("Chief of Staff")
            && recorded.contains("Owner custom instructions")
            && recorded.contains("Always delegate UI work to Kira.")
            && recorded.contains("handoff_to_project_section"),
        "layered system prompt missing expected sections: {recorded}"
    );

    // Panel reports friendly workspace display name (never raw guide UUID) and hides Computer.
    let panel = browser(&app, &format!("/api/agents/{guide_id}/panel"), None, 200).await?;
    ensure!(
        panel["workspace"]["name"] == "Chief Vulp workspace" && panel["computer"].is_null(),
        "unexpected Vulp panel metadata: {panel}"
    );

    // Direct conversations with the Chief of Staff support private requests too.
    let offered = offered_tools.lock().map_err(|_| "tools lock")?.clone();
    for tool in [
        "show_surface",
        "render_component",
        "ask_user",
        "request_secret",
    ] {
        ensure!(
            offered.iter().any(|name| name == tool),
            "Vulp missing interactive UI tool {tool}: {offered:?}"
        );
    }
    let rendered = send_turn(
        &app,
        &format!("/api/agents/{guide_id}/turns"),
        "render card",
    )
    .await?;
    ensure!(
        rendered["componentReplies"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "Vulp render_component output missing: {rendered}"
    );
    Ok(())
}

#[tokio::test]
async fn vulp_handoffs_dispatch_into_visible_project_threads_and_enforce_membership() -> Result<()>
{
    let kira_id = new_id();
    let outsider_id = new_id();
    let project_id = new_id();
    let kira_ref = kira_id.clone();
    let outsider_ref = outsider_id.clone();
    let project_ref = project_id.clone();

    let tool_results: Arc<Mutex<Vec<Value>>> = Arc::default();
    let results_ref = tool_results.clone();

    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let msgs = request.messages();
        let last = msgs.last();
        if last.is_some_and(|m| m["role"] == "tool") {
            if let Ok(mut guard) = results_ref.lock() {
                if let Some(content) = last.and_then(|m| m["content"].as_str()) {
                    guard.push(serde_json::from_str(content).unwrap_or_else(|_| json!(content)));
                }
            }
            return Reply::text("Handled.");
        }
        match request.last_user_text().as_str() {
            "try outsider" => Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": project_ref,
                    "agent": outsider_ref,
                    "task": "Should fail because outsider is not a member"
                }),
            ),
            "handoff section" => Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": project_ref,
                    "newSection": false,
                    "agent": kira_ref,
                    "task": "Build the Promo Q1 hero section."
                }),
            ),
            "handoff thread" => Reply::tool(
                "handoff_to_project_thread",
                json!({
                    "requestId": new_id(),
                    "project": project_ref,
                    "agent": kira_ref,
                    "title": "Pricing polish",
                    "task": "Audit mobile pricing spacing."
                }),
            ),
            "list agents" => Reply::tool("list_guide_agents", json!({})),
            "swarm blocked" | "swarm handoff" => Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": project_ref,
                    "newSection": false,
                    "agent": kira_ref,
                    "swarm": true,
                    "task": "Run parallel three.js upgrade"
                }),
            ),
            "activity" => Reply::tool("list_workspace_activity", json!({})),
            _ => Reply::text("Completed project task cleanly."),
        }
    });

    let root = TestRoot::new()?;
    let projects_root = root.path().join("Projects");
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("projectRoot", projects_root.to_string_lossy())
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;

    for (id, name, role) in [
        (&kira_id, "Kira", "Frontend"),
        (&outsider_id, "Outsider", "Guest"),
    ] {
        app.post_expect(
            "/api/agents",
            json!({"id": id, "name": name, "role": role, "model": "fixture", "instructions": "Work cleanly."}),
            201,
        )
        .await?;
    }
    let project = app
        .post_expect(
            "/api/projects",
            json!({
                "id": project_id,
                "name": "Promo Q1",
                "description": "Launch workspace.",
                "folders": [{"mode": "new"}],
                "members": [{"agent": kira_id, "write": true}],
                "confirmWrite": true
            }),
            200,
        )
        .await?;
    let section_id = project["sections"][0]["id"]
        .as_str()
        .ok_or("section id")?
        .to_owned();

    let agents = browser(&app, "/api/agents", None, 200).await?;
    let vulp = &agents["guide"];
    let vulp_id = vulp["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{vulp_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": vulp["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;

    // 1. Non-member handoff must fail (no backend bypass).
    let outsider_turn = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "try outsider",
    )
    .await?;
    ensure!(
        outsider_turn["guide"]["handoffs"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "non-member handoff should not persist: {outsider_turn}"
    );
    {
        let results = tool_results.lock().map_err(|_| "lock")?;
        let last = results.last().ok_or("missing outsider tool result")?;
        ensure!(
            last.to_string().contains("not a member"),
            "expected non-member error: {last}"
        );
    }

    // 2. Project section handoff lands inside Promo Q1 #general and executes visibly.
    let sec_turn = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "handoff section",
    )
    .await?;
    let sec_handoff = &sec_turn["guide"]["handoffs"][0];
    ensure!(
        sec_handoff["kind"] == "project_section"
            && sec_handoff["projectName"] == "Promo Q1"
            && sec_handoff["agentName"] == "Kira"
            && sec_handoff["url"] == format!("/rooms/{section_id}"),
        "unexpected section handoff metadata: {sec_handoff}"
    );
    let target_turn_id = sec_handoff["targetTurn"].as_str().ok_or("targetTurn")?;
    let room_turn = app
        .wait_row(
            &format!("/api/channels/{section_id}/turns"),
            target_turn_id,
            |r| r["status"] == "done",
        )
        .await?;
    ensure!(
        room_turn["text"]
            .as_str()
            .is_some_and(|t| t.contains("[Handoff from Vulp → @Kira]")
                && t.contains("Build the Promo Q1 hero section.")),
        "visible handoff missing in project section: {room_turn}"
    );

    // 3. Project thread handoff attaches thread to Promo Q1 and runs Kira inside it.
    let th_turn = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "handoff thread",
    )
    .await?;
    let th_handoff = &th_turn["guide"]["handoffs"][0];
    let thread_id = th_handoff["thread"].as_str().ok_or("thread id")?.to_owned();
    ensure!(
        th_handoff["kind"] == "project_thread"
            && th_handoff["url"] == format!("/agents/{kira_id}/conversations/{thread_id}"),
        "unexpected project thread handoff: {th_handoff}"
    );
    app.wait_row(
        &format!("/api/threads/{thread_id}/turns"),
        th_handoff["targetTurn"].as_str().ok_or("targetTurn")?,
        |r| r["status"] == "done",
    )
    .await?;
    let reloaded_project = app.get(&format!("/api/projects/{project_id}")).await?;
    ensure!(
        reloaded_project["threads"]
            .as_array()
            .is_some_and(|threads| threads
                .iter()
                .any(|t| t["id"] == thread_id && t["name"] == "Pricing polish")),
        "handoff thread missing from Project threads: {reloaded_project}"
    );

    // 4. list_workspace_activity reports active Projects.
    send_turn(&app, &format!("/api/agents/{vulp_id}/turns"), "activity").await?;
    let activity = tool_results
        .lock()
        .map_err(|_| "lock")?
        .last()
        .cloned()
        .ok_or("missing activity")?;
    ensure!(
        activity["projects"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|p| p["name"] == "Promo Q1")),
        "list_workspace_activity missing Promo Q1: {activity}"
    );

    // 5. list_guide_agents exposes swarmEnabled, and swarm handoffs require swarmEnabled=true on target.
    send_turn(&app, &format!("/api/agents/{vulp_id}/turns"), "list agents").await?;
    {
        let results = tool_results.lock().map_err(|_| "lock")?;
        let listed = results.last().ok_or("missing agent list")?;
        ensure!(
            listed["items"].as_array().is_some_and(|rows| rows
                .iter()
                .any(|a| a["id"] == kira_id && a["swarmEnabled"] == false)),
            "expected swarmEnabled=false for Kira in list_guide_agents: {listed}"
        );
    }

    let blocked_swarm = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "swarm blocked",
    )
    .await?;
    ensure!(
        blocked_swarm["guide"]["handoffs"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "swarm handoff should be blocked when target swarmEnabled is false: {blocked_swarm}"
    );
    {
        let results = tool_results.lock().map_err(|_| "lock")?;
        let last = results.last().ok_or("missing blocked swarm tool result")?;
        ensure!(
            last.to_string().contains("Subagent Swarm enabled"),
            "expected Subagent Swarm gate error: {last}"
        );
    }

    let list = browser(&app, "/api/agents", None, 200).await?;
    let kira_profile = list["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|a| a["id"] == kira_id))
        .ok_or("Kira missing from /api/agents")?;
    browser(
        &app,
        &format!("/api/agents/{kira_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": kira_profile["revision"],
            "name": "Kira",
            "role": "Frontend",
            "model": "fixture",
            "instructions": "Work cleanly.",
            "swarmEnabled": true,
            "swarmMaxParallel": 4
        })),
        200,
    )
    .await?;

    let swarm_turn = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "swarm handoff",
    )
    .await?;
    let swarm_handoff = &swarm_turn["guide"]["handoffs"][0];
    let swarm_target_turn = swarm_handoff["targetTurn"].as_str().ok_or("targetTurn")?;
    let dispatched_swarm = app
        .wait_row(
            &format!("/api/channels/{section_id}/turns"),
            swarm_target_turn,
            |r| r["status"] == "done",
        )
        .await?;
    ensure!(
        dispatched_swarm["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("/swarm [Handoff from Vulp → @Kira]")),
        "expected /swarm prefix on swarm handoff target turn: {dispatched_swarm}"
    );
    // 6. Verify renamed Chief of Staff identity propagates to prompt, self-tools, and handoffs.
    let before_rename = browser(&app, "/api/agents", None, 200).await?;
    let vulp_rev = before_rename["guide"]["revision"].clone();
    browser(
        &app,
        &format!("/api/agents/{vulp_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": vulp_rev,
            "name": "Alpha",
            "role": "Chief of Staff",
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;

    send_turn(&app, &format!("/api/agents/{vulp_id}/turns"), "list agents").await?;
    {
        let results = tool_results.lock().map_err(|_| "lock")?;
        let listed = results.last().ok_or("missing renamed agent list")?;
        ensure!(
            listed["self"]["name"] == "Alpha" && listed["self"]["id"] == vulp_id,
            "expected self.name=Alpha in list_guide_agents: {listed}"
        );
    }

    let renamed_turn = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "handoff section",
    )
    .await?;
    let renamed_target = renamed_turn["guide"]["handoffs"][0]["targetTurn"]
        .as_str()
        .ok_or("renamed targetTurn")?;
    let renamed_room_turn = app
        .wait_row(
            &format!("/api/channels/{section_id}/turns"),
            renamed_target,
            |r| r["status"] == "done",
        )
        .await?;
    ensure!(
        renamed_room_turn["text"]
            .as_str()
            .is_some_and(|t| t.contains("[Handoff from Alpha → @Kira]")),
        "expected renamed handoff sender Alpha: {renamed_room_turn}"
    );
    Ok(())
}

#[tokio::test]
async fn vulp_decision_model_routes_prompts_and_skips_when_disabled() -> Result<()> {
    let system_prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let captured = system_prompts.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        if let Ok(mut guard) = captured.lock() {
            guard.push(request.system());
        }
        Reply::text("Routed.")
    });

    let provider = HttpStub::start(|req| {
        if req.path().ends_with("/check")
            || String::from_utf8_lossy(&req.body).contains("diagnostic")
        {
            return StubResponse::json(&json!({"answers": {}, "usage": {"input_tokens": 10, "output_tokens": 0}}));
        }
        StubResponse::json(&json!({
            "answers": {
                "intent": {"type": "choice", "choice": "project_handoff", "probabilities": {"project_handoff": 0.94, "direct_chat": 0.06}},
                "project": {"type": "choice", "choice": "project_0", "probabilities": {"project_0": 0.91, "none": 0.09}},
                "agent": {"type": "choice", "choice": "agent_0", "probabilities": {"agent_0": 0.89, "none": 0.11}}
            },
            "usage": {"input_tokens": 80, "output_tokens": 12}
        }))
    })
    .await?;

    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("testKeyring", json!({}))
                .option("decisionOrigin", provider.origin()),
        )
        .await?;

    let kira_id = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": kira_id, "name": "Kira", "role": "Frontend", "model": "fixture", "instructions": "Build UI."}),
        201,
    )
    .await?;
    app.post_expect(
        "/api/projects",
        json!({
            "id": new_id(),
            "name": "Promo Q1",
            "members": [{"agent": kira_id, "write": false}]
        }),
        200,
    )
    .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let vulp = &agents["guide"];
    let vulp_id = vulp["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{vulp_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": vulp["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;

    // A: Decision model off -> no route stored.
    let before = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "build hero in Promo Q1",
    )
    .await?;
    ensure!(
        before["guide"]["route"].is_null() && provider.requests().is_empty(),
        "decision model ran while disabled: {before}"
    );

    // B: Enable Decision model with routing=true.
    browser(
        &app,
        "/api/settings/decisions",
        Some(json!({
            "id": new_id(),
            "revision": 0,
            "enabled": true,
            "memory": false,
            "routing": true,
            "ui": false,
            "provider": "openrouter",
            "model": "",
            "key": {"provider": "openrouter", "value": "sk-or-vulp-test"}
        })),
        200,
    )
    .await?;

    let routed = send_turn(
        &app,
        &format!("/api/agents/{vulp_id}/turns"),
        "suruh Kira bikin pricing section di Promo Q1",
    )
    .await?;
    ensure!(
        !provider.requests().is_empty(),
        "expected decision model request"
    );
    let route = &routed["guide"]["route"];
    ensure!(
        route["intent"] == "project_handoff"
            && route["projectName"] == "Promo Q1"
            && route["agentName"] == "Kira"
            && route["summary"] == "Project Handoff → Promo Q1 → Kira",
        "unexpected Vulp route payload: {route}"
    );
    let prompt = system_prompts
        .lock()
        .map_err(|_| "lock")?
        .last()
        .cloned()
        .ok_or("missing prompt")?;
    ensure!(
        prompt.contains("Decision Model intake route (`project_handoff`")
            && prompt.contains("Promo Q1"),
        "route hint missing from Vulp prompt: {prompt}"
    );
    Ok(())
}

mod host_repair_followup;
mod remote_handoff;
