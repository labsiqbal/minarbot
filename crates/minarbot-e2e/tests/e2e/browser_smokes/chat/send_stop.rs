//! Stop takes Send's place in the composer once a turn starts. A second click on that spot
//! right after Send leaves the new turn running; Stop works once it has settled.

use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[tokio::test]
async fn a_second_click_after_send_does_not_stop_the_new_turn() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let finish = Arc::new(AtomicBool::new(false));
    let gate = finish.clone();
    model.respond(move |request| {
        if request.last_user_text() == "Keep going" {
            Reply::text("Kept going.").until(gate.clone())
        } else {
            Reply::hold()
        }
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("send-stop", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Keep going").await?;
        page.click("button", "Send message").await?;
        // The second click of a double click lands on Stop as soon as it appears.
        let stop = page.find("button", "Stop").await?;
        page.click_element(stop).await?;
        finish.store(true, Ordering::SeqCst);
        page.wait_text("Kept going.").await?;

        // A Stop that has settled stops the turn.
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Wait for me").await?;
        page.click("button", "Send message").await?;
        let stop = page.find("button", "Stop").await?;
        until("Stop ready", || async {
            let held = page
                .on(
                    stop,
                    "function() { return this.getAttribute('aria-disabled'); }",
                )
                .await?;
            Ok(held.is_null().then_some(()))
        })
        .await?;
        page.click_element(stop).await?;
        page.gone("button", "Stop").await?;
        page.expect_clean("send and stop")?;
        Ok(())
    })
    .await
}
