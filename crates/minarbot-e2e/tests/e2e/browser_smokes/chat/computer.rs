//! The Computer screen loads noVNC beside the client, reaches the agent's
//! desktop through the relay, and reconnects after the desktop drops it.

use super::*;
use minarbot_testkit::{
    desktop::DesktopFixture,
    image,
    model::{Reply, ScriptedModel},
    stub::{Stub, StubReply},
    vnc::VncServer,
};
use std::os::fd::AsRawFd;

/// The screen shows the desktop: noVNC drew its canvas and the empty state
/// is gone.
async fn live(page: &Browser) -> Result<()> {
    until("the screen to go live", || async {
        let live = page
            .evaluate(
                "(() => { const empty = document.querySelector('.computer-viewer__empty'); \
                 const status = document.querySelector('.computer-viewer > p.sr-only[role=status]'); \
                 return !!empty?.hidden && status?.textContent === 'Live' \
                 && !!document.querySelector('.computer-viewer__canvas canvas'); })()",
            )
            .await?;
        Ok((live == true).then_some(()))
    })
    .await
}

#[tokio::test]
async fn computer_screen_goes_live_and_reconnects_after_the_desktop_hangs_up() -> Result<()> {
    let root = TestRoot::new()?;
    let fixture = DesktopFixture::start(image::png(1280, 800, [255, 255, 255, 255])?).await?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .computer_bridge(fixture.bridge())
                .option("desktop", fixture.options(json!({}))),
        )
        .await?;
    let agent = new_id();
    let path = format!("/api/agents/{agent}/computer");
    app.post(
        "/api/agents",
        json!({"id": agent, "name": "Screen Agent", "model": "fixture",
            "instructions": "Help."}),
    )
    .await?;
    app.post(
        &path,
        json!({"id": new_id(), "revision": 0, "enabled": true}),
    )
    .await?;
    app.post(&format!("{path}/start"), json!({})).await?;
    let x11 = fixture
        .directory()
        .join("agent-desktops")
        .join(&agent)
        .join("x11");
    // Bind through the directory descriptor: the full path can exceed the
    // Unix socket length limit.
    let directory = std::fs::File::open(&x11)?;
    let desktop = VncServer::bind(std::path::Path::new(&format!(
        "/proc/self/fd/{}/vnc.sock",
        directory.as_raw_fd()
    )))
    .await?;
    browser::smoke("computer-screen", async |page: &Browser| {
        page.goto(&app.url(&format!("/?computer={agent}"))).await?;
        live(page).await?;
        // noVNC is a JavaScript module the server keeps cached for good.
        let served = page
            .evaluate(
                "fetch('/_leptos/novnc-1.7.0/core/rfb.js').then(response => \
                 [response.status, response.headers.get('content-type'), response.headers.get('cache-control')])",
            )
            .await?;
        ensure!(
            served == json!([200, "text/javascript", "public, max-age=31536000, immutable"]),
            "noVNC response: {served}"
        );
        // One screen holds one desktop connection.
        ensure!(desktop.accepted() == 1, "connections: {}", desktop.accepted());

        desktop.hang_up();
        page.wait_text("Screen connection closed.").await?;
        page.click("button", "Reconnect").await?;
        live(page).await?;
        ensure!(desktop.accepted() == 2, "connections: {}", desktop.accepted());
        phone_controls(page).await?;
        Ok(())
    })
    .await
}

/// On a phone the owner takes control to tap; text goes through chat, so the
/// toolbar has no keyboard and its controls stay on one row.
async fn phone_controls(page: &Browser) -> Result<()> {
    page.phone(375, 812).await?;
    page.click("button", "Take control").await?;
    let dialog = page.find("dialog", "Take control?").await?;
    let take = page.find_in("button", "Take control", Some(dialog)).await?;
    page.click_element(take).await?;
    page.gone("dialog", "Take control?").await?;
    page.find("button", "Hand back to agent").await?;
    live(page).await?;
    page.gone("button", "Keyboard").await?;
    let aligned = page
        .evaluate(
            "(() => {
            const paste = document.querySelector('[aria-label=\"Paste clipboard\"]');
            const menu = document.querySelector('.computer-actions');
            const screen = document.querySelector('.computer-viewer__screen');
            if (!paste || !menu || !screen) return false;
            const key = paste.getBoundingClientRect(), more = menu.getBoundingClientRect();
            return Math.abs(key.top - more.top) < 3 && more.right <= innerWidth &&
                screen.getBoundingClientRect().bottom <= innerHeight;
        })()",
        )
        .await?;
    ensure!(
        aligned == true,
        "Computer controls wrap or overlap on a phone"
    );
    if let Some(dir) = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS") {
        page.screenshot(&std::path::PathBuf::from(dir).join("computer-phone.png"))
            .await?;
    }
    page.click("button", "Hand back to agent").await?;
    page.find("button", "Take control").await?;
    live(page).await?;
    Ok(())
}

