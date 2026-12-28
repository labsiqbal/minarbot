//! The Chief of Staff's Tasks tab: work handed off from the chat is followed,
//! answered and read there without leaving it, and nowhere else.

use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const REPORT: &str = "## Findings\n\nThe **build** passes.\n\nFull report line at the end.";

fn handoff(tool: &str, mut arguments: Value) -> Reply {
    arguments["requestId"] = json!(new_id());
    Reply::tool(tool, arguments)
}

async fn say(page: &Browser, name: &str, text: &str, reply: &str) -> Result<()> {
    let composer = page.find("textbox", &format!("Message {name}")).await?;
    page.fill_element(composer, text).await?;
    page.key("Enter").await?;
    page.wait_text(reply).await
}

/// Each listed group as `[group, [[title, badges]...]]`.
async fn groups(page: &Browser, step: &str, expected: Value) -> Result<()> {
    until_value(
        step,
        || async {
            page.evaluate(
                "[...document.querySelectorAll('.vulp-tasks__group')].map(group => [
                    group.querySelector('h3').firstChild.textContent.trim(),
                    [...group.querySelectorAll('.vulp-task')].map(card => [
                        card.querySelector('.vulp-task__title').textContent.trim(),
                        [...card.querySelectorAll('.vulp-task__badges .k-badge')].map(b => b.textContent.trim()).join(' ')])])",
            )
            .await
        },
        |value| *value == expected,
    )
    .await?;
    Ok(())
}

async fn focused(page: &Browser, text: &str) -> Result<()> {
    until(&format!("focus on {text}"), || async {
        let held = page
            .evaluate("document.activeElement?.textContent?.trim() ?? ''")
            .await?;
        Ok((held == json!(text)).then_some(()))
    })
    .await
}

