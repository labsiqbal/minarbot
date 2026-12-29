//! The selected machine owns the whole form, through navigation and reloads.
use super::*;

async fn value(page: &Browser, role: &str, name: &str, expected: &str) -> Result<()> {
    until(format!("{name} displays {expected}"), || async {
        let Some((field, _)) = page.query(role, Some(name), None).await?.first().cloned() else {
            return Ok(None);
        };
        let value = page
            .on(
                field,
                "function() { return this.disabled ? null : this.value; }",
            )
            .await?;
        Ok((value == expected).then_some(()))
    })
    .await
}

pub(super) async fn selected(page: &Browser, expected: &str) -> Result<()> {
    until(format!("settings target is {expected}"),||async {
        let name = page.evaluate("document.querySelector('.app-settings__target select')?.selectedOptions[0]?.label || ''").await?;
        Ok((name == expected).then_some(()))
    }).await
}

async fn save_during_version_check(page: &Browser) -> Result<()> {
    // The version check can finish after the pointer is already on Save.
    until("provider version request", || async {
        Ok((!page.paused().is_empty()).then_some(()))
    })
    .await?;
    let save = page.find("button", "Save changes").await?;
    let point = page
        .on(
            save,
            "function() {
                this.scrollIntoView({block: 'center'});
                const box = this.getBoundingClientRect();
                return {x: box.left + box.width / 2, y: box.top + box.height / 2};
            }",
        )
        .await?;
    for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": point["x"], "y": point["y"],
                   "button": "left", "buttons": buttons, "clickCount": 1}),
        )
        .await?;
        if kind == "mouseMoved" {
            page.stop_pausing().await?;
            page.wait_text("Update available:").await?;
        }
    }
    page.wait_text("Saved").await
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_edits_only_the_selected_machine_even_after_reload() -> Result<()> {
    paired("owner-settings", true, async |page, other, _| {
        page.select("Settings for", "Workshop").await?;
        page.find("heading", "Machine").await?;
        value(page, "textbox", "Name", "Workshop").await?;
        page.wait_text("Logical cores").await?;
        page.gone("button", "Add machine").await?;
        page.find("button", "Backup & restore").await?;
        page.find("button", "Vault").await?;
        capture(page, "settings-owner").await?;
        page.fill("textbox", "Name", "Workshop West").await?;
        page.click("button", "Save name").await?;
        page.wait_text("Machine name saved.").await?;
        selected(page, "Workshop West").await?;
        other.click("button", "Resources").await?;
        value(other, "textbox", "Name", "Workshop West").await?;
        other.key("Escape").await?;
        other.gone("dialog", "This device").await?;
        page.click("button", "General").await?;
        page.gone("heading", "Notifications").await?;
        value(page, "combobox", "Time zone", "").await?;
        page.select("Time zone", "Asia/Tokyo").await?;
        value(page, "combobox", "Time zone", "Asia/Tokyo").await?;
        page.reload().await?;
        selected(page, "Workshop West").await?;
        value(page, "combobox", "Time zone", "Asia/Tokyo").await?;
        other.click("button", "General").await?;
        value(other, "combobox", "Time zone", "Asia/Tokyo").await?;
        page.select("Settings for", "This device").await?;
        page.find("heading", "Notifications").await?;
        value(page, "combobox", "Time zone", "").await?;
        page.click("button", "Machines").await?;
        page.click("button", "Resources").await?;
        value(page, "textbox", "Name", "Studio").await?;
        page.key("Escape").await?;
        page.gone("dialog", "This device").await?;
        page.select("Settings for", "Workshop West").await?;
        page.pause_requests("*/forward/provider-instances/cli-updates")
            .await?;
        page.click("button", "Providers").await?;
        page.find("textbox", "Display name").await?;
        page.find("link", "Decision model settings").await?;
        page.fill("textbox", "Display name", "Workshop Claude")
            .await?;
        save_during_version_check(page).await?;
        other.click("button", "Providers").await?;
        value(other, "textbox", "Display name", "Workshop Claude").await?;
        page.click("button", "Usage").await?;
        page.find("heading", "Call history").await?;
        page.select("Settings for", "This device").await?;
        page.click("button", "Providers").await?;
        page.find("link", "Decision model settings").await?;
        let display = page.find("textbox", "Display name").await?;
        ensure!(
            page.on(display, "function() { return this.value; }")
                .await?
                != "Workshop Claude",
            "local provider changed"
        );
        other.select("Settings for", "Studio").await?;
        other.click("button", "Machines").await?;
        value(other, "textbox", "Name", "Studio").await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_keeps_target_then_blocks_settings_on_revocation_and_disconnect() -> Result<()> {
    paired_with(
        "owner-phone",
        true,
        2000,
        |host| host,
        async |page, other, host| {
            page.select("Settings for", "Workshop").await?;
            page.click("button", "General").await?;
            value(page, "combobox", "Time zone", "").await?;
            page.phone(375, 812).await?;
            page.click("button", "Settings").await?;
            selected(page, "Workshop").await?;
            fits(page, "remote settings list").await?;
            capture(page, "settings-phone").await?;
            page.click("button", "Providers").await?;
            page.find("textbox", "Display name").await?;
            fits(page, "remote provider settings").await?;
            page.click("link", "Settings").await?;
            selected(page, "Workshop").await?;
            page.click("button", "Machines").await?;
            value(page, "textbox", "Name", "Workshop").await?;
            fits(page, "machine settings on phone").await?;
            capture(page, "settings-machine-phone").await?;
            other.click("button", "Open Studio").await?;
            other.click("switch", "Agent access").await?;
            page.wait_text("Agent access is off on this machine")
                .await?;
            page.gone("textbox", "Name").await?;
            other.click("switch", "Agent access").await?;
            value(page, "textbox", "Name", "Workshop").await?;
            page.wait_text("Logical cores").await?;
            page.expect_clean("before disconnecting Workshop")?;
            other.goto("about:blank").await?;
            host.shutdown().await?;
            page.wait_text("This machine is offline").await?;
            page.gone("textbox", "Name").await?;
            page.click("button", "Switch to this device").await?;
            page.find("heading", "Notifications").await?;
            page.call("Emulation.clearDeviceMetricsOverride", json!({}))
                .await?;
            page.call(
                "Emulation.setTouchEmulationEnabled",
                json!({"enabled":false}),
            )
            .await?;
            page.find("button", "Close settings").await?;
            page.key("Escape").await?;
            page.gone("heading", "Notifications").await?;
            page.find("textbox", "Message Orion").await?;
            page.find("dialog", "Conversation panel").await?;
            Ok(())
        },
    )
    .await
}
