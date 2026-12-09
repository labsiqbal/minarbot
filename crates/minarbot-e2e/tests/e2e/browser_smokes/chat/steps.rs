//! A Codex reply lists its steps by what they do, not by protocol names.

use super::*;
use minarbot_testkit::fakes::{self, Fake};

#[tokio::test]
async fn a_codex_reply_lists_its_steps_by_action() -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?;
    let codex = fakes::install(Fake::Codex, &root.dir("bin")?, "fake-codex")?;
    let agent = new_id();
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .workspace(&agent, &workspace, false)
                .executable("codex", &codex),
        )
        .await?;
    let profile = json!({"name": "Coder", "model": "saved-api-model", "instructions": "Help."});
    let mut body = json!({"id": agent, "runtime": "api"});
    body.as_object_mut()
        .ok_or("body")?
        .extend(profile.as_object().cloned().ok_or("profile")?);
    app.post("/api/agents", body).await?;
    let mut edit =
        json!({"id": new_id(), "revision": 1, "runtime": "codex", "confirmRuntime": true});
    edit.as_object_mut()
        .ok_or("edit")?
        .extend(profile.as_object().cloned().ok_or("profile")?);
    app.post(&format!("/api/agents/{agent}/edit"), edit).await?;
    browser::smoke("codex-steps", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        // The fake Codex runs a shell command and waits for its approval.
        let composer = page.find("textbox", "Message Coder").await?;
        page.fill_element(composer, "APPROVE").await?;
        page.key("Enter").await?;
        page.wait_text("Run command outside sandbox?").await?;
        // The summary is named by its elapsed time, so it opens in place.
        page.evaluate("document.querySelector('.turn-activity__details summary').click()")
            .await?;
        page.find("list", "Turn activity").await?;
        until("the shell step", || async {
            let names = page
                .evaluate("[...document.querySelectorAll('.activity-list li')].map(item => item.textContent.trim())")
                .await?;
            let names: Vec<String> = serde_json::from_value(names)?;
            ensure!(
                !names.iter().any(|name| name.contains("commandExecution")),
                "protocol name shown: {names:?}"
            );
            Ok(names
                .iter()
                .any(|name| name == "Run shell" || name.starts_with("Run shell"))
                .then_some(()))
        })
        .await
    })
    .await
}