#[tokio::test]
async fn computer_popup_opens_in_app_and_browser_panel_supports_multiple_tabs() -> Result<()> {
    let root = TestRoot::new()?;
    let model = ScriptedModel::start().await?;
    let site = Stub::start(|_| {
        StubReply::Raw(
            200,
            vec![("Content-Type".into(), "text/html".into())],
            b"<!doctype html><title>Docs</title><p>Docs".to_vec(),
        )
    })
    .await?;
    let site_origin = site.origin();
    let fixture = DesktopFixture::start(image::png(1280, 800, [255, 255, 255, 255])?).await?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .model(&model)
                .computer_bridge(fixture.bridge())
                .option("desktop", fixture.options(json!({}))),
        )
        .await?;
    let agent = new_id();
    let path = format!("/api/agents/{agent}/computer");
    app.post(
        "/api/agents",
        json!({"id": agent, "name": "Popup Agent", "model": "fixture",
            "instructions": "Help."}),
    )
    .await?;
    app.post(
        &path,
        json!({"id": new_id(), "revision": 0, "enabled": true}),
    )
    .await?;
    app.post(&format!("{path}/start"), json!({})).await?;
    let x11 = fixture
        .directory()
        .join("agent-desktops")
        .join(&agent)
        .join("x11");
    let directory = std::fs::File::open(&x11)?;
    let desktop = VncServer::bind(std::path::Path::new(&format!(
        "/proc/self/fd/{}/vnc.sock",
        directory.as_raw_fd()
    )))
    .await?;
    browser::smoke("computer-popup-and-browser-tabs", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Popup Agent").await?;
        until("details panel to open", || async {
            let open = page
                .evaluate(
                    "(() => { \
                     if (document.querySelector('.conversation-panel-shell[open]')) return true; \
                     const btn = Array.from(document.querySelectorAll('button')).find(b => b.getAttribute('aria-label') === 'Show details' || b.textContent.trim() === 'Show details'); \
                     if (btn) btn.click(); \
                     return !!document.querySelector('.conversation-panel-shell[open]'); \
                     })()",
                )
                .await?;
            Ok((open == true).then_some(()))
        })
        .await?;
        page.click("tab", "Computer").await?;
        live(page).await?;
        ensure!(desktop.accepted() == 1, "connections: {}", desktop.accepted());

        let targets_before = page
            .call("Target.getTargets", json!({}))
            .await?["targetInfos"]
            .as_array()
            .map_or(0, Vec::len);
        page.click("button", "Pop out").await?;
        until("in-app computer popup modal to go live", || async {
            let ready = page
                .evaluate(
                    "(() => { const modal = document.querySelector('dialog.computer-popup-dialog'); \
                     return !!modal && modal.matches(':modal') \
                     && !!modal.querySelector('.computer-viewer__canvas canvas') \
                     && !document.querySelector('.right-panel__computer .computer-viewer__canvas canvas'); })()",
                )
                .await?;
            Ok((ready == true).then_some(()))
        })
        .await?;
        let targets_after = page
            .call("Target.getTargets", json!({}))
            .await?["targetInfos"]
            .as_array()
            .map_or(0, Vec::len);
        ensure!(
            targets_after == targets_before,
            "Pop out opened a browser tab: {targets_before} -> {targets_after}"
        );
        let watch_cursor = page
            .evaluate(
                "getComputedStyle(document.querySelector('dialog.computer-popup-dialog .computer-viewer__canvas canvas')).cursor",
            )
            .await?;
        ensure!(
            watch_cursor == "default",
            "watch mode cursor in popup: {watch_cursor}"
        );

        page.evaluate(
            "Array.from(document.querySelectorAll('dialog.computer-popup-dialog .computer-viewer__actions button')).find(b => b.textContent.trim() === 'Take control')?.click()",
        )
        .await?;
        until("take-control confirmation dialog", || async {
            let ready = page
                .evaluate(
                    "!!document.querySelector('dialog.computer-popup-dialog dialog[aria-label=\"Take control?\"][open]')",
                )
                .await?;
            Ok((ready == true).then_some(()))
        })
        .await?;
        page.evaluate(
            "document.querySelector('dialog.computer-popup-dialog dialog[aria-label=\"Take control?\"][open] button.k-btn--primary')?.click()",
        )
        .await?;
        until("controlled popup viewer renders a visible cursor", || async {
            let visible = page
                .evaluate(
                    "(() => { const modal = document.querySelector('dialog.computer-popup-dialog'); \
                     const screen = modal?.querySelector('.computer-viewer__screen.is-controlled'); \
                     const empty = modal?.querySelector('.computer-viewer__empty'); \
                     const status = modal?.querySelector('.computer-viewer > p.sr-only[role=status]'); \
                     const canvas = screen?.querySelector('.computer-viewer__canvas canvas'); \
                     if (!modal || !screen || !empty?.hidden || status?.textContent !== 'Live' || !canvas) return false; \
                     const cursor = getComputedStyle(canvas).cursor || ''; \
                     const fallback = Array.from(modal.children).find(el => el.tagName === 'CANVAS' && el.width >= 12 && el.height >= 16); \
                     return cursor.includes('url(') || !!fallback; })()",
                )
                .await?;
            Ok((visible == true).then_some(()))
        })
        .await?;
        page.click("button", "Hand back to agent").await?;
        until("popup viewer returns to watch mode", || async {
            let watched = page
                .evaluate(
                    "(() => { const modal = document.querySelector('dialog.computer-popup-dialog'); \
                     const screen = modal?.querySelector('.computer-viewer__screen:not(.is-controlled)'); \
                     const empty = modal?.querySelector('.computer-viewer__empty'); \
                     const status = modal?.querySelector('.computer-viewer > p.sr-only[role=status]'); \
                     const canvas = screen?.querySelector('.computer-viewer__canvas canvas'); \
                     return !!empty?.hidden && status?.textContent === 'Live' && !!canvas && getComputedStyle(canvas).cursor === 'default'; })()",
                )
                .await?;
            Ok((watched == true).then_some(()))
        })
        .await?;

        page.click("button", "Close popup").await?;
        until("popup modal to close", || async {
            let closed = page
                .evaluate("!document.querySelector('dialog.computer-popup-dialog')?.open")
                .await?;
            Ok((closed == true).then_some(()))
        })
        .await?;
        live(page).await?;

        page.click("tab", "Browser").await?;
        until("browser tab strip with 1 initial tab", || async {
            let count = page
                .evaluate("document.querySelectorAll('[aria-label=\"Browser tabs\"] [role=tab]').length")
                .await?;
            Ok((count == 1).then_some(()))
        })
        .await?;
        page.fill("textbox", "Browser URL", site_origin).await?;
        page.click("button", "Go").await?;
        until("first tab loaded site URL", || async {
            let label = page
                .evaluate(
                    "document.querySelector('[aria-label=\"Browser tabs\"] [role=tab]')?.textContent?.trim() ?? ''",
                )
                .await?;
            Ok(label.as_str().is_some_and(|s| !s.is_empty() && s != "New Tab").then_some(()))
        })
        .await?;

        page.click("button", "New tab").await?;
        until("second browser tab", || async {
            let count = page
                .evaluate("document.querySelectorAll('[aria-label=\"Browser tabs\"] [role=tab]').length")
                .await?;
            Ok((count == 2).then_some(()))
        })
        .await?;
        page.evaluate("document.querySelectorAll('[aria-label=\"Browser tabs\"] [role=tab]')[0]?.click()")
            .await?;
        until("first browser tab selected", || async {
            let selected = page
                .evaluate(
                    "document.querySelectorAll('[aria-label=\"Browser tabs\"] [role=tab]')[0]?.getAttribute('aria-selected')",
                )
                .await?;
            Ok((selected == "true").then_some(()))
        })
        .await?;
        let addr_value = page
            .evaluate("document.querySelector('input[aria-label=\"Browser URL\"]')?.value ?? ''")
            .await?;
        ensure!(
            addr_value.as_str().is_some_and(|v| v.starts_with(site_origin)),
            "address after switching back to tab 1: {addr_value}"
        );
        page.click("button", "Close New Tab").await?;
        until("browser tab count back to 1", || async {
            let count = page
                .evaluate("document.querySelectorAll('[aria-label=\"Browser tabs\"] [role=tab]').length")
                .await?;
            Ok((count == 1).then_some(()))
        })
        .await?;
        Ok(())
    })
    .await
}

