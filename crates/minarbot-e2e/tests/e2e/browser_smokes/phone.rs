//! The phone layout: pages, sheets, the bottom tabs and the phone app's Back.

use super::*;

/// The phone layout at 390 x 844: the agent list with bottom tabs, a chat
/// as its own page, the details sheet, the agent menu as a bottom sheet,
/// Automations and a Settings section, all in one document and none wider
/// than the screen. `minarbot:back` is the phone app's Back button and
/// `minarbot:open` its notification tap.
#[tokio::test]
async fn phone_layout_pages_sheets_and_back() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    browser::smoke("phone", async |page: &Browser| {
        page.phone(390, 844).await?;
        page.goto(&app.url("/")).await?;
        mark_document(page).await?;
        page.find("navigation", "Projects").await?;
        let tabs = page.find("navigation", "Main").await?;
        fits(page, "projects list").await?;
        page.click_element(page.find_in("link", "Agents", Some(tabs)).await?).await?;
        let agents = page.find("navigation", "Choose agent").await?;
        fits(page, "agent list").await?;
        let rows = page.query("link", None, Some(agents)).await?;
        let (row, _) = rows.iter().find(|(_, name)| name.contains("Smoke Agent")).ok_or_else(|| format!("agent rows: {rows:?}"))?;
        page.click_element(*row).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.gone("navigation", "Main").await?;
        page.find("button", "Back").await?;
        fits(page, "chat").await?;
        page.click("button", "Show details").await?;
        let panel = page.find("dialog", "Conversation panel").await?;
        full_screen(page, panel, "details sheet").await?;
        page.click("button", "Close details").await?;
        page.gone("dialog", "Conversation panel").await?;
        page.evaluate("document.querySelector('.chat__pill').click()").await?;
        let menu = page.find("navigation", "Menu Smoke Agent").await?;
        until_value("agent menu as a bottom sheet", || async {
            page.on(menu, "function() { const box = this.getBoundingClientRect(); return [box.left, Math.round(box.right), Math.round(box.bottom)]; }").await
        }, |sheet| sheet == &json!([0, 390, 844])).await?;
        ensure!(phone_back(page).await?, "Back did not close the agent menu");
        page.gone("navigation", "Menu Smoke Agent").await?;
        fits(page, "chat after the menu").await?;
        page.click("button", "Back").await?;
        page.find("navigation", "Choose agent").await?;
        page.find("navigation", "Main").await?;

        // Settings over the agent list, then Automations from its tabs.
        page.click("link", "Settings").await?;
        let list = page.find("navigation", "Settings").await?;
        page.find_in("button", "General", Some(list)).await?;
        fits(page, "Settings over the agent list").await?;
        page.click("link", "Automations").await?;
        page.find("heading", "Routines").await?;
        page.find("navigation", "Automations").await?;
        fits(page, "Routines").await?;
        page.click("link", "Workflows").await?;
        page.find("heading", "Workflows").await?;
        fits(page, "Workflows").await?;

        page.click("link", "Settings").await?;
        let list = page.find("navigation", "Settings").await?;
        fits(page, "Settings list").await?;
        // The keyboard covers the tabs while a field has focus.
        let search = page.find("searchbox", "Search settings").await?;
        page.on(search, "function() { this.focus(); }").await?;
        page.gone("navigation", "Main").await?;
        page.on(search, "function() { this.blur(); }").await?;
        page.find("navigation", "Main").await?;
        page.click_element(page.find_in("button", "General", Some(list)).await?)
            .await?;
        page.find("heading", "General").await?;
        page.gone("navigation", "Settings").await?;
        fits(page, "General").await?;
        page.click("button", "Settings").await?;
        page.find("navigation", "Settings").await?;

        // Back steps through the app's own history: the list came from Workflows.
        ensure!(phone_back(page).await?, "Back was not handled");
        page.gone("navigation", "Settings").await?;
        page.find("heading", "Workflows").await?;

        // A tapped notification opens its route in the app.
        let opened = page
            .evaluate(
                "!window.dispatchEvent(new CustomEvent('minarbot:open', { detail: '/routines', cancelable: true }))",
            )
            .await?;
        ensure!(opened == json!(true), "minarbot:open was not handled");
        page.find("heading", "Routines").await?;
        same_document(page, "phone journey").await?;
        page.expect_clean("phone journey")?;
        Ok(())
    })
    .await
}

/// The phone app's Back button: true when the web client handled it.
pub(super) async fn phone_back(page: &Browser) -> Result<bool> {
    Ok(page
        .evaluate("!window.dispatchEvent(new CustomEvent('minarbot:back', { cancelable: true }))")
        .await?
        == json!(true))
}
