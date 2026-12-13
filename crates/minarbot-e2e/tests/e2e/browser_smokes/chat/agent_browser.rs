//! The owner watches the page an agent opened in the Browser panel.

use super::*;
use minarbot_testkit::stub::{Stub, StubReply};

#[tokio::test]
async fn owner_watches_an_agent_tab_in_the_browser_panel() -> Result<()> {
    if std::env::var_os("MINARBOT_SKIP_BROWSER").is_some_and(|value| value == "1") {
        return Ok(());
    }
    let root = TestRoot::new()?;
    let shop = Stub::start(|_| {
        StubReply::Raw(
            200,
            vec![("Content-Type".into(), "text/html".into())],
            b"<!doctype html><title>Shop fixture</title><h1>Fixture shop</h1>".to_vec(),
        )
    })
    .await?;
    let port: u16 = shop
        .origin()
        .rsplit(':')
        .next()
        .ok_or("stub port")?
        .parse()?;
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        if request.called("browser_navigate") {
            Reply::text("Opened the shop.")
        } else {
            Reply::tool(
                "browser_navigate",
                json!({"url": format!("http://shop.test:{port}/")}),
            )
        }
    });
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let mut config = ServerConfig::new().option("dist", dist).model(&model).option(
        "desktop",
        json!({"enabled": false, "testOnlyProxyTarget": {"hostname": "shop.test", "port": port}}),
    );
    if let Some(directory) = browser::find_browser()?.parent() {
        config = config.path_prefix(directory);
    }
    let app = root.start(config).await?;
    let agent = new_id();
    app.post(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Designer", "model": "fixture",
            "instructions": "Check pages."}),
    )
    .await?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "Open the shop"}), 202)
        .await?;
    let row = app
        .wait_row(&turns, &turn, |row| {
            matches!(row["status"].as_str(), Some("done" | "failed"))
        })
        .await?;
    ensure!(row["status"] == "done", "turn: {}", row["error"]);

    browser::smoke("agent-browser-tab", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Designer").await?;
        until("details panel to open", || async {
            let open = page
                .evaluate(
                    "(() => { \
                     if (document.querySelector('.conversation-panel-shell[open]')) return true; \
                     const btn = [...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Show details'); \
                     if (btn) btn.click(); \
                     return !!document.querySelector('.conversation-panel-shell[open]'); })()",
                )
                .await?;
            Ok((open == true).then_some(()))
        })
        .await?;
        page.click("tab", "Browser").await?;
        page.click("tab", "Designer · Shop fixture").await?;
        until("the agent's page to draw", || async {
            let drawn = page
                .evaluate(
                    "(() => { const image = document.querySelector('img[alt=\"Agent\\'s page\"]'); \
                     return !!image && image.src.startsWith('data:image/jpeg') && image.naturalWidth > 0; })()",
                )
                .await?;
            Ok((drawn == true).then_some(()))
        })
        .await?;
        let address = page
            .evaluate("document.querySelector('input[aria-label=\"Agent page URL\"]')?.value ?? ''")
            .await?;
        ensure!(
            address.as_str().is_some_and(|url| url.starts_with("http://shop.test:")),
            "agent page URL: {address}"
        );
        page.click("tab", "New Tab").await?;
        until("the owner's own tab to return", || async {
            let shown = page
                .evaluate(
                    "(() => { const input = document.querySelector('input[aria-label=\"Browser URL\"]'); \
                     return !!input && input.offsetParent !== null; })()",
                )
                .await?;
            Ok((shown == true).then_some(()))
        })
        .await?;
        Ok(())
    })
    .await
}
