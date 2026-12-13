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
