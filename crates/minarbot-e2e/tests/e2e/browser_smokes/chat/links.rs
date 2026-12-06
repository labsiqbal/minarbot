//! Web links in a reply: a plain click previews the page in the result
//! panel, and the browser's own ways to open a link in a new tab (Ctrl+click,
//! middle-click, the context menu) open the site itself.

use super::*;
use minarbot_testkit::stub::{Stub, StubReply};

#[tokio::test]
async fn reply_web_link_opens_the_site_in_a_new_tab_and_previews_on_click() -> Result<()> {
    let root = TestRoot::new()?;
    // A loopback page stands in for the external site, so nothing reaches
    // the internet; its port makes it another origin than Minarbot's.
    let site = Stub::start(|_| {
        StubReply::Raw(
            200,
            vec![("Content-Type".into(), "text/html".into())],
            b"<!doctype html><title>Guide</title><p>Guide".to_vec(),
        )
    })
    .await?;
    let guide = format!("{}/guide", site.origin());
    let model = catalog_model().await?;
    let reply = format!("Read [the guide]({guide}) first.");
    model.respond(move |_| Reply::text(reply.clone()));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("reply-web-link", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Where is the guide?").await?;
        page.key("Enter").await?;
        // The finished turn's summary row moves the reply, so the clicks
        // below wait for it to land where they aim.
        page.wait_text("Worked for").await?;
        let link = page.find("link", "the guide").await?;
        let chat_url = page.url().await?;
        // Ctrl+click and middle-click each open the site in a new tab and
        // leave this page as it was.
        for (button, buttons, modifiers, opened) in [("left", 1, 2, 1), ("middle", 4, 0, 2)] {
            press(page, link, button, buttons, modifiers).await?;
            let shown = until(
                format!("{button} click opens {guide} in a new tab"),
                || async { Ok((site_tabs(page, &guide).await? == opened).then_some(())) },
            )
            .await;
            if let Err(error) = shown {
                return Err(format!("{error}; tabs: {}", tabs(page).await?).into());
            }
            ensure!(
                page.url().await? == chat_url,
                "{button} click changed the chat page to {}",
                page.url().await?
            );
        }
        // Copying the link address and the context menu read these.
        let attributes = page
            .on(
                link,
                "function() { return [this.href, this.target, this.rel]; }",
            )
            .await?;
        ensure!(
            attributes == json!([guide, "_blank", "noopener noreferrer"]),
            "link attributes: {attributes}"
        );
        // A plain click previews the page in the result panel instead.
        page.click_element(link).await?;
        until("the page preview in the result panel", || async {
            let url = page.url().await?;
            Ok((url.contains("result=") && url.contains("%22view%22%3A%22url%22")).then_some(()))
        })
        .await?;
        until("the previewed page's address", || async {
            let shown = page
                .evaluate("document.querySelector('.right-panel__path')?.textContent ?? null")
                .await?;
            Ok((shown == json!(guide)).then_some(()))
        })
        .await?;
        ensure!(
            site_tabs(page, &guide).await? == 2,
            "a plain click opened a new tab: {}",
            tabs(page).await?
        );
        Ok(())
    })
    .await
}

/// Presses and releases `button` over `link` with the CDP `modifiers` held
/// (2 is Ctrl).
async fn press(
    page: &Browser,
    link: Element,
    button: &str,
    buttons: u32,
    modifiers: u32,
) -> Result<()> {
    let center = page
        .on(
            link,
            "function() { this.scrollIntoView({block: 'center'}); const box = this.getBoundingClientRect(); \
             return [box.x + box.width / 2, box.y + box.height / 2]; }",
        )
        .await?;
    let (x, y) = (
        center[0].as_f64().ok_or("link x")?,
        center[1].as_f64().ok_or("link y")?,
    );
    for (kind, held) in [
        ("mouseMoved", 0),
        ("mousePressed", buttons),
        ("mouseReleased", 0),
    ] {
        let count = u32::from(kind != "mouseMoved");
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" { "none" } else { button },
                "buttons": held, "clickCount": count, "modifiers": modifiers}),
        )
        .await?;
    }
    Ok(())
}

/// The browser's open tabs and their URLs.
async fn tabs(page: &Browser) -> Result<Value> {
    let targets = page.call("Target.getTargets", json!({})).await?;
    Ok(targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["type"] == "page")
        .map(|target| target["url"].clone())
        .collect())
}

/// How many tabs show `url`.
async fn site_tabs(page: &Browser, url: &str) -> Result<usize> {
    Ok(tabs(page)
        .await?
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tab| tab.as_str() == Some(url))
        .count())
}
