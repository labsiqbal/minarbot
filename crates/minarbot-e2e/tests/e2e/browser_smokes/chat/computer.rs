//! The Computer screen loads noVNC beside the client, reaches the agent's
//! desktop through the relay, and reconnects after the desktop drops it.

use super::*;
use minarbot_testkit::{desktop::DesktopFixture, image, vnc::VncServer};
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
        json!({"runtime": "api", "id": agent, "name": "Screen Agent", "model": "fixture",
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
        Ok(())
    })
    .await
}
