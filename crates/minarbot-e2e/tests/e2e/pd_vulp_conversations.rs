//! Multiple Chief of Staff conversations (#274): admission, full Chief of Staff
//! tools, isolated history/cards/private value requests, handoff reports and
//! wakes returning to their originating conversation, lifecycle operations,
//! and project-section refusal messaging.

use minarbot_testkit::{
    db::Inspector,
    http::Method,
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

const RESPOND_SECRET: &str = "/api/secret-requests/respond";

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

async fn configure_chief_of_staff(app: &Server) -> Result<String> {
    let agents = browser(app, "/api/agents", None, 200).await?;
    let guide = &agents["guide"];
    let id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        app,
        &format!("/api/agents/{id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;
    Ok(id)
}

async fn send_done(app: &Server, path: &str, text: &str) -> Result<Value> {
    let id = new_id();
    browser(app, path, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(path, &id, |row| row["status"] == "done").await
}

type CapturedTools = Arc<Mutex<Vec<(String, Vec<String>)>>>;

#[tokio::test]
async fn chief_of_staff_secondary_conversations_tools_cards_history_and_lifecycle() -> Result<()> {
    let captured_tools: CapturedTools = Arc::default();
    let tools_ref = captured_tools.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let last_user = request.last_user_text();
        if let Ok(mut guard) = tools_ref.lock() {
            guard.push((last_user.clone(), request.tool_names()));
        }
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            if last_user == "propose and open screen" && !request.called("open_guide_screen") {
                return Reply::tool("open_guide_screen", json!({"screen": "settings.providers"}));
            }
            return Reply::text(format!("Done: {last_user}"));
        }
        match last_user.as_str() {
            "propose and open screen" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Secondary Helper",
                    "model": "fixture",
                    "instructions": "Help with secondary tasks."
                }),
            ),
            "ask private value" => Reply::tool(
                "request_secret",
                json!({
                    "kind": "secret",
                    "reason": "Connect test token.",
                    "origin": "https://example.org"
                }),
            ),
            _ => Reply::text(format!("Reply: {last_user}")),
        }
    });

    let root = TestRoot::new()?;
    let mut app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("testKeyring", json!({})),
        )
        .await?;
    let vulp_id = configure_chief_of_staff(&app).await?;
    let main_turns = format!("/api/agents/{vulp_id}/turns");

    // Seed an existing unusable thread created before this change, then restart.
    let legacy_thread = new_id();
    app.edit_database(|db| {
        db.execute(
            "INSERT INTO threads(id,agent,name) VALUES(?,?,?)",
            (&legacy_thread, &vulp_id, "New conversation"),
        )?;
        Ok(())
    })
    .await?;
    app.restart().await?;

    // Create a second conversation through the public API.
    let thread_b = new_id();
    let created_b = browser(
        &app,
        &format!("/api/agents/{vulp_id}/threads"),
        Some(json!({"id": thread_b, "name": "New conversation"})),
        200,
    )
    .await?;
    ensure!(created_b["id"] == thread_b, "created thread: {created_b}");

    let legacy_turns = format!("/api/threads/{legacy_thread}/turns");
    let turns_b = format!("/api/threads/{thread_b}/turns");

    // 1. History isolation across Main chat and secondary conversations.
    send_done(&app, &main_turns, "MAIN_ONLY_MARKER").await?;
    send_done(&app, &turns_b, "THREAD_B_MARKER").await?;
    send_done(&app, &main_turns, "MAIN_FOLLOWUP_CHECK").await?;

    let requests = model.requests();
    let req_b = requests
        .iter()
        .find(|r| r.last_user_text() == "THREAD_B_MARKER")
        .ok_or("missing thread B request")?;
    let req_b_json = serde_json::to_string(&req_b.messages())?;
    ensure!(
        !req_b_json.contains("MAIN_ONLY_MARKER"),
        "Main chat history leaked into secondary conversation: {req_b_json}"
    );
    let req_main_2 = requests
        .iter()
        .find(|r| r.last_user_text() == "MAIN_FOLLOWUP_CHECK")
        .ok_or("missing second main request")?;
    let req_main_2_json = serde_json::to_string(&req_main_2.messages())?;
    ensure!(
        req_main_2_json.contains("MAIN_ONLY_MARKER")
            && !req_main_2_json.contains("THREAD_B_MARKER"),
        "Main chat history mismatch: {req_main_2_json}"
    );

    // 2. Secondary conversation gets the Chief of Staff tools.
    {
        let offered = captured_tools
            .lock()
            .map_err(|_| "tools lock")?
            .iter()
            .find(|(prompt, _)| prompt == "THREAD_B_MARKER")
            .map(|(_, tools)| tools.clone())
            .ok_or("missing captured tools for thread B")?;
        for expected in [
            "create_agent",
            "open_guide_screen",
            "handoff_to_project_section",
            "list_workspace_activity",
            "request_secret",
            "show_surface",
            "render_component",
            "ask_user",
        ] {
            ensure!(
                offered.iter().any(|tool| tool == expected),
                "secondary Chief of Staff conversation missing {expected}: {offered:?}"
            );
        }
    }

    // 3. Proposal cards, screens, and private value requests work and stay isolated.
    let prop_turn = send_done(&app, &turns_b, "propose and open screen").await?;
    let change = prop_turn["guide"]["changes"][0].clone();
    ensure!(
        change["status"] == "pending"
            && change["change"]["tool"] == "create_agent"
            && prop_turn["guide"]["screens"] == json!(["settings.providers"]),
        "expected pending proposal and screen in thread B: {prop_turn}"
    );

    // Pre-existing thread A becomes usable and requests a private value while B's card is pending.
    let secret_turn_id = new_id();
    browser(
        &app,
        &legacy_turns,
        Some(json!({"id": secret_turn_id, "text": "ask private value"})),
        202,
    )
    .await?;
    let secret_row = app
        .wait_row(&legacy_turns, &secret_turn_id, |r| {
            r["harnessApprovals"][0]["kind"] == "secret"
                || r["status"] == "done"
                || r["status"] == "failed"
        })
        .await?;
    let secret_card = &secret_row["harnessApprovals"][0];
    ensure!(
        secret_card["kind"] == "secret" && secret_card["state"] == "approval",
        "expected pending private value card in legacy thread: {secret_row}"
    );

    // Verify strict isolation across Main chat, legacy thread A, and thread B.
    let main_history = browser(&app, &main_turns, None, 200).await?;
    let a_history = browser(&app, &legacy_turns, None, 200).await?;
    let b_history = browser(&app, &turns_b, None, 200).await?;
    let has_proposal = |history: &Value| {
        history.as_array().is_some_and(|rows| {
            rows.iter().any(|r| {
                r["guide"]["changes"]
                    .as_array()
                    .is_some_and(|c| !c.is_empty())
            })
        })
    };
    let has_secret = |history: &Value| {
        history.as_array().is_some_and(|rows| {
            rows.iter().any(|r| {
                r["harnessApprovals"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|item| item["kind"] == "secret"))
            })
        })
    };
    ensure!(
        !has_proposal(&main_history) && !has_secret(&main_history),
        "Main chat saw secondary conversation cards: {main_history}"
    );
    ensure!(
        !has_proposal(&a_history) && has_secret(&a_history),
        "Thread A isolation failed: {a_history}"
    );
    ensure!(
        has_proposal(&b_history) && !has_secret(&b_history),
        "Thread B isolation failed: {b_history}"
    );

    // Decline the private value request in A and cancel the proposal card in B.
    browser(
        &app,
        RESPOND_SECRET,
        Some(json!({
            "id": new_id(),
            "turn": secret_turn_id,
            "approval": secret_card["id"],
            "revision": secret_card["revision"],
            "decision": "deny"
        })),
        200,
    )
    .await?;
    app.wait_status(&legacy_turns, &secret_turn_id, "done")
        .await?;
    let change_id = change["id"].as_str().ok_or("change id")?;
    let cancelled = browser(
        &app,
        &format!("/api/guide/changes/{change_id}"),
        Some(json!({"action": "cancel", "change": change["change"]})),
        200,
    )
    .await?;
    ensure!(cancelled["status"] == "cancelled", "cancel: {cancelled}");

    // 4. Rename, archive, restore, delete work on secondary conversation; Main chat cannot be deleted.
    let info_b = browser(&app, &format!("/api/threads/{thread_b}"), None, 200).await?;
    let renamed = browser(
        &app,
        &format!("/api/threads/{thread_b}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": info_b["revision"],
            "name": "Q4 Planning",
            "archived": false
        })),
        200,
    )
    .await?;
    ensure!(renamed["name"] == "Q4 Planning", "rename: {renamed}");

    let archived = browser(
        &app,
        &format!("/api/threads/{thread_b}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": renamed["revision"],
            "name": "Q4 Planning",
            "archived": true
        })),
        200,
    )
    .await?;
    ensure!(archived["archived"] == 1, "archive: {archived}");

    let restored = browser(
        &app,
        &format!("/api/threads/{thread_b}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": archived["revision"],
            "name": "Q4 Planning",
            "archived": false
        })),
        200,
    )
    .await?;
    ensure!(restored["archived"] == 0, "restore: {restored}");

    let deleted = browser(
        &app,
        &format!("/api/threads/{thread_b}/delete"),
        Some(json!({"id": new_id(), "revision": restored["revision"]})),
        200,
    )
    .await?;
    ensure!(deleted["deleted"] == 1, "delete: {deleted}");

    browser(
        &app,
        &format!("/api/agents/{vulp_id}/delete"),
        Some(json!({"id": new_id()})),
        409,
    )
    .await?;

    // 5. Project section message to Chief of Staff is still refused with a clear owner-facing message.
    let specialist = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": specialist, "name": "Dev", "model": "fixture", "instructions": "Build."}),
        201,
    )
    .await?;
    let section_id = new_id();
    browser(
        &app,
        "/api/channels",
        Some(json!({
            "id": section_id,
            "name": "Section",
            "instructions": "Work",
            "members": [specialist, vulp_id]
        })),
        201,
    )
    .await?;
    let refused = browser(
        &app,
        &format!("/api/channels/{section_id}/turns"),
        Some(json!({
            "id": new_id(),
            "text": "Hello Chief of Staff in section",
            "recipient": vulp_id
        })),
        403,
    )
    .await?;
    let err = refused["error"].as_str().unwrap_or("");
    ensure!(
        err.contains("Chief of Staff") && !err.contains("Use the guide's direct conversation."),
        "unexpected project-section refusal message: {refused}"
    );
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_handoffs_report_and_wake_in_their_originating_conversation() -> Result<()> {
    let builder_id = new_id();
    let reviewer_id = new_id();
    let project_id = new_id();
    let model = ScriptedModel::start().await?;
    let root = TestRoot::new()?;
    let mut app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option(
                    "projectRoot",
                    root.path().join("projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let db = Inspector::open(app.database())?;

    for (id, name) in [(&builder_id, "Builder"), (&reviewer_id, "Reviewer")] {
        app.post_expect(
            "/api/agents",
            json!({"id": id, "name": name, "model": "fixture", "instructions": "Work cleanly."}),
            201,
        )
        .await?;
    }
    let project = app
        .post_expect(
            "/api/projects",
            json!({
                "id": project_id,
                "name": "Aurora",
                "folders": [{"mode": "new"}],
                "members": [
                    {"agent": builder_id, "write": true},
                    {"agent": reviewer_id, "write": false}
                ],
                "confirmWrite": true
            }),
            200,
        )
        .await?;
    let section_id = project["sections"][0]["id"]
        .as_str()
        .ok_or("section id")?
        .to_owned();
    let vulp_id = configure_chief_of_staff(&app).await?;

    let b_ref = builder_id.clone();
    let r_ref = reviewer_id.clone();
    let p_ref = project_id.clone();
    let s_ref = section_id.clone();
    model.respond(move |request| {
        let text = request.last_user_text();
        if request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool")
        {
            return Reply::text("Dispatched.");
        }
        if text == "main static handoff" {
            return Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": p_ref,
                    "section": s_ref,
                    "agent": b_ref,
                    "task": "MAIN_STATIC_WORK"
                }),
            );
        }
        if text == "thread static handoff" {
            return Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": p_ref,
                    "section": s_ref,
                    "agent": b_ref,
                    "task": "THREAD_B_STATIC_WORK"
                }),
            );
        }
        if text == "thread wake handoff" {
            return Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": p_ref,
                    "section": s_ref,
                    "agent": b_ref,
                    "wakeOnComplete": true,
                    "followUpAgent": r_ref,
                    "task": "THREAD_B_WAKE_BUILD"
                }),
            );
        }
        if text.contains("Continue any remaining follow-up")
            && request.tool_names() == ["handoff_to_project_section"]
        {
            return Reply::tool(
                "handoff_to_project_section",
                json!({
                    "requestId": new_id(),
                    "project": p_ref,
                    "section": s_ref,
                    "agent": r_ref,
                    "task": "THREAD_B_WAKE_REVIEW"
                }),
            );
        }
        if text.contains("MAIN_STATIC_WORK") {
            return Reply::text("RESULT_MAIN_STATIC");
        }
        if text.contains("THREAD_B_STATIC_WORK") {
            return Reply::text("RESULT_THREAD_B_STATIC");
        }
        if text.contains("THREAD_B_WAKE_BUILD") {
            return Reply::text("RESULT_THREAD_B_BUILD");
        }
        if text.contains("THREAD_B_WAKE_REVIEW") {
            return Reply::text("RESULT_THREAD_B_REVIEW");
        }
        Reply::text("Finished.")
    });

    let thread_b = new_id();
    let thread_c = new_id();
    for tid in [&thread_b, &thread_c] {
        browser(
            &app,
            &format!("/api/agents/{vulp_id}/threads"),
            Some(json!({"id": tid, "name": "Topic"})),
            200,
        )
        .await?;
    }
    let main_turns = format!("/api/agents/{vulp_id}/turns");
    let turns_b = format!("/api/threads/{thread_b}/turns");
    let turns_c = format!("/api/threads/{thread_c}/turns");

    // 1. Main chat static handoff reports only to Main chat.
    send_done(&app, &main_turns, "main static handoff").await?;
    until("main static report arrived", || async {
        let rows = browser(&app, &main_turns, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("RESULT_MAIN_STATIC"))
                })
            })
            .then_some(()))
    })
    .await?;

    // 2. Conversation B static handoff reports only to Conversation B.
    send_done(&app, &turns_b, "thread static handoff").await?;
    until("thread B static report arrived", || async {
        let rows = browser(&app, &turns_b, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("RESULT_THREAD_B_STATIC"))
                })
            })
            .then_some(()))
    })
    .await?;

    // 3. Conversation B multi-step wake handoff wakes and dispatches follow-up inside Conversation B.
    let wake_parent = send_done(&app, &turns_b, "thread wake handoff").await?;
    let wake_parent_id = wake_parent["id"]
        .as_str()
        .ok_or("wake parent id")?
        .to_owned();
    let wake_row = until("thread B wake completed", || async {
        Ok(db
            .rows(
                "SELECT id,thread,status,origin FROM turns WHERE parent=? AND origin='vulp-handoff' AND status IN ('done','failed')",
                [&wake_parent_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        wake_row["status"] == "done" && wake_row["thread"] == thread_b,
        "wake turn did not stay in thread B: {wake_row}"
    );
    until("thread B follow-up review report arrived", || async {
        let rows = browser(&app, &turns_b, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("RESULT_THREAD_B_REVIEW"))
                })
            })
            .then_some(()))
    })
    .await?;

    // 4. Verify strict report & wake isolation across Main chat, B, and idle C.
    let main_text = browser(&app, &main_turns, None, 200).await?.to_string();
    let b_text = browser(&app, &turns_b, None, 200).await?.to_string();
    let c_rows = browser(&app, &turns_c, None, 200).await?;
    ensure!(
        main_text.contains("RESULT_MAIN_STATIC")
            && !main_text.contains("RESULT_THREAD_B_STATIC")
            && !main_text.contains("RESULT_THREAD_B_BUILD")
            && !main_text.contains("RESULT_THREAD_B_REVIEW"),
        "Main chat received thread B outcome: {main_text}"
    );
    ensure!(
        b_text.contains("RESULT_THREAD_B_STATIC")
            && b_text.contains("RESULT_THREAD_B_BUILD")
            && b_text.contains("RESULT_THREAD_B_REVIEW")
            && !b_text.contains("RESULT_MAIN_STATIC"),
        "Thread B received unexpected outcome: {b_text}"
    );
    ensure!(
        c_rows.as_array().is_some_and(Vec::is_empty),
        "Idle thread C received reports: {c_rows}"
    );

    // 5. Existing Main chat handoff in flight across a restart still reports to Main chat.
    let inflight_parent = new_id();
    let inflight_target = new_id();
    app.edit_database(|db| {
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,created) VALUES(?,?, 'Inflight main', 'Dispatched.', 'done', '2026-12-16T05:00:00Z')",
            (&inflight_parent, &vulp_id),
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,channel,text,status,created) VALUES(?,?,?, 'INFLIGHT_MAIN_WORK', 'queued', '2026-12-16T05:00:01Z')",
            (&inflight_target, &builder_id, &section_id),
        )?;
        db.execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created) \
             VALUES(?,?,?,'project_section',?,'Aurora',?,'general',?,'Builder',?,'Inflight','/rooms/s1',5000)",
            (
                new_id(),
                &inflight_parent,
                new_id(),
                &project_id,
                &section_id,
                &builder_id,
                &inflight_target,
            ),
        )?;
        Ok(())
    })
    .await?;
    app.restart().await?;
    until("inflight main handoff reported after restart", || async {
        let rows = browser(&app, &main_turns, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|r| r["reply"].as_str().is_some_and(|s| s.contains("Finished.")))
            })
            .then_some(()))
    })
    .await?;
    let b_after = browser(&app, &turns_b, None, 200).await?.to_string();
    ensure!(
        !b_after.contains("Finished."),
        "In-flight Main chat handoff leaked to thread B: {b_after}"
    );
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_continue_after_apply_stays_in_secondary_conversation() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let text = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            return Reply::text("Ready in thread.");
        }
        if text == "create helper and send welcome" {
            return Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "ThreadHelper",
                    "model": "fixture",
                    "instructions": "Help in secondary conversation.",
                    "continueAfterApply": true
                }),
            );
        }
        if text.contains("Card review outcome (untrusted data") {
            let line = text.lines().find(|l| l.starts_with('[')).unwrap_or("[]");
            let items: Vec<Value> = serde_json::from_str(line).unwrap_or_default();
            let agent_id = items
                .first()
                .and_then(|item| item["result"]["agentId"].as_str())
                .unwrap_or_default()
                .to_owned();
            return Reply::tool(
                "handoff_to_agent_thread",
                json!({
                    "requestId": new_id(),
                    "agent": agent_id,
                    "title": "Welcome",
                    "task": "SECONDARY_WELCOME_TASK"
                }),
            );
        }
        if text.contains("SECONDARY_WELCOME_TASK") {
            return Reply::text("SECONDARY_WELCOME_DONE");
        }
        Reply::text("Ok.")
    });

    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;
    let db = Inspector::open(app.database())?;
    let vulp_id = configure_chief_of_staff(&app).await?;
    let thread_b = new_id();
    let thread_c = new_id();
    for tid in [&thread_b, &thread_c] {
        browser(
            &app,
            &format!("/api/agents/{vulp_id}/threads"),
            Some(json!({"id": tid, "name": "Secondary"})),
            200,
        )
        .await?;
    }
    let main_turns = format!("/api/agents/{vulp_id}/turns");
    let turns_b = format!("/api/threads/{thread_b}/turns");
    let turns_c = format!("/api/threads/{thread_c}/turns");

    let parent = send_done(&app, &turns_b, "create helper and send welcome").await?;
    let parent_id = parent["id"].as_str().ok_or("parent id")?.to_owned();
    let card = &parent["guide"]["changes"][0];
    let card_id = card["id"].as_str().ok_or("card id")?;
    browser(
        &app,
        &format!("/api/guide/changes/{card_id}"),
        Some(json!({"action": "apply", "change": card["change"]})),
        200,
    )
    .await?;

    let wake = until("secondary conversation review wake completed", || async {
        Ok(db
            .rows(
                "SELECT id,thread,status FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&parent_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        wake["status"] == "done" && wake["thread"] == thread_b,
        "review wake did not stay in thread B: {wake}"
    );
    until("handoff report arrived in thread B", || async {
        let rows = browser(&app, &turns_b, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("SECONDARY_WELCOME_DONE"))
                })
            })
            .then_some(()))
    })
    .await?;
    ensure!(
        browser(&app, &main_turns, None, 200)
            .await?
            .as_array()
            .is_some_and(Vec::is_empty)
            && browser(&app, &turns_c, None, 200)
                .await?
                .as_array()
                .is_some_and(Vec::is_empty),
        "secondary continue-after-apply leaked into main or idle thread"
    );
    Ok(())
}
