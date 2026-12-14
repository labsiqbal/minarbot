//! Moving files through a conversation: composer uploads that resume after
//! a lost connection, downloads from the workspace page, and the request
//! that releases a queued edit as the page goes away.

use super::*;
use minarbot_testkit::{protocol::sha256_hex, providers::AgentSpec, wait::until_within};
use std::path::Path;

/// The resumable upload records the composer keeps in session storage.
const PENDING: &str =
    "Object.keys(localStorage).filter(key => key.startsWith('minarbot:upload:')) \
    .map(key => [key, JSON.parse(localStorage.getItem(key))])";

/// Pick `path` in the composer's file chooser, as a person choosing a file
/// on disk does.
async fn choose_file(page: &Browser, path: &Path) -> Result<()> {
    page.call(
        "Page.setInterceptFileChooserDialog",
        json!({"enabled": true}),
    )
    .await?;
    page.click("button", "Attach conversation file").await?;
    let document = page.call("DOM.getDocument", json!({"depth": 0})).await?;
    let input = page
        .call(
            "DOM.querySelector",
            json!({"nodeId": document["root"]["nodeId"], "selector": ".composer__toolbar input[type=file]"}),
        )
        .await?;
    page.call(
        "DOM.setFileInputFiles",
        json!({"nodeId": input["nodeId"], "files": [path]}),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn composer_upload_resumes_after_a_lost_connection_and_sends() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Read both files."));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let picked = root.dir("picked")?;
    let notes = picked.join("notes.txt");
    let notes_body = "Resumable notes body.";
    std::fs::write(&notes, notes_body)?;
    let other = picked.join("other.txt");
    std::fs::write(&other, "Second file body.")?;
    let large = picked.join("large.bin");
    std::fs::write(&large, vec![b'x'; 10 * 1024 * 1024 + 1])?;
    let files = format!("/api/agents/{agent}/files");
    browser::smoke("composer-upload-resume", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        // A file over the limit is refused before anything is sent.
        choose_file(page, &large).await?;
        page.wait_text("Maximum file size is 10 MiB.").await?;
        ensure!(
            page.evaluate(PENDING).await? == json!([]),
            "large file pending"
        );

        // The connection drops while the first file uploads.
        page.call(
            "Network.setBlockedURLs",
            json!({"urls": [format!("*{files}/*")]}),
        )
        .await?;
        choose_file(page, &notes).await?;
        page.wait_text("Minarbot connection lost. Try again.")
            .await?;
        let lost = page.take_problems();
        ensure!(
            !lost.is_empty()
                && lost
                    .iter()
                    .all(|problem| problem.contains(&format!("POST {}", app.url(&files)))),
            "problems: {lost:?}"
        );
        let pending = page.evaluate(PENDING).await?;
        let id = pending[0][1]["id"]
            .as_str()
            .ok_or("no pending upload")?
            .to_owned();
        ensure!(
            pending
                == json!([[format!("minarbot:upload:{files}"), {"id": id, "name": "notes.txt",
                    "size": notes_body.len(), "digest": sha256_hex(notes_body)}]]),
            "pending: {pending}"
        );
        page.call("Network.setBlockedURLs", json!({"urls": []}))
            .await?;

        // While it is pending, another file cannot start.
        choose_file(page, &other).await?;
        page.wait_text("Select original file to retry pending upload.")
            .await?;
        // Choosing the original again finishes it under the pending ID.
        choose_file(page, &notes).await?;
        page.find("button", "Remove notes.txt").await?;
        page.find("button", "Send message").await?;
        ensure!(page.evaluate(PENDING).await? == json!([]), "record kept");
        let stored = app.get(&files).await?;
        ensure!(
            stored
                .as_array()
                .is_some_and(|stored| stored.len() == 1 && stored[0]["id"] == id.as_str()),
            "stored: {stored}"
        );
        choose_file(page, &other).await?;
        page.find("button", "Remove other.txt").await?;

        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Read the attached files")
            .await?;
        page.key("Enter").await?;
        page.wait_text("Read both files.").await?;
        page.gone("button", "Remove notes.txt").await?;
        let asked = model.requests();
        ensure!(
            asked.len() == 1
                && asked[0].mentions(notes_body)
                && asked[0].mentions("Second file body."),
            "model requests: {:?}",
            asked
                .iter()
                .map(|request| request.last_user_text())
                .collect::<Vec<_>>()
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn workspace_page_downloads_the_original_file() -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?;
    let body = "Quarterly report body.\n";
    std::fs::write(workspace.join("report.txt"), body)?;
    let spec = AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex");
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .workspace(spec.id(), &workspace, false),
        )
        .await?;
    let model = catalog_model().await?;
    seed_instance(&app, &root, &model).await?;
    spec.create(&app).await?;
    let agent = spec.id().to_owned();
    let downloads = root.dir("downloads")?;
    browser::smoke("workspace-download", async |page: &Browser| {
        page.call(
            "Page.setDownloadBehavior",
            json!({"behavior": "allow", "downloadPath": downloads}),
        )
        .await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.evaluate("document.querySelector('.chat__pill').click()")
            .await?;
        page.click("button", "Workspace files").await?;
        page.find("heading", "Workspace files").await?;
        page.click("button", "report.txt File").await?;
        page.click("button", "Download original file").await?;
        let saved = downloads.join("report.txt");
        until("the downloaded file", || async {
            Ok(std::fs::read_to_string(&saved)
                .ok()
                .filter(|text| text == body)
                .map(|_| ()))
        })
        .await?;

        // A file that is gone says why it could not download.
        std::fs::remove_file(workspace.join("report.txt"))?;
        page.click("button", "Download original file").await?;
        page.wait_text("Cannot download the file. Download limit is 10 MiB; directories, links, and special files are unsupported.")
            .await?;
        let refused = page.take_problems();
        ensure!(
            !refused.is_empty() && refused.iter().all(|problem| problem.contains("/workspace/download?path=report.txt")),
            "problems: {refused:?}"
        );
        page.find("button", "Download original file").await?;
        Ok(())
    })
    .await
}

/// Whether the queued message `text` is held by an editor, per the server.
async fn editing(app: &Server, agent: &str, text: &str) -> Result<Option<bool>> {
    let turns = app.get(&format!("/api/agents/{agent}/turns")).await?;
    Ok(turns
        .as_array()
        .and_then(|turns| turns.iter().find(|turn| turn["text"] == text))
        .and_then(|turn| turn["editing"].as_bool()))
}

/// Leaving the page while editing a queued message hands the edit back at
/// once: the release is a request that outlives the page.
#[tokio::test]
async fn leaving_the_page_releases_a_queued_message_edit() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = done.clone();
    model.respond(move |_| Reply::deltas(["Working on it."]).until(gate.clone()));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let queued_text = "Edit me after the reply";
    browser::smoke("queued-edit-release", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Handle the main case").await?;
        page.key("Enter").await?;
        model.wait_calls(1).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, queued_text).await?;
        page.key("Enter").await?;
        let queued = page
            .find("listitem", &format!("Queued message: {queued_text}"))
            .await?;
        page.click_element(page.find_in("button", "Edit", Some(queued)).await?)
            .await?;
        page.find("form", "Edit queued message").await?;
        until("the edit to be held", || async {
            Ok((editing(&app, &agent, queued_text).await? == Some(true)).then_some(()))
        })
        .await?;
        // A held edit otherwise expires only after 30 s.
        page.goto(&app.url("/settings")).await?;
        until_within(
            "the edit to be released",
            std::time::Duration::from_secs(5),
            || async {
                Ok((editing(&app, &agent, queued_text).await? == Some(false)).then_some(()))
            },
        )
        .await?;
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    })
    .await
}
