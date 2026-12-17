//! Browser smoke for Chief of Staff continue-after-apply (#278):
//! clicking Apply on a multi-step card continues automatically in the same
//! conversation without any synthetic human message bubble.

use super::*;

#[tokio::test]
async fn chief_of_staff_continues_after_apply_in_chat_without_synthetic_user_bubble() -> Result<()>
{
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let writer_id = new_id();
    let writer_for_model = writer_id.clone();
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
                    "task": "SMOKE_WRITER_DRAFT"
                }),
            );
        }
        if user.contains("SMOKE_WRITER_DRAFT") {
            return Reply::text("SMOKE_DRAFT_COMPLETE");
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
    seed_instance(&app, &root, &model).await?;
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

    browser::smoke("continue-after-apply", async |page: &Browser| {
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
        page.wait_text("SMOKE_DRAFT_COMPLETE").await?;
        let visible_user_bubbles = page
            .evaluate(
                "[...document.querySelectorAll('.human-message')].filter(el => !el.hidden).map(el => el.textContent.trim())",
            )
            .await?;
        let bubbles = visible_user_bubbles
            .as_array()
            .ok_or("expected human bubbles array")?;
        ensure!(
            bubbles.len() == 1
                && bubbles[0]
                    .as_str()
                    .is_some_and(|s| s.contains("Create Launch Blog and assign Writer")),
            "unexpected synthetic user bubble in transcript: {visible_user_bubbles}"
        );
        Ok(())
    })
    .await
}