/// The agent asks for the owner, who takes control on the card in the chat
/// and hands the computer back.
#[tokio::test]
async fn a_computer_request_is_answered_on_its_card_in_the_chat() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        let answered = request.messages().iter().any(|m| m["role"] == "tool");
        if answered {
            Reply::text("Signed in, thanks.")
        } else {
            let reason = json!({"reason": "Sign in to the shop"});
            Reply::tool_call("ask-owner", "computer_request_user", reason)
        }
    });
    let fixture = DesktopFixture::start(image::png(1280, 800, [255, 255, 255, 255])?).await?;
    let app = TestRoot::new()?
        .start(
            ServerConfig::new()
                .option("dist", browser::client_dist()?.to_string_lossy())
                .model(&model)
                .computer_bridge(fixture.bridge())
                .option("desktop", fixture.options(json!({}))),
        )
        .await?;
    let agent = new_id();
    app.post(
        "/api/agents",
        json!({"id": agent, "name": "Shop Agent", "model": "fixture", "instructions": "Help."}),
    )
    .await?;
    app.post(
        &format!("/api/agents/{agent}/computer"),
        json!({"id": new_id(), "revision": 0, "enabled": true}),
    )
    .await?;
    browser::smoke("computer-request", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.fill("textbox", "Message Shop Agent", "Order the parts")
            .await?;
        page.key("Enter").await?;
        page.wait_text("Shop Agent needs you to take over: Sign in to the shop")
            .await?;
        if let Some(dir) = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS") {
            let path = std::path::PathBuf::from(dir).join("computer-request.png");
            page.screenshot(&path).await?;
        }
        page.click("button", "Take control").await?;
        let dialog = page.find("dialog", "Take control?").await?;
        let take = page.find_in("button", "Take control", Some(dialog)).await?;
        page.click_element(take).await?;
        page.click("button", "Hand back to agent").await?;
        page.wait_text("Signed in, thanks.").await?;
        page.wait_no_text("needs you to take over").await
    })
    .await
}
