//! The sidebar's Minarbot menu lists the Minarbots to switch to, marks the
//! one in use and fits a phone screen.

use super::*;

/// The Minarbot links in the open menu, with their accessible names, once
/// the list has loaded.
async fn listed(page: &Browser) -> Result<Vec<(Element, String)>> {
    until_value(
        "Minarbots listed",
        || async {
            let mut found = Vec::new();
            for (link, name) in page.query("link", None, None).await? {
                let href = page
                    .on(link, "function() { return this.getAttribute('href'); }")
                    .await?;
                if href
                    .as_str()
                    .is_some_and(|href| href.ends_with("/#minarbot-switch"))
                {
                    found.push((link, name));
                }
            }
            Ok(found)
        },
        |found| !found.is_empty(),
    )
    .await
}

#[tokio::test]
async fn minarbot_menu_lists_this_minarbot_on_desktop_and_phone() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let environment = app.get("/api/environment").await?;
    let machine = environment["name"]
        .as_str()
        .ok_or("machine name")?
        .to_owned();
    let origin = environment["origin"].as_str().ok_or("origin")?.to_owned();
    browser::smoke("minarbots", async |page: &Browser| {
        page.goto(&app.url("/")).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.click("DisclosureTriangle", "Switch Minarbot").await?;
        let found = listed(page).await?;
        // A test server answers on a loopback port, which names a preview build.
        let [(link, name)] = found.as_slice() else {
            return Err(format!("Minarbots: {found:?}").into());
        };
        ensure!(name.contains(&machine) && name.contains("Preview"), "link name: {name}");
        let current = page
            .on(*link, "function() { return [this.getAttribute('aria-current'), this.getAttribute('href')]; }")
            .await?;
        ensure!(
            current == json!(["page", format!("{}/#minarbot-switch", origin.trim_end_matches('/'))]),
            "current Minarbot: {current}"
        );
        // Only the phone app offers another server address.
        page.gone("link", "Other server…").await?;
        page.expect_clean("Minarbot menu")?;

        page.phone(390, 844).await?;
        page.goto(&app.url("/")).await?;
        page.find("navigation", "Projects").await?;
        page.click("DisclosureTriangle", "Switch Minarbot").await?;
        let found = listed(page).await?;
        ensure!(found.len() == 1, "phone Minarbots: {found:?}");
        let inside = page
            .on(found[0].0, "function() { const box = this.closest('.k-pop').getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth; }")
            .await?;
        ensure!(inside == json!(true), "the menu leaves the phone screen");
        fits(page, "Minarbot menu on a phone").await?;
        page.expect_clean("phone Minarbot menu")?;
        Ok(())
    })
    .await
}
