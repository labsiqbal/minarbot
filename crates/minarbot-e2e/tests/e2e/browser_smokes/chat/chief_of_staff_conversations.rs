//! Browser smoke for Chief of Staff multiple conversations (#274):
//! open Chief of Staff, switch to Chats, press "+", send a message,
//! get a reply, with no composer error.

use super::*;

#[tokio::test]
async fn chief_of_staff_new_conversation_sends_and_replies_without_error() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        Reply::text(format!(
            "Chief of Staff replied: {}",
            request.last_user_text()
        ))
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;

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

    browser::smoke("chief-of-staff-conversations", async |page: &Browser| {
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": 1440,
                "height": 900,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await?;
        page.goto(&app.url(&format!("/agents/{guide_id}"))).await?;
        page.find("textbox", &format!("Message {guide_name}"))
            .await?;

        if !page
            .query("button", Some("Show details"), None)
            .await?
            .is_empty()
        {
            page.click("button", "Show details").await?;
        }
        page.click("tab", "Chats").await?;
        page.click("button", "New conversation").await?;

        until("navigated to new Chief of Staff conversation", || async {
            let url = page.url().await?;
            Ok(url.contains("/conversations/").then_some(()))
        })
        .await?;

        let composer = page
            .find("textbox", &format!("Message {guide_name}"))
            .await?;
        page.fill_element(composer, "Plan our Q4 release").await?;
        page.key("Enter").await?;
        page.wait_text("Chief of Staff replied: Plan our Q4 release")
            .await?;

        let error_text = page
            .evaluate("document.querySelector('.composer__error-text')?.textContent?.trim() ?? ''")
            .await?;
        ensure!(
            error_text == "",
            "unexpected composer error in new Chief of Staff conversation: {error_text}"
        );
        Ok(())
    })
    .await
}
