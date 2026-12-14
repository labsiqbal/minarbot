//! The conversation keeps working with any text: emoji and curly quotes typed into the
//! composer, sent, kept as a draft across a reload and shown in the Swarm panel.

use super::*;
use minarbot_testkit::providers::AgentSpec;

/// Types `text` into the composer `label` one character at a time, as a keyboard would, so
/// each prefix of it reaches the composer as its own input.
async fn type_text(page: &Browser, label: &str, text: &str) -> Result<()> {
    let composer = page.find("textbox", label).await?;
    page.on(composer, "function() { this.focus(); }").await?;
    for character in text.chars() {
        page.call("Input.insertText", json!({"text": character.to_string()}))
            .await?;
    }
    Ok(())
}

/// The composer's current value.
async fn composer_value(page: &Browser, label: &str) -> Result<Value> {
    let composer = page.find("textbox", label).await?;
    page.on(composer, "function() { return this.value; }").await
}

/// Proves the client still reacts: a typed character enables Send, and clearing it disables
/// Send again.
async fn still_responds(page: &Browser, label: &str, step: &str) -> Result<()> {
    let composer = page.find("textbox", label).await?;
    page.fill_element(composer, "x").await?;
    let send = page.find("button", "Send message").await?;
    until(&format!("{step}: Send enabled"), || async {
        Ok((page
            .on(send, "function() { return this.disabled; }")
            .await?
            == false)
            .then_some(()))
    })
    .await?;
    page.fill_element(composer, "").await?;
    until(&format!("{step}: Send hidden"), || async {
        Ok((page.on(send, "function() { return this.hidden; }").await? == true).then_some(()))
    })
    .await
}

async fn echo_agent(root: &TestRoot) -> Result<(Server, ScriptedModel, String)> {
    let model = catalog_model().await?;
    model.respond(|request| Reply::text(format!("Echo: {}", request.last_user_text().trim())));
    let app = start(root).await?;
    seed_instance(&app, root, &model).await?;
    let agent = AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    Ok((app, model, agent))
}

#[tokio::test]
async fn composer_draft_and_swarm_panel_survive_emoji_and_curly_quotes() -> Result<()> {
    let root = TestRoot::new()?;
    let (app, _model, agent) = echo_agent(&root).await?;
    let label = "Message Smoke Agent";
    browser::smoke("any-text", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        // Each message has a multi-byte character across its sixth byte once typed.
        for message in ["👍👍 nice", "’Hi’ there", "ok 👍"] {
            type_text(page, label, message).await?;
            page.key("Enter").await?;
            page.wait_text(&format!("Echo: {message}")).await?;
        }
        still_responds(page, label, "after sending").await?;
        // A draft that starts with a curly quote comes back after a reload.
        let draft = "’é漢 draft";
        type_text(page, label, draft).await?;
        page.reload().await?;
        until("restored draft", || async {
            Ok((composer_value(page, label).await? == draft).then_some(()))
        })
        .await?;
        // A swarm goal in curly quotes and emoji opens the Swarm panel with that goal.
        let composer = page.find("textbox", label).await?;
        page.fill_element(composer, "").await?;
        type_text(page, label, "/swarm ’Plan’ 👍 the launch").await?;
        page.key("Enter").await?;
        page.wait_text("Echo: /swarm ’Plan’ 👍 the launch").await?;
        let panel = page.find("dialog", "Conversation panel").await?;
        until("swarm goal in the panel", || async {
            let text = page
                .on(panel, "function() { return this.innerText; }")
                .await?;
            Ok(text
                .as_str()
                .is_some_and(|text| text.contains("’Plan’ 👍 the launch"))
                .then_some(()))
        })
        .await?;
        still_responds(page, label, "with the Swarm panel open").await?;
        Ok(())
    })
    .await
}
