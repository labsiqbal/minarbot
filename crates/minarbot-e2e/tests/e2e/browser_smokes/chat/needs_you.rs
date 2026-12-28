//! A project in the sidebar shows how many of its conversations wait for the
//! owner, and the "Needs you" list opens each at its question. Both follow
//! the answer without a reload.

use super::*;

const LONG: &str = "Background for this section. ";

/// Asks when told to, then ends the turn with the answer.
fn asking_model(model: &ScriptedModel) {
    model.respond(|request| {
        if request.called("ask_user") {
            return Reply::text("Thanks, continuing.");
        }
        let text = request.last_user_text();
        if text.contains("Pick the") {
            let question = if text.contains("release") {
                "Which release day?"
            } else {
                "Which debounce?"
            };
            return Reply::tool_call(
                "question",
                "ask_user",
                json!({"question": question, "choices": ["First", "Second"]}),
            );
        }
        Reply::text(LONG.repeat(60))
    });
}

async fn asked(app: &Server, turns: &str, text: &str) -> Result<()> {
    let id = new_id();
    app.post_expect(turns, json!({"id": id, "text": text}), 202)
        .await?;
    app.wait_row(turns, &id, |row| {
        row["questions"].as_array().is_some_and(|q| !q.is_empty())
    })
    .await?;
    Ok(())
}

/// The question heading is on screen, so nobody has to look for it.
async fn on_screen(page: &Browser, question: &str) -> Result<()> {
    let heading = page.find("heading", question).await?;
    until(&format!("{question} on screen"), || async {
        let seen = page
            .on(
                heading,
                "function() { const box = this.getBoundingClientRect(); return box.top >= 0 && box.bottom <= innerHeight; }",
            )
            .await?;
        Ok((seen == json!(true)).then_some(()))
    })
    .await
}

async fn answer(page: &Browser) -> Result<()> {
    page.click("radio", "First").await?;
    page.click("button", "Answer").await
}

#[tokio::test]
async fn projects_count_waiting_conversations_and_open_them_at_the_question() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    asking_model(&model);
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Raka")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?;
    let project = |name: &str| json!({"id": new_id(), "name": name, "members": [{"agent": agent, "write": false}]});
    let orbit = app
        .post_expect("/api/projects", project("Orbit"), 200)
        .await?;
    app.post_expect("/api/projects", project("Quiet"), 200)
        .await?;
    let id = orbit["id"].as_str().ok_or("project id")?;
    let section = orbit["sections"][0]["id"].as_str().ok_or("section id")?;
    let with_thread = app
        .post_expect(
            &format!("/api/projects/{id}/thread"),
            json!({"id": new_id(), "revision": orbit["revision"], "name": "Release notes", "agent": agent, "folder": ""}),
            200,
        )
        .await?;
    let thread = with_thread["threads"][0]["id"]
        .as_str()
        .ok_or("thread id")?;
    let room = format!("/api/channels/{section}/turns");
    let thread = format!("/api/threads/{thread}/turns");
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("needs-you", async |page: &Browser| {
        page.goto(&app.url(&format!("/projects/{id}"))).await?;
        page.find("heading", "Orbit").await?;
        page.find("button", "Orbit").await?;
        page.gone("navigation", "Needs you").await?;
        mark_document(page).await?;

        // Requests arrive while the page is open.
        asked(&app, &room, "@Raka Pick the debounce").await?;
        page.find("button", "Orbit, 1 needs you").await?;
        asked(&app, &thread, "Pick the release day").await?;
        page.find("button", "Orbit, 2 need you").await?;
        page.find("button", "Quiet").await?;
        page.find("link", "# general in Orbit - Needs you - Unread")
            .await?;
        page.find("link", "Release notes in Orbit - Needs you")
            .await?;
        let list = page.find("navigation", "Needs you").await?;
        page.find_in("link", "general, Question, Orbit, Raka", Some(list))
            .await?;
        page.find_in("link", "Release notes, Question, Orbit, Raka", Some(list))
            .await?;
        capture_themes(page, &artifacts, "needs-you-desktop").await?;

        // Opening, then opening again from elsewhere in the conversation.
        page.click("link", "general, Question, Orbit, Raka").await?;
        on_screen(page, "Which debounce?").await?;
        page.evaluate("document.querySelector('.transcript').scrollTop = 0")
            .await?;
        page.click("link", "general, Question, Orbit, Raka").await?;
        on_screen(page, "Which debounce?").await?;
        answer(page).await?;
        page.find("button", "Orbit, 1 needs you").await?;
        page.gone("link", "general, Question, Orbit, Raka").await?;

        // The phone opens on the same list.
        page.phone(390, 844).await?;
        page.goto(&app.url("/")).await?;
        page.find("button", "Orbit, 1 needs you").await?;
        fits(page, "projects list with a request").await?;
        capture_themes(page, &artifacts, "needs-you-phone").await?;
        page.click("link", "Release notes, Question, Orbit, Raka")
            .await?;
        on_screen(page, "Which release day?").await?;
        answer(page).await?;
        page.wait_text("Thanks, continuing.").await?;
        page.click("button", "Back").await?;
        page.click("link", "Projects").await?;
        page.find("button", "Orbit").await?;
        page.gone("navigation", "Needs you").await?;
        page.expect_clean("needs you")?;
        Ok(())
    })
    .await
}
