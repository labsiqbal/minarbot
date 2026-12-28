//! Parallel chats in the app: an empty field creates an agent without a
//! limit, and a section held back by a limit the owner set says so.

use super::*;

#[tokio::test]
async fn parallel_chats_are_unlimited_when_empty_and_a_waiting_section_names_the_limit(
) -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::hold());
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let limited = minarbot_testkit::providers::AgentSpec::new("Limited Agent")
        .field("model", MODELS[0])
        .field("threadLimit", 1)
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = limited["id"].as_str().ok_or("agent id")?.to_owned();
    let mut project = app
        .post(
            "/api/projects",
            json!({"id": new_id(), "name": "Parallel Project",
                "members": [{"agent": agent, "write": false}]}),
        )
        .await?;
    let id = project["id"].as_str().ok_or("project")?.to_owned();
    project = app
        .post(
            &format!("/api/projects/{id}/sections"),
            json!({"id": new_id(), "revision": project["revision"], "name": "Build"}),
        )
        .await?;
    let mut rooms = Vec::new();
    for (index, status) in ["running", "queued"].into_iter().enumerate() {
        let room = project["sections"][index]["id"]
            .as_str()
            .ok_or("section")?
            .to_owned();
        let path = format!("/api/channels/{room}/turns");
        let turn = new_id();
        app.post_expect(&path, json!({"id": turn, "text": "Work here"}), 202)
            .await?;
        app.wait_status(&path, &turn, status).await?;
        rooms.push(room);
    }
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("parallel-chats", async |page: &Browser| {
        page.goto(&app.url(&format!("/rooms/{}", rooms[1]))).await?;
        page.wait_text("Parallel chats limit (1) reached").await?;
        capture_themes(page, &artifacts, "parallel-queued").await?;

        page.goto(&app.url(&format!("/projects/{id}"))).await?;
        page.click("tab","Memory").await?;
        page.fill("textbox","Memory contents","Build the web client before reviewing a change.").await?;
        page.click("checkbox","Pin to context").await?;
        page.click("button","Save note").await?;
        page.wait_text("Note saved.").await?;
        page.reload().await?;
        page.wait_text("Owner · Pinned").await?;
        page.find("button","Edit note").await?;
        capture_themes(page,&artifacts,"project-memory").await?;
        page.goto(&app.url("/agents")).await?;
        page.click("button", "New agent").await?;
        page.find("dialog", "New agent").await?;
        page.fill("textbox", "Name", "Free Agent").await?;
        page.select("Provider instance", "Smoke Codex").await?;
        until("recommended model", || async {
            let chosen = page
                .evaluate("Boolean(document.getElementById('model')?.value)")
                .await?;
            Ok((chosen == true).then_some(()))
        })
        .await?;
        let field = page.find("spinbutton", "Parallel chats").await?;
        let shown = page
            .on(
                field,
                "function() { this.scrollIntoView({block: 'center'}); return [this.value, this.placeholder]; }",
            )
            .await?;
        ensure!(shown == json!(["", "No limit"]), "field: {shown}");
        capture_themes(page, &artifacts, "parallel-field").await?;
        page.fill("spinbutton", "Parallel chats", "33").await?;
        page.click("button", "Create agent").await?;
        page.wait_text("Use 1–32 parallel chats, or leave it empty for no limit.")
            .await?;
        page.fill("spinbutton", "Parallel chats", "").await?;
        page.click("button", "Create agent").await?;
        page.gone("dialog", "New agent").await?;
        let agents = app.get("/api/agents").await?;
        let created = agents["agents"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == "Free Agent"))
            .ok_or("agent was not created")?;
        ensure!(created["thread_limit"] == 0, "limit: {created}");
        page.phone(390,844).await?;
        page.goto(&app.url(&format!("/projects/{id}?projectTab=memory"))).await?;
        page.wait_text("Owner · Pinned").await?;
        fits(page,"shared project notes on a phone").await?;
        capture_themes(page,&artifacts,"project-memory-phone").await?;
        Ok(())
    })
    .await
}
