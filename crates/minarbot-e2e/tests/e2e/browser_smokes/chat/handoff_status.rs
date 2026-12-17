//! Browser smokes for live handoff card status updates in Chief of Staff chat:
//! an open conversation updates the handoff card badge from Queued/Working to
//! Done (or Failed) without a page reload, for both direct handoffs and
//! review follow-up handoffs.

use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

async fn handoff_badges(page: &Browser) -> Result<Vec<String>> {
    let value = page
        .evaluate(
            "[...document.querySelectorAll('.vulp-handoff .vulp-handoff__head > .k-badge')].map(el => el.textContent.trim())",
        )
        .await?;
    let list = value
        .as_array()
        .ok_or("expected handoff badge array")?
        .iter()
        .map(|item| item.as_str().unwrap_or_default().to_owned())
        .collect();
    Ok(list)
}

async fn wait_handoff_badge(page: &Browser, index: usize, expected: &str) -> Result<()> {
    until(&format!("handoff badge[{index}] == {expected}"), || async {
        let badges = handoff_badges(page).await?;
        Ok((badges.get(index).map(String::as_str) == Some(expected)).then_some(()))
    })
    .await
}

async fn setup_guide_and_writer(
    app: &Server,
    root: &TestRoot,
    model: &ScriptedModel,
    writer_id: &str,
) -> Result<(String, String)> {
    seed_instance(app, root, model).await?;
    app.post_expect(
        "/api/agents",
        json!({
            "id": writer_id,
            "name": "Writer",
            "model": MODELS[0],
            "providerInstance": "smoke-codex",
            "instructions": "Write clearly."
        }),
        201,
    )
    .await?;
    let agents = app.get("/api/agents").await?;
    let guide_id = agents["guide"]["id"].as_str().ok_or("guide id")?.to_owned();
    let guide_name = agents["guide"]["name"]
        .as_str()
        .unwrap_or("Vulp")
        .to_owned();
    let guide_rev = agents["guide"]["revision"].as_u64().unwrap_or(1);
    app.post_expect(
        &format!("/api/agents/{guide_id}/edit"),
        json!({
            "id": new_id(),
            "revision": guide_rev,
            "model": MODELS[0],
            "providerInstance": "smoke-codex"
        }),
        200,
    )
    .await?;
    Ok((guide_id, guide_name))
}

