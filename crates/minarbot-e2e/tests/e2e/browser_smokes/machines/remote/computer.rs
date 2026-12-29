//! Computers, Tasks and Monitor of the owner's other machine.
use super::*;
use minarbot_testkit::{desktop::DesktopFixture, image, vnc::VncServer};
use std::os::fd::AsRawFd;

/// The desktop that `fixture` launched, answering its live view.
async fn desktop(fixture: &DesktopFixture) -> Result<VncServer> {
    let desktops = fixture.directory().join("agent-desktops");
    let x11 = until("the desktop to launch", || async {
        let mut agents = std::fs::read_dir(&desktops).into_iter().flatten().flatten();
        let x11 = agents.next().map(|agent| agent.path().join("x11"));
        Ok(x11.filter(|x11| x11.is_dir()))
    })
    .await?;
    // Bind through the directory descriptor: the full path can exceed the
    // Unix socket length limit.
    let directory = std::fs::File::open(&x11)?;
    VncServer::bind(std::path::Path::new(&format!(
        "/proc/self/fd/{}/vnc.sock",
        directory.as_raw_fd()
    )))
    .await
}

async fn live(page: &Browser) -> Result<()> {
    until("the other machine's screen to go live", || async {
        let live = page
            .evaluate(
                "document.querySelector('.computer-viewer > p.sr-only[role=status]')?.textContent === 'Live' \
                 && !!document.querySelector('.computer-viewer__canvas canvas')",
            )
            .await?;
        Ok((live == true).then_some(()))
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_and_monitor_of_another_machine_work_from_this_one() -> Result<()> {
    let fixture = DesktopFixture::start(image::png(1280, 800, [255, 255, 255, 255])?).await?;
    let host = |config: ServerConfig| {
        config
            .computer_bridge(fixture.bridge())
            .option("desktop", fixture.options(json!({"idleMs": 600_000})))
    };
    paired_with(
        "remote-computer",
        true,
        120_000,
        host,
        async |page, _, _| {
            page.click("link", "Open workspace").await?;
            page.click("link", "Ezra on Workshop").await?;
            page.find("textbox", "Message Ezra").await?;

            // The agent's own settings turn its Computer on.
            page.click("button", "Edit profile").await?;
            page.click("tab", "Advanced").await?;
            page.click("switch", "Computer").await?;
            page.find("switch", "Always-on Computer").await?;
            capture(page, "remote-computer-settings").await?;
            page.key("Escape").await?;
            page.gone("tab", "Model").await?;

            page.click("tab", "Computer").await?;
            page.click("button", "Turn on computer").await?;
            let screen = desktop(&fixture).await?;
            live(page).await?;
            page.click("button", "Take control").await?;
            let dialog = page.find("dialog", "Take control?").await?;
            let take = page.find_in("button", "Take control", Some(dialog)).await?;
            page.click_element(take).await?;
            page.find("button", "Hand back to agent").await?;
            live(page).await?;
            capture(page, "remote-computer").await?;
            ensure!(screen.accepted() == 2, "views: {}", screen.accepted());
            page.phone(390, 844).await?;
            live(page).await?;
            fits(page, "a computer of another machine on a phone").await?;
            capture(page, "remote-computer-phone").await?;
            page.click("button", "Hand back to agent").await?;
            page.find("button", "Take control").await?;
            page.call("Emulation.clearDeviceMetricsOverride", json!({}))
                .await?;
            page.call(
                "Emulation.setTouchEmulationEnabled",
                json!({"enabled": false}),
            )
            .await?;

            // The other Chief of Staff watches that desktop and lists its tasks.
            page.click("link", "Aster Chief of Staff").await?;
            page.find("textbox", "Message Aster").await?;
            page.click("tab", "Monitor").await?;
            page.wait_text("AGENT COMPUTERS").await?;
            page.wait_text("Ezra").await?;
            until("the desktop's preview", || async {
                let width = page
                    .evaluate("document.querySelector('.vulp-mon-screen__img')?.naturalWidth ?? 0")
                    .await?;
                Ok((width == 960).then_some(()))
            })
            .await?;
            capture(page, "remote-monitor").await?;
            page.click("tab", "Tasks").await?;
            capture(page, "remote-tasks").await?;
            same_document(page, "the other machine's Computer").await?;

        // Its links to a chat on this machine open that chat.
        page.evaluate(
            "(async () => { \
             const read = path => fetch(path).then(response => response.json()); \
             const [own, directory] = await Promise.all([read('/api/environment'), read('/api/agents')]); \
             location.assign(`/machines/${own.id}/agents/${directory.guide.id}`); })()",
        )
        .await?;
        page.find("textbox", "Message Orion").await?;
        page.find("tab", "Monitor").await?;
        Ok(())
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_paired_for_messages_shows_no_computer() -> Result<()> {
    paired("shared-computer", false, async |page, other, _| {
        other.click("button", "Open Studio").await?;
        other.click("switch", "Agent access").await?;
        page.click("link", "Open workspace").await?;
        for (chat, field, hidden) in [
            ("Ezra on Workshop", "Message Ezra", vec!["Computer"]),
            (
                "Aster Chief of Staff",
                "Message Aster",
                vec!["Monitor", "Tasks"],
            ),
        ] {
            page.click("link", chat).await?;
            page.find("textbox", field).await?;
            page.find("tab", "Chats").await?;
            for tab in hidden {
                page.gone("tab", tab).await?;
            }
        }
        Ok(())
    })
    .await
}
