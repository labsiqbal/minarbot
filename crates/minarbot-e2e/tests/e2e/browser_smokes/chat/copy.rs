//! Copy buttons put a message's text on the system clipboard, through the
//! Clipboard API or, when the browser denies it, native copy.

use super::*;

/// Wait until the system clipboard, read as the page, holds `text`.
async fn copied(page: &Browser, text: &str) -> Result<()> {
    until_value(
        format!("the clipboard to hold {text:?}"),
        || page.evaluate("navigator.clipboard.readText()"),
        |held| held == text,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn copy_buttons_copy_the_reply_and_the_message() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Copy this reply."));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("copy-buttons", async |page: &Browser| {
        // The Clipboard API needs permission and a focused page.
        page.call(
            "Browser.grantPermissions",
            json!({"origin": app.origin(),
                "permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"]}),
        )
        .await?;
        page.call("Emulation.setFocusEmulationEnabled", json!({"enabled": true}))
            .await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Copy this message").await?;
        page.key("Enter").await?;
        page.wait_text("Copy this reply.").await?;
        // Chat routes do not load the Computer screen's noVNC.
        let novnc = page
            .evaluate("performance.getEntriesByType('resource').some(entry => entry.name.includes('/novnc-'))")
            .await?;
        ensure!(novnc == false, "noVNC loaded without a screen");

        page.click("button", "Copy reply").await?;
        copied(page, "Copy this reply.").await?;

        // A denied Clipboard API falls back to native copy, which gives
        // focus back to the button.
        page.evaluate(
            "Object.defineProperty(navigator.clipboard, 'writeText', \
             { value: () => Promise.reject(new DOMException('Denied', 'NotAllowedError')) }) && true",
        )
        .await?;
        page.click("button", "Copy message").await?;
        copied(page, "Copy this message").await?;
        let focused = page
            .evaluate("document.activeElement?.getAttribute('aria-label')")
            .await?;
        ensure!(focused == "Copy message", "focus after copy: {focused}");
        Ok(())
    })
    .await
}
