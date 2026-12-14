//! A browser tab keeps drafts separate when a loopback address is reused.
use super::*;
use std::{
    path::Path,
    process::{Child, Command, Stdio},
};

struct Installation(Child);
impl Drop for Installation {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn drafts_survive_reload_and_return_only_to_their_installation() -> Result<()> {
    let root = TestRoot::new()?;
    let home = root.dir("draft-lab")?;
    let peers = root.dir("draft-peers")?;
    std::os::unix::fs::symlink(fakes::path(Fake::Claude)?, peers.join("claude"))?;
    let install = root.dir("draft-install")?;
    std::fs::create_dir(install.join("bin"))?;
    std::fs::create_dir(install.join("app"))?;
    let binary = std::env::var_os("MINARBOT_SERVER_BINARY")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/minarbot-server")
        });
    std::fs::copy(binary, install.join("bin/minarbot-server"))?;
    std::os::unix::fs::symlink(browser::client_dist()?, install.join("app/dist"))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    browser::smoke("draft-installations", async |page: &Browser| {
        for (index, (directory, channel, name)) in [
            ("one", "stable", "Pipit"),
            ("one", "nightly", "Bangau"),
            ("two", "stable", "Kenari"),
            ("one", "stable", "Pipit"),
            ("one", "nightly", "Bangau"),
            ("two", "stable", "Kenari"),
        ].into_iter().enumerate() {
            let home = home.join(directory);
            std::fs::create_dir_all(&home)?;
            let app = Installation(Command::new(install.join("bin/minarbot-server"))
                .env_clear()
                .env("HOME", &home)
                .env("PATH", format!("{}:/usr/bin:/bin", peers.display()))
                .env("PORT", port.to_string())
                .env("MINARBOT_CHANNEL", channel)
                .current_dir(&home)
                .stdout(Stdio::null())
                .stderr(Stdio::from(std::fs::File::create(home.join(format!("{index}.log")))?))
                .spawn()?);
            until("draft server", || async {
                Ok(std::net::TcpStream::connect(("127.0.0.1", port)).ok().map(drop))
            }).await?;
            page.goto(&format!("http://127.0.0.1:{port}/")).await?;
            if index == 0 {
                page.evaluate("sessionStorage.setItem('minarbot:draft:00000000-0000-4000-8000-000000000005', 'unclaimed')").await?;
            }
            if index < 3 {
                until("provider state", || async {
                    let text = page.text().await?;
                    Ok((text.contains("Not authenticated") || text.contains("Authenticated ·") || text.contains("Signed in")).then_some(()))
                }).await?;
                if page.text().await?.contains("Not authenticated") {
                    page.click("button", "Sign in").await?;
                    finish_claude_sign_in(page, "Sign in to Claude").await?;
                }
                continue_setup(page).await?;
                page.fill("textbox", "Chief of Staff name", name).await?;
                let button = page.find("button", &format!("Start chatting with {name}")).await?;
                until("chief ready", || async {
                    Ok((page.on(button, "function(){return this.disabled}").await? == false).then_some(()))
                }).await?;
                page.click_element(button).await?;
            }
            let label = format!("Message {name}");
            for step in 0..3 {
                if step > 0 { page.reload().await?; }
                let composer = page.find("textbox", &label).await?;
                let text = page.on(composer, "function(){return this.value}").await?;
                let expected = if index >= 3 || step == 2 { name } else { "" };
                ensure!(text == expected, "{channel} {name}, reload {step}: {text}");
                if step == 1 && index < 3 {
                    page.fill_element(composer, name).await?;
                }
            }
            ensure!(page.evaluate("sessionStorage.getItem('minarbot:draft:00000000-0000-4000-8000-000000000005')").await? == "unclaimed", "unowned draft was removed");
            page.goto("about:blank").await?;
            drop(app);
        }
        Ok(())
    }).await
}

/// Closing the tab or the app loses its session storage and its memory, not
/// what the owner was writing: the draft, its attachment and a send whose
/// outcome is unknown are all there in the next tab.
#[tokio::test]
async fn draft_attachment_and_uncertain_send_survive_closing_the_tab() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| Reply::text(format!("Echo: {}", request.last_user_text().trim())));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let turns = format!("/api/agents/{agent}/turns");
    let bytes = minarbot_testkit::image::png(40, 30, [40, 120, 220, 255])?
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let label = "Message Smoke Agent";
    // What closing a tab leaves: storage that outlives it, in a new document.
    let close_and_reopen = async |page: &Browser| -> Result<()> {
        page.evaluate("sessionStorage.clear()").await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await
    };
    browser::smoke("drafts-outlive-the-tab", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", label).await?;
        page.evaluate(&format!(
            "(() => {{ const data = new DataTransfer(); \
             data.items.add(new File([new Uint8Array([{bytes}])], 'kept.png', {{ type: 'image/png' }})); \
             const box = document.getElementById('message'); box.focus(); \
             box.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: data, bubbles: true, cancelable: true }})); \
             return true; }})()"
        ))
        .await?;
        page.find("button", "Remove kept.png").await?;
        page.fill("textbox", label, "Written before closing").await?;
        close_and_reopen(page).await?;
        let composer = page.find("textbox", label).await?;
        ensure!(
            page.on(composer, "function() { return this.value; }").await? == "Written before closing",
            "the draft was lost with the tab"
        );
        page.find("button", "Remove kept.png").await?;
        page.on(composer, "function() { this.focus(); }").await?;

        // The connection drops as the message leaves: whether it arrived is unknown.
        page.pause_requests(&format!("*{turns}")).await?;
        page.key("Enter").await?;
        let send = until("the send", || async {
            let mut found = None;
            for request in page.paused() {
                if found.is_none() && request["request"]["method"] == "POST" {
                    found = Some(request);
                } else {
                    page.resume(&request).await?;
                }
            }
            Ok(found)
        })
        .await?;
        page.fail(&send).await?;
        page.stop_pausing().await?;
        page.wait_text("Send outcome is uncertain").await?;
        page.take_problems();
        close_and_reopen(page).await?;
        page.wait_text("Send outcome is uncertain").await?;
        page.click("button", "Retry send").await?;
        page.wait_text("Echo: Written before closing").await?;
        page.wait_no_text("Send outcome is uncertain").await?;
        let composer = page.find("textbox", label).await?;
        ensure!(
            page.on(composer, "function() { return this.value; }").await? == "",
            "the sent draft came back"
        );
        let rows = app.get_expect(&turns, 200).await?;
        let sent = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["text"] == "Written before closing")
            .count();
        ensure!(sent == 1, "{sent} messages saved for one send");
        Ok(())
    })
    .await
}