#[tokio::test]
async fn handed_off_work_is_followed_answered_and_read_beside_the_chat() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let mut agents = Vec::new();
    for name in ["Raka", "Tara"] {
        let agent = minarbot_testkit::providers::AgentSpec::new(name)
            .field("model", MODELS[0])
            .instance("smoke-codex")
            .create(&app)
            .await?;
        agents.push(agent["id"].as_str().ok_or("agent id")?.to_owned());
    }
    let (raka, tara) = (agents[0].clone(), agents[1].clone());
    let project = app
        .post_expect(
            "/api/projects",
            json!({"id": new_id(), "name": "Orbit", "members": [{"agent": raka, "write": false}, {"agent": tara, "write": false}]}),
            200,
        )
        .await?;
    let project_id = project["id"].as_str().ok_or("project id")?.to_owned();
    let section = project["sections"][0]["id"]
        .as_str()
        .ok_or("section id")?
        .to_owned();
    let guide = app.get("/api/agents").await?["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    let guide_name = guide["name"].as_str().ok_or("guide name")?.to_owned();
    app.post_expect(
        &format!("/api/agents/{guide_id}/edit"),
        json!({"id": new_id(), "revision": guide["revision"], "model": MODELS[0], "providerInstance": "smoke-codex"}),
        200,
    )
    .await?;

    let builder_id = raka.clone();
    let built = Arc::new(AtomicBool::new(false));
    let gate = built.clone();
    let (builder, room) = (raka.clone(), section.clone());
    model.respond(move |request| {
        let text = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        let to_section = |agent: &str, task: &str| {
            handoff(
                "handoff_to_project_section",
                json!({"project": project_id, "section": room, "agent": agent, "task": task}),
            )
        };
        let to_thread = |title: &str, task: &str| {
            handoff(
                "handoff_to_agent_thread",
                json!({"agent": builder, "title": title, "task": task}),
            )
        };
        if text.contains("BUILD_TASK") {
            return Reply::text("Built it.").until(gate.clone());
        }
        if text.contains("REVIEW_TASK") {
            return Reply::text(REPORT);
        }
        if text.contains("FAIL_TASK") {
            return Reply::status(500, json!({"error": {"message": "writer boom"}}));
        }
        if text.contains("DAY_TASK") {
            return if request.called("ask_user") {
                Reply::text("Release is set.")
            } else {
                Reply::tool_call(
                    "question",
                    "ask_user",
                    json!({"question": "Which release day?", "choices": ["Monday", "Friday"]}),
                )
            };
        }
        match (text.as_str(), after_tool) {
            ("Build it", false) => to_section(&raka, "BUILD_TASK"),
            ("Review it", false) => to_section(&tara, "REVIEW_TASK"),
            ("Plan the release", false) => to_thread("Release day", "DAY_TASK"),
            ("Try the import", false) => to_thread("Import", "FAIL_TASK"),
            (asked, _) => Reply::text(format!("Sent: {asked}")),
        }
    });

    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("vulp-tasks", async |page: &Browser| {
        let show_details = async || -> Result<()> {
            if !page
                .query("button", Some("Show details"), None)
                .await?
                .is_empty()
            {
                page.click("button", "Show details").await?;
            }
            Ok(())
        };
        page.goto(&app.url(&format!("/agents/{guide_id}"))).await?;
        page.find("textbox", &format!("Message {guide_name}"))
            .await?;
        show_details().await?;
        page.click("tab", "Tasks").await?;
        page.find("tab", "Monitor").await?;
        page.wait_text("No tasks handed off yet").await?;
        mark_document(page).await?;

        // Work arrives, asks and fails while the tab is open.
        say(page, &guide_name, "Build it", "Sent: Build it").await?;
        groups(
            page,
            "build at work",
            json!([["Working", [["general", "Working"]]]]),
        )
        .await?;
        say(
            page,
            &guide_name,
            "Plan the release",
            "Sent: Plan the release",
        )
        .await?;
        say(page, &guide_name, "Try the import", "Sent: Try the import").await?;
        groups(
            page,
            "request first, failure apart",
            json!([
                ["Needs you", [["Release day", "Needs you"]]],
                ["Working", [["general", "Working"]]],
                ["Failed or cancelled", [["Import", "New Failed"]]],
            ]),
        )
        .await?;
        page.find("tab", "Tasks 1 task needs you").await?;
        page.find("heading", "Which release day?").await?;
        capture_themes(page, &artifacts, "vulp-tasks-desktop").await?;

        // The answer goes to the thread that asked, and the focus stays.
        page.click("radio", "Friday").await?;
        page.click("button", "Answer").await?;
        groups(
            page,
            "answered",
            json!([
                ["Working", [["general", "Working"]]],
                ["Failed or cancelled", [["Import", "New Failed"]]],
                ["Done", [["Release day", "New Done"]]],
            ]),
        )
        .await?;
        focused(page, "Release day").await?;
        page.find("tab", "Tasks").await?;

        // The review joins the card of the work it follows.
        built.store(true, Ordering::Release);
        say(page, &guide_name, "Review it", "Sent: Review it").await?;
        groups(
            page,
            "one card for both steps",
            json!([
                ["Failed or cancelled", [["Import", "New Failed"]]],
                [
                    "Done",
                    [["general", "New Done"], ["Release day", "New Done"]]
                ],
            ]),
        )
        .await?;
        page.wait_text("2 steps").await?;

        // If saving a read receipt fails, the report is still new. Opening
        // it again retries the receipt, even without reloading the page.
        page.evaluate(
            r#"(() => {
                const original = window.fetch;
                window.fetch = async (input, init) => {
                    if (String(input.url ?? input).includes('/api/vulp/tasks/seen')) {
                        window.fetch = original;
                        window.receiptFailed = true;
                        return new Response('{}', {status: 503});
                    }
                    return original.call(window, input, init);
                };
                return true;
            })()"#,
        ).await?;
        page.click("button", "general").await?;
        page.find("heading", "Findings").await?;
        page.key("Escape").await?;
        focused(page, "general").await?;
        ensure!(
            page.evaluate("window.receiptFailed === true && [...document.querySelectorAll('.vulp-task')].some(card => card.querySelector('.vulp-task__title')?.textContent.trim() === 'general' && [...card.querySelectorAll('.k-badge')].some(b => b.textContent.trim() === 'New'))").await? == json!(true),
            "a rejected receipt must leave the card new"
        );

        // The whole report opens in the panel, beside the chat.
        page.click("button", "general").await?;
        page.find("heading", "Findings").await?;
        focused(page, "general").await?;
        page.find("textbox", &format!("Message {guide_name}"))
            .await?;
        capture_themes(page, &artifacts, "vulp-tasks-report").await?;
        page.key("Escape").await?;
        focused(page, "general").await?;
        same_document(page, "following tasks").await?;
        let opened = json!([
            ["Failed or cancelled", [["Import", "New Failed"]]],
            ["Done", [["general", "Done"], ["Release day", "New Done"]]],
        ]);
        groups(page, "opened result is not new", opened.clone()).await?;
        page.reload().await?;
        groups(page, "still not new after a reload", opened).await?;

        // On a phone the panel is one full screen.
        page.phone(390, 844).await?;
        page.reload().await?;
        page.find("textbox", &format!("Message {guide_name}"))
            .await?;
        show_details().await?;
        let sheet = page.find("dialog", "Conversation panel").await?;
        full_screen(page, sheet, "tasks on a phone").await?;
        page.find("button", "Import").await?;
        fits(page, "tasks on a phone").await?;
        capture_themes(page, &artifacts, "vulp-tasks-phone").await?;
        page.click("button", "general").await?;
        page.find("heading", "Findings").await?;
        capture_themes(page, &artifacts, "vulp-tasks-phone-report").await?;

        // Neither another agent's chat nor a room has the tab.
        for path in [format!("/agents/{builder_id}"), format!("/rooms/{section}")] {
            page.goto(&app.url(&path)).await?;
            until("the conversation", || async {
                let shown = page
                    .evaluate("Boolean(document.querySelector('.composer__input'))")
                    .await?;
                Ok((shown == true).then_some(()))
            })
            .await?;
            show_details().await?;
            page.find("tab", "Files").await?;
            page.gone("tab", "Tasks").await?;
        }
        page.expect_clean("vulp tasks")?;
        Ok(())
    })
    .await
}