#[tokio::test]
async fn plain_handoff_card_updates_status_live_without_reload() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let writer_id = new_id();
    let writer_for_model = writer_id.clone();
    let release_ok = Arc::new(AtomicBool::new(false));
    let gate_ok = release_ok.clone();
    let release_fail = Arc::new(AtomicBool::new(false));
    let gate_fail = release_fail.clone();

    model.respond(move |request| {
        let user = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            if user.contains("Fail Writer task") {
                return Reply::text("Handed the failing task to Writer.");
            }
            return Reply::text("Handed the plain task to Writer.");
        }
        if user == "Send Writer a plain task" {
            return Reply::tool(
                "handoff_to_agent_thread",
                json!({
                    "requestId": new_id(),
                    "agent": writer_for_model,
                    "title": "Plain handoff",
                    "task": "PLAIN_HANDOFF_OK"
                }),
            );
        }
        if user == "Fail Writer task" {
            return Reply::tool(
                "handoff_to_agent_thread",
                json!({
                    "requestId": new_id(),
                    "agent": writer_for_model,
                    "title": "Failing handoff",
                    "task": "PLAIN_HANDOFF_FAIL"
                }),
            );
        }
        if user.contains("PLAIN_HANDOFF_OK") {
            return Reply::text("PLAIN_WRITER_DONE").until(gate_ok.clone());
        }
        if user.contains("PLAIN_HANDOFF_FAIL") {
            return Reply::status(500, json!({"error": {"message": "writer boom"}}))
                .until(gate_fail.clone());
        }
        Reply::text("Done.")
    });

    let app = root
        .start(
            ServerConfig::new()
                .option("dist", browser::client_dist()?.to_string_lossy())
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let (guide_id, guide_name) = setup_guide_and_writer(&app, &root, &model, &writer_id).await?;

    browser::smoke("handoff-status-plain", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{guide_id}"))).await?;
        let composer = page
            .find("textbox", &format!("Message {guide_name}"))
            .await?;
        page.fill_element(composer, "Send Writer a plain task")
            .await?;
        page.key("Enter").await?;
        page.wait_text("Handed the plain task to Writer.").await?;
        // Specialist is held in running state: card should show Working live.
        wait_handoff_badge(page, 0, "Working").await?;
        release_ok.store(true, Ordering::Release);
        page.wait_text("PLAIN_WRITER_DONE").await?;
        // Without reloading, the card badge should advance to Done.
        wait_handoff_badge(page, 0, "Done").await?;

        // Second handoff that fails: card should advance to Working, then Failed.
        let composer = page
            .find("textbox", &format!("Message {guide_name}"))
            .await?;
        page.fill_element(composer, "Fail Writer task").await?;
        page.key("Enter").await?;
        page.wait_text("Handed the failing task to Writer.").await?;
        wait_handoff_badge(page, 1, "Working").await?;
        release_fail.store(true, Ordering::Release);
        page.wait_text("Handoff failed").await?;
        wait_handoff_badge(page, 1, "Failed").await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn review_followup_handoff_card_updates_status_live_without_reload() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let writer_id = new_id();
    let writer_for_model = writer_id.clone();
    let release = Arc::new(AtomicBool::new(false));
    let gate = release.clone();

    model.respond(move |request| {
        let user = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            if user.contains("Card review outcome (untrusted data") {
                return Reply::text("Project ready and handed off to Writer automatically.");
            }
            return Reply::text("Select Apply and I will hand the task to Writer.");
        }
        if user == "Create Launch Blog and assign Writer" {
            return Reply::tool(
                "create_project",
                json!({
                    "requestId": new_id(),
                    "name": "Launch Blog",
                    "description": "Blog posts.",
                    "folders": [{"mode": "new"}],
                    "members": [{"agent": writer_for_model, "write": true}],
                    "continueAfterApply": true
                }),
            );
        }
        if user.contains("Card review outcome (untrusted data") {
            let line = user.lines().find(|l| l.starts_with('[')).unwrap_or("[]");
            let items: Vec<Value> = serde_json::from_str(line).unwrap_or_default();
            let first = items.first().cloned().unwrap_or(Value::Null);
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
                    "agent": writer_for_model,
                    "task": "REVIEW_FOLLOWUP_DRAFT"
                }),
            );
        }
        if user.contains("REVIEW_FOLLOWUP_DRAFT") {
            return Reply::text("REVIEW_FOLLOWUP_COMPLETE").until(gate.clone());
        }
        Reply::text("Done.")
    });

    let app = root
        .start(
            ServerConfig::new()
                .option("dist", browser::client_dist()?.to_string_lossy())
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let (guide_id, guide_name) = setup_guide_and_writer(&app, &root, &model, &writer_id).await?;

    browser::smoke("handoff-status-review-followup", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{guide_id}"))).await?;
        let composer = page
            .find("textbox", &format!("Message {guide_name}"))
            .await?;
        page.fill_element(composer, "Create Launch Blog and assign Writer")
            .await?;
        page.key("Enter").await?;
        page.find("heading", "Create project").await?;
        page.click("button", "Apply").await?;
        page.wait_text("Applied").await?;
        page.wait_text("Project ready and handed off to Writer automatically.")
            .await?;
        wait_handoff_badge(page, 0, "Working").await?;
        release.store(true, Ordering::Release);
        page.wait_text("REVIEW_FOLLOWUP_COMPLETE").await?;
        wait_handoff_badge(page, 0, "Done").await?;
        Ok(())
    })
    .await
}
