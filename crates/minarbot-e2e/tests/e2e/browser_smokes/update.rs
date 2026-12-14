//! A tab opened before an update keeps working after it: it loads the new
//! build once, at a moment that loses nothing, instead of failing to load
//! the screens it had not opened yet.

use super::*;
use std::path::Path;

/// Copies the client in `from` to `to` as another build of it would look:
/// every hashed asset under a new name, and every file that names one
/// rewritten to match. Gzip copies are left out; the server then sends the
/// plain files.
fn another_build(from: &Path, to: &Path) -> Result<()> {
    let assets = from.join("_leptos/assets");
    let mut renames = Vec::new();
    for entry in std::fs::read_dir(&assets)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let parts = name.split('.').collect::<Vec<_>>();
        if let [_, hash, _] = parts.as_slice() {
            if hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                let next = hash
                    .chars()
                    .map(|digit| if digit == 'f' { '0' } else { 'f' })
                    .collect::<String>();
                renames.push(((*hash).to_owned(), next));
            }
        }
    }
    copy_tree(from, to, &renames)
}

fn copy_tree(from: &Path, to: &Path, renames: &[(String, String)]) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let mut name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            copy_tree(&path, &to.join(&name), renames)?;
            continue;
        }
        if name.ends_with(".gz") {
            continue;
        }
        for (old, new) in renames {
            name = name.replace(old, new);
        }
        let bytes = std::fs::read(&path)?;
        let text = ["html", "js", "css", "json"]
            .iter()
            .any(|extension| name.ends_with(&format!(".{extension}")));
        match String::from_utf8(bytes).ok().filter(|_| text) {
            Some(mut text) => {
                for (old, new) in renames {
                    text = text.replace(old, new);
                }
                std::fs::write(to.join(&name), text)?;
            }
            None => {
                std::fs::copy(&path, to.join(&name))?;
            }
        }
    }
    Ok(())
}

/// Points the served client at `build`, as an update does: at once, for
/// every request after it.
fn serve(link: &Path, build: &Path) -> Result<()> {
    let next = link.with_extension("next");
    std::os::unix::fs::symlink(build, &next)?;
    std::fs::rename(&next, link)?;
    Ok(())
}

#[tokio::test]
async fn a_tab_open_before_an_update_loads_the_new_build_once_and_keeps_its_draft() -> Result<()> {
    let root = TestRoot::new()?;
    let builds = root.dir("client-builds")?;
    let (first, second) = (builds.join("first"), builds.join("second"));
    copy_tree(&browser::client_dist()?, &first, &[])?;
    another_build(&first, &second)?;
    let served = builds.join("served");
    std::os::unix::fs::symlink(&first, &served)?;
    let model = catalog_model().await?;
    let app = root
        .start(ServerConfig::new().option("dist", served.to_string_lossy().into_owned()))
        .await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("update-under-open-tab", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.fill("textbox", "Message Smoke Agent", "Keep this draft")
            .await?;
        mark_document(page).await?;
        serve(&served, &second)?;
        // Settings was never opened in this tab: its code exists only under
        // the new build's names now.
        page.click("link", "Settings").await?;
        page.find("navigation", "Settings").await?;
        let reloaded = page.evaluate("window.__noReload === 1").await?;
        ensure!(
            reloaded == false,
            "Settings opened without loading the new build"
        );
        // Only the old build's files could be missing, and nothing else failed.
        for problem in page.take_problems() {
            let gone =
                problem.starts_with("HTTP 404: GET ") && problem.contains("/_leptos/assets/");
            let compile =
                problem.contains("WebAssembly") && problem.contains("status code is not ok");
            ensure!(gone || compile, "unexpected problem: {problem}");
        }
        // The new build stays: Settings opens its sections in this document.
        mark_document(page).await?;
        settings::check_sections(page).await?;
        page.click("button", "Close settings").await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        ensure!(
            page.on(composer, "function() { return this.value; }")
                .await?
                == "Keep this draft",
            "the draft did not survive the update"
        );
        // The new build stays: no second load follows.
        mark_document(page).await?;
        page.click("button", "Routines").await?;
        page.find("heading", "Routines").await?;
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        same_document(page, "after the update").await?;
        Ok(())
    })
    .await
}
