//! Settings > Backup & restore after a restore without the passphrase: the
//! secrets to enter again and the unreadable ones are listed, and a backup is
//! taken behind a confirmed passphrase.
use super::*;
use minarbot_testkit::backup;

async fn keyed_instance(app: &Server, instance: &str) -> Result<()> {
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": instance, "kind": "openai-compatible",
        "displayName": instance, "enabled": true,
        "environment": [
            {"name": "OPENAI_BASE_URL", "value": "http://127.0.0.1:9/v1", "secret": false},
            {"name": "OPENAI_API_KEY", "value": "sk-smoke-backup", "secret": true}
        ]}),
        201,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_backup_screen_lists_secrets_to_enter_again_and_takes_a_backup() -> Result<()> {
    let first = TestRoot::new()?;
    let source = first.start(ServerConfig::new()).await?;
    keyed_instance(&source, "keyed").await?;
    let file = first.path().join("backup.tar");
    std::fs::write(&file, backup::download(&source).await?)?;
    let root = TestRoot::new()?;
    backup::restore_with(&file, &root.database(), backup::Passphrase::Without).await?;
    let mut app = start(&root).await?;
    // A key file that goes missing later leaves its secrets unreadable.
    keyed_instance(&app, "later").await?;
    app.shutdown().await?;
    std::fs::remove_file(root.path().join("data/state.sqlite.provider-key"))?;
    app.restart().await?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    std::fs::create_dir_all(&artifacts)?;
    browser::smoke("backup", async |page: &Browser| {
        page.goto(&app.url("/settings/backup")).await?;
        page.find("heading", "Backup & restore").await?;
        page.wait_text("Enter these secrets again").await?;
        page.wait_text("keyed: OPENAI_API_KEY").await?;
        page.wait_text("the key file state.sqlite.provider-key is missing")
            .await?;
        page.wait_text("in all: database").await?;
        capture_themes(page, &artifacts, "backup").await?;

        page.click("button", "Clear and enter again").await?;
        page.click("button", "Clear").await?;
        page.wait_text("later: OPENAI_API_KEY").await?;
        page.wait_no_text("cannot be read").await?;
        page.click("button", "Dismiss").await?;
        page.wait_no_text("Enter these secrets again").await?;

        page.click("button", "Create backup").await?;
        let dialog = page.find("dialog", "Create backup").await?;
        page.click("button", "Show").await?;
        page.fill("textbox", "Passphrase", "correct horse battery")
            .await?;
        page.fill("textbox", "Confirm passphrase", "correct horse")
            .await?;
        page.click("button", "Download backup").await?;
        page.wait_text("The passphrases do not match.").await?;
        capture_themes(page, &artifacts, "backup-dialog").await?;
        page.fill("textbox", "Confirm passphrase", "correct horse battery")
            .await?;
        page.click("button", "Download backup").await?;
        page.wait_text("Download started.").await?;
        let open = page.on(dialog, "function() { return this.open; }").await?;
        ensure!(open == false, "the dialog stayed open");
        page.expect_clean("backup")?;
        Ok(())
    })
    .await
}
