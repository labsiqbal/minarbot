//! Chat smokes: sending a message and composer attachments.

use super::*;

#[tokio::test]
async fn chat_creates_an_agent_streams_a_reply_and_keeps_history() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::deltas(["Pong ", "from the ", "smoke model."]));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    browser::smoke("chat", async |page: &Browser| {
        page.goto(&app.url("/")).await?;
        page.find("heading", "Set up Minarbot").await?;
        continue_setup(page).await?;
        wait_models(page).await?;
        page.fill("textbox", "Name", "Smoke Agent").await?;
        page.click("button", "Create agent").await?;
        page.find("heading", "Set up a project").await?;
        page.gone("textbox", "Name").await?;
        page.click("button", "Skip").await?;
        until("agent page", || async {
            Ok(page.url().await?.contains("/agents/").then_some(()))
        })
        .await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Ping from the smoke").await?;
        page.key("Enter").await?;
        page.wait_text("Pong from the smoke model.").await?;
        let asked = model.requests();
        ensure!(
            asked.len() == 1 && asked[0].last_user_text().contains("Ping from the smoke"),
            "model requests: {:?}",
            asked
                .iter()
                .map(|request| request.last_user_text())
                .collect::<Vec<_>>()
        );
        page.reload().await?;
        page.wait_text("Ping from the smoke").await?;
        page.wait_text("Pong from the smoke model.").await?;
        // An agent without a picture shows its mascot, not its initial.
        let faces = page
            .evaluate("[...document.querySelectorAll('.bs-avatar')].filter(avatar => avatar.closest('.sidebar, .conversation-header, .chat-header, header')).map(avatar => [!!avatar.querySelector('svg path[fill]'), avatar.textContent.trim()])")
            .await?;
        ensure!(
            faces.as_array().is_some_and(|faces| !faces.is_empty()
                && faces.iter().all(|face| face == &json!([true, ""]))),
            "avatars: {faces}"
        );
        let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
            .map(std::path::PathBuf::from)
            .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
        capture_themes(page, &artifacts, "agent-mascots").await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn pasted_image_shows_a_thumbnail_in_the_composer_and_removes() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let bytes = minarbot_testkit::image::png(40, 30, [40, 120, 220, 255])?;
    let bytes = bytes
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    browser::smoke("composer-thumbnail", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.evaluate(&format!(
            "(() => {{ const data = new DataTransfer(); \
             data.items.add(new File([new Uint8Array([{bytes}])], 'pasted.png', {{ type: 'image/png' }})); \
             const box = document.getElementById('message'); box.focus(); \
             box.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: data, bubbles: true, cancelable: true }})); \
             return true; }})()"
        ))
        .await?;
        let group = page.find("group", "Composer attachments").await?;
        page.find_in("image", "pasted.png", Some(group)).await?;
        until("the thumbnail image to load", || async {
            let loaded = page
                .evaluate("document.querySelector('.composer-attachment__image')?.naturalWidth ?? 0")
                .await?;
            Ok((loaded.as_u64() == Some(40)).then_some(()))
        })
        .await?;
        page.click("button", "Remove pasted.png").await?;
        page.gone("image", "pasted.png").await?;
        Ok(())
    })
    .await
}
