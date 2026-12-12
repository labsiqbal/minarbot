//! An open project must not keep showing grants that changed on the other machine.
use super::*;

async fn open_while_loading_chief(page: &Browser) -> Result<()> {
    // Hold the profile lookup so both layouts are observable even on loopback.
    page.call(
        "Fetch.enable",
        json!({"patterns":[{"urlPattern":"*/forward/agents"}]}),
    )
    .await?;
    page.click("link", "Open workspace").await?;
    page.find("link", "Providers on Workshop").await?;
    let button = page.find("button", "New project").await?;
    let aim = page
        .on(
            button,
            r#"function() {
        const rect = this.getBoundingClientRect();
        return [rect.left + rect.width / 2, rect.top + rect.height / 2];
    }"#,
        )
        .await?;
    page.call("Fetch.disable", json!({})).await?;
    page.find("link", "Aster Chief of Staff").await?;
    let hit =
        format!(r#"function() {{ return this.contains(document.elementFromPoint(...{aim})); }}"#);
    ensure!(
        page.on(button, &hit).await? == true,
        "New project moved away from the pointer when the Chief of Staff loaded"
    );
    Ok(())
}

async fn permission(page: &Browser, expected: &str) -> Result<()> {
    until_value(
        format!("project shows {expected}"),
        || page.evaluate(
            "Array.from(document.querySelectorAll('.project-home .k-badge'), b => b.textContent).find(t => ['Can edit','Read only'].includes(t)) || ''",
        ),
        |value| value == expected,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn open_project_follows_permissions_without_replacing_a_draft() -> Result<()> {
    paired("remote-project-live", true, async |page, other, _| {
        other.click("button", "Close settings").await?;
        open_while_loading_chief(page).await?;
        page.click("button", "New project").await?;
        page.find("heading", "New project on Workshop").await?;
        page.fill("textbox", "Project name", "Shared review")
            .await?;
        page.click("button", "Add folder").await?;
        page.select("Add project member", "Ezra").await?;
        page.select("Access for Ezra", "Can edit").await?;
        page.click("button", "Create project").await?;
        page.click("button", "Grant write access").await?;
        page.find("textbox", "Message #general").await?;
        for p in [page, other] {
            p.click("button", "Menu project Shared review").await?;
            p.click("menuitem", "Open project").await?;
            permission(p, "Can edit").await?;
        }
        other.click("button", "Manage members & folders").await?;
        other
            .fill("textbox", "Description", "Keep this draft")
            .await?;
        page.click("button", "Manage members & folders").await?;
        page.select("Access for Ezra", "Read only").await?;
        page.click("button", "Save project").await?;
        page.gone("button", "Save project").await?;
        permission(page, "Read only").await?;
        until_value(
            "access in the host's open editor",
            || {
                other.evaluate(
                    "document.querySelector('select[id^=edit-project-access-]')?.value || ''",
                )
            },
            |value| value == "read",
        )
        .await?;
        permission(other, "Read only").await?;
        let description = other.find("textbox", "Description").await?;
        ensure!(
            other
                .on(description, "function() { return this.value; }")
                .await?
                == "Keep this draft",
            "lost a draft when the member's access changed"
        );
        capture(other, "project-live-draft").await?;
        other.click("button", "Save project").await?;
        other.gone("button", "Save project").await?;
        permission(other, "Read only").await?;
        page.wait_text("Keep this draft").await?;
        permission(page, "Read only").await?;

        page.wait_text("Source control").await?;
        page.click("link", "Settings").await?;
        settings::selected(page, "Workshop").await?;
        until_value(
            "background source control stopped while Settings is open",
            || page.evaluate("document.querySelector('.source-control') === null"),
            |stopped| *stopped == true,
        )
        .await?;
        page.click("button", "Close settings").await?;
        page.wait_text("Source control").await?;
        other.click("link", "Pair a machine").await?;
        other.click("button", "Open Studio").await?;
        other.click("switch", "Agent access").await?;
        page.find("link", "View machine access").await?;
        page.wait_text("Agent access is off on Workshop").await?;
        page.gone("button", "Manage members & folders").await?;
        page.wait_no_text("Keep this draft").await?;
        capture(page, "project-live-blocked").await?;
        page.phone(375, 812).await?;
        page.find("link", "View machine access").await?;
        fits(page, "blocked project on a phone").await?;
        capture(page, "project-live-phone").await?;
        page.click("link", "View machine access").await?;
        page.find("dialog", "Workshop").await?;
        page.wait_text("select Studio and turn on Agent access")
            .await?;
        page.key("Escape").await?;
        page.gone("dialog", "Workshop").await?;
        page.key("Escape").await?;
        page.gone("heading", "Machines").await?;
        page.find("link", "View machine access").await?;
        other.click("switch", "Agent access").await?;
        page.wait_text("Keep this draft").await?;
        permission(page, "Read only").await?;
        same_document(page, "restoring access to the open remote project").await?;
        same_document(other, "saving with the new permission on the host").await?;
        Ok(())
    })
    .await
}
