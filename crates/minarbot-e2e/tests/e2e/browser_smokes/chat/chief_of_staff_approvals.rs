//! Chief of Staff permissions in headless Chrome: profile offers the same
//! Permission access choices as other agents (defaulting to full access with
//! zero approval cards), and picking a stricter setting raises an approval
//! card in chat whose Allow / Decline decision is respected.

use super::*;
use minarbot_testkit::fakes::{self, Fake};

const CHIEF_OF_STAFF: &str = "00000000-0000-4000-8000-000000000005";

#[tokio::test]
async fn chief_of_staff_full_access_default_and_stricter_approval_card_in_chat() -> Result<()> {
    let root = TestRoot::new()?;
    let codex = fakes::install(Fake::Codex, &root.dir("bin")?, "fake-codex")?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .executable("codex", &codex),
        )
        .await?;

    let agents = app.get("/api/agents").await?;
    let guide = &agents["guide"];
    ensure!(
        guide["id"] == CHIEF_OF_STAFF,
        "Chief of Staff missing: {agents}"
    );
    let rev = guide["revision"].as_i64().unwrap_or(1);
    app.post_expect(
        &format!("/api/agents/{CHIEF_OF_STAFF}/edit"),
        json!({
            "id": new_id(),
            "revision": rev,
            "name": guide["name"],
            "model": "fixture",
            "instructions": "",
            "hostShell": true,
            "providerInstance": "codex"
        }),
        200,
    )
    .await?;

    browser::smoke("chief-of-staff-approvals", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{CHIEF_OF_STAFF}")))
            .await?;

        // 1. Default setting (Bypass): writing outside its folder finishes with zero approval cards.
        let composer = page.find("textbox", "Message Vulp").await?;
        page.fill_element(composer, "OUTSIDE_FILE").await?;
        page.key("Enter").await?;
        page.wait_text("finished").await?;
        page.gone("button", "Allow once").await?;

        // 2. Profile offers the standard Permission access choices; switch to Ask.
        page.click("button", "Edit profile").await?;
        page.click("tab", "Model").await?;
        let perm = page.find("combobox", "Permission access").await?;
        ensure!(
            page.on(perm, "function() { return this.value; }").await? == "bypass",
            "Chief of Staff should default to bypass"
        );
        page.select("Permission access", "Ask before sensitive actions")
            .await?;
        page.wait_text("Shows an approval prompt").await?;
        page.click("button", "Save changes").await?;
        page.gone("tab", "Model").await?;

        // 3. With Ask selected, a command approval card appears with Allow once, Always allow, and Don't allow.
        let composer = page.find("textbox", "Message Vulp").await?;
        page.fill_element(composer, "APPROVE").await?;
        page.key("Enter").await?;
        page.wait_text("Run command outside sandbox?").await?;
        page.wait_text("echo hello").await?;
        page.find("button", "Allow once").await?;
        page.find("button", "Always allow for this agent + command prefix")
            .await?;
        page.find("button", "Don't allow").await?;
        page.click("button", "Allow once").await?;
        page.wait_text("Run echo hello finished").await?;
        page.wait_text("1 permission granted (Allowed once)")
            .await?;

        // 4. With Ask selected, a write outside its folder raises one card and Decline is respected.
        let composer = page.find("textbox", "Message Vulp").await?;
        page.fill_element(composer, "OUTSIDE_FILE").await?;
        page.key("Enter").await?;
        page.wait_text("Allow requested access?").await?;
        page.click("button", "Don't allow").await?;
        page.wait_text("1 permission denied (Not allowed)").await?;
        Ok(())
    })
    .await
}
