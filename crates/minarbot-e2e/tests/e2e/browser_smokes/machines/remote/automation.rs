//! Routines, workflows and the calendar cover all of the owner's machines.
use super::*;

async fn pick(page: &Browser, field: &str, option: &str) -> Result<()> {
    page.click("combobox", field).await?;
    page.click("option", option).await
}

/// Opens `entry` of the menu over Ezra's chat.
async fn from_menu(page: &Browser, entry: &str) -> Result<()> {
    page.evaluate("document.querySelector('.chat__pill').click()")
        .await?;
    let menu = page.find("navigation", "Menu Ezra").await?;
    page.click_element(page.find_in("link", entry, Some(menu)).await?)
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn automations_of_another_machine_open_and_change_from_this_one() -> Result<()> {
    paired("remote-automation", true, async |page, other, _| {
        for p in [page, other] {
            p.click("button", "Close settings").await?;
        }

        // Studio has no agent of its own: the only choice is Workshop's.
        page.click("button", "Routines").await?;
        page.click("button", "New routine").await?;
        page.find("dialog", "New routine").await?;
        page.fill("textbox", "Name", "Morning brief").await?;
        page.fill("textbox", "Instructions", "Say good morning")
            .await?;
        pick(page, "Trigger", "Manual").await?;
        capture(page, "remote-routine-form").await?;
        page.click("button", "Save routine").await?;
        page.gone("dialog", "New routine").await?;
        page.find("button", "Morning brief").await?;
        page.wait_text("Ezra").await?;
        capture(page, "remote-routines").await?;
        other.click("button", "Routines").await?;
        other.find("button", "Morning brief").await?;

        // It runs there, and its run opens here.
        page.click("button", "Morning brief").await?;
        page.click("button", "Run now").await?;
        page.click("button", "Open run").await?;
        page.wait_text("Say good morning").await?;
        capture(page, "remote-routine-run").await?;
        page.click("button", "Back to Morning brief").await?;
        page.click("button", "Pause").await?;
        page.find("button", "Resume").await?;
        page.click("button", "Back to Routines").await?;

        page.click("button", "Automation calendar").await?;
        page.click("button", "Add automation").await?;
        page.fill("textbox", "Name", "Weekly review").await?;
        page.fill("textbox", "Prompt", "Review the week").await?;
        pick(page, "Schedule", "Every day").await?;
        // Save waits for the next runs to be worked out.
        let save = page.find("button", "Save schedule").await?;
        until("the schedule to be ready", || async {
            let disabled = page.on(save, "function() { return this.disabled; }");
            Ok((disabled.await? == false).then_some(()))
        })
        .await?;
        page.click_element(save).await?;
        page.gone("dialog", "Add to calendar").await?;
        page.wait_text("Weekly review").await?;
        capture(page, "remote-calendar").await?;
        other.find("button", "Weekly review").await?;

        page.click("button", "Workflows").await?;
        page.click("button", "New workflow").await?;
        page.click("button", "Continue").await?;
        page.fill("textbox", "Workflow name", "Release notes")
            .await?;
        page.fill("textbox", "Step instructions", "Write the release notes")
            .await?;
        page.click("button", "Save workflow").await?;
        page.find("button", "Run version 1").await?;
        capture(page, "remote-workflow").await?;
        other.click("button", "Workflows").await?;
        other.wait_text("Release notes").await?;

        // The sidebar's device choice decides what the pages show.
        page.click("button", "Routines").await?;
        page.find("button", "Weekly review").await?;
        page.click("button", "This device").await?;
        page.wait_text("No routines yet").await?;
        page.click("button", "Workshop").await?;
        page.find("button", "Weekly review").await?;
        page.phone(390, 844).await?;
        page.find("button", "New routine").await?;
        fits(page, "routines of another machine on a phone").await?;
        capture(page, "remote-routines-phone").await?;
        for (tab, name) in [
            ("Workflows", "remote-workflows-phone"),
            ("Calendar", "remote-calendar-phone"),
        ] {
            page.click("link", tab).await?;
            let devices = page.find("group", "Devices").await?;
            page.find_in("button", "Workshop", Some(devices)).await?;
            fits(page, name).await?;
            capture(page, name).await?;
        }
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_agents_chat_opens_its_automations() -> Result<()> {
    paired("remote-automation-chat", true, async |page, _, _| {
        page.click("link", "Open workspace").await?;
        page.click("link", "Ezra on Workshop").await?;
        page.find("textbox", "Message Ezra").await?;
        from_menu(page, "Workflows").await?;
        page.find("button", "New workflow").await?;
        page.click("button", "Back to Ezra").await?;
        page.find("textbox", "Message Ezra").await?;
        from_menu(page, "New routine").await?;
        page.find("dialog", "New routine").await?;
        page.fill("textbox", "Name", "Inbox check").await?;
        page.fill("textbox", "Instructions", "Check the inbox")
            .await?;
        pick(page, "Trigger", "Manual").await?;
        page.click("button", "Save routine").await?;
        page.gone("dialog", "New routine").await?;
        page.find("button", "Inbox check").await?;
        same_document(page, "a remote agent's automations").await
    })
    .await
}
