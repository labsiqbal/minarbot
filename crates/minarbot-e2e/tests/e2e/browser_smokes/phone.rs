//! The phone layout: pages, sheets, the bottom tabs and the phone app's Back.

use super::*;

/// The phone layout at 390 x 844: the project list with bottom tabs, a chat
/// as its own page, the details sheet, the agent menu as a bottom sheet,
/// Automations and a Settings section, all in one document and none wider
/// than the screen. `minarbot:back` is the phone app's Back button and
/// `minarbot:open` its notification tap.
#[tokio::test]
async fn phone_layout_pages_sheets_and_back() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    browser::smoke("phone", async |page: &Browser| {
        page.phone(390, 844).await?;
        page.goto(&app.url("/")).await?;
        mark_document(page).await?;
        page.find("navigation", "Projects").await?;
        let tabs = page.find("navigation", "Main").await?;
        fits(page, "projects list").await?;
        page.click_element(page.find_in("link", "Agents", Some(tabs)).await?).await?;
        let agents = page.find("navigation", "Choose agent").await?;
        fits(page, "agent list").await?;
        let rows = page.query("link", None, Some(agents)).await?;
        let (row, _) = rows.iter().find(|(_, name)| name.contains("Smoke Agent")).ok_or_else(|| format!("agent rows: {rows:?}"))?;
        page.click_element(*row).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.gone("navigation", "Main").await?;
        page.find("button", "Back").await?;
        fits(page, "chat").await?;
        page.click("button", "Show details").await?;
        let panel = page.find("dialog", "Conversation panel").await?;
        full_screen(page, panel, "details sheet").await?;
        page.click("button", "Close details").await?;
        page.gone("dialog", "Conversation panel").await?;
        page.evaluate("document.querySelector('.chat__pill').click()").await?;
        let menu = page.find("navigation", "Menu Smoke Agent").await?;
        until_value("agent menu as a bottom sheet", || async {
            page.on(menu, "function() { const box = this.getBoundingClientRect(); return [box.left, Math.round(box.right), Math.round(box.bottom)]; }").await
        }, |sheet| sheet == &json!([0, 390, 844])).await?;
        ensure!(phone_back(page).await?, "Back did not close the agent menu");
        page.gone("navigation", "Menu Smoke Agent").await?;
        fits(page, "chat after the menu").await?;
        page.click("button", "Back").await?;
        page.find("navigation", "Choose agent").await?;
        page.find("navigation", "Main").await?;

        // Settings over the agent list, then Automations from its tabs.
        page.click("link", "Settings").await?;
        let list = page.find("navigation", "Settings").await?;
        page.find_in("button", "General", Some(list)).await?;
        fits(page, "Settings over the agent list").await?;
        page.click("link", "Automations").await?;
        page.find("heading", "Routines").await?;
        page.find("navigation", "Automations").await?;
        fits(page, "Routines").await?;
        page.click("link", "Workflows").await?;
        page.find("heading", "Workflows").await?;
        fits(page, "Workflows").await?;

        page.click("link", "Settings").await?;
        let list = page.find("navigation", "Settings").await?;
        fits(page, "Settings list").await?;
        // The keyboard covers the tabs while a field has focus.
        let search = page.find("searchbox", "Search settings").await?;
        page.on(search, "function() { this.focus(); }").await?;
        page.gone("navigation", "Main").await?;
        page.on(search, "function() { this.blur(); }").await?;
        page.find("navigation", "Main").await?;
        page.click_element(page.find_in("button", "General", Some(list)).await?)
            .await?;
        page.find("heading", "General").await?;
        page.gone("navigation", "Settings").await?;
        fits(page, "General").await?;
        page.click("button", "Settings").await?;
        page.find("navigation", "Settings").await?;

        // Back steps through the app's own history: the list came from Workflows.
        ensure!(phone_back(page).await?, "Back was not handled");
        page.gone("navigation", "Settings").await?;
        page.find("heading", "Workflows").await?;

        // A tapped notification opens its route in the app.
        let opened = page
            .evaluate(
                "!window.dispatchEvent(new CustomEvent('minarbot:open', { detail: '/routines', cancelable: true }))",
            )
            .await?;
        ensure!(opened == json!(true), "minarbot:open was not handled");
        page.find("heading", "Routines").await?;
        same_document(page, "phone journey").await?;
        page.expect_clean("phone journey")?;
        Ok(())
    })
    .await
}

/// The phone app's Back button: true when the web client handled it.
pub(super) async fn phone_back(page: &Browser) -> Result<bool> {
    Ok(page
        .evaluate("!window.dispatchEvent(new CustomEvent('minarbot:back', { cancelable: true }))")
        .await?
        == json!(true))
}

async fn setup_paired_machine(
    app: &Server,
    remote: &Server,
    name: &str,
    agent_name: &str,
    project_name: &str,
) -> Result<()> {
    use crate::pr_support::{call, first_machine, pair};
    use minarbot_testkit::providers::{fake_instance, AgentSpec};

    remote
        .post_expect(
            "/api/environment",
            json!({"id": new_id(), "name": name}),
            200,
        )
        .await?;
    fake_instance(remote, "peer-claude", Fake::Claude).await?;
    let agent = AgentSpec::new(agent_name)
        .field("model", CLAUDE_MODELS[0])
        .instance("peer-claude")
        .create(remote)
        .await?;
    let agent_id = agent["id"].as_str().ok_or("peer agent id")?.to_owned();
    remote
        .post_expect(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": project_name,
                "members": [{"agent": agent_id, "write": false}]
            }),
            200,
        )
        .await?;
    let (machine, ..) = pair(app, remote).await?;
    let machine_id = machine["id"].as_str().ok_or("machine id")?.to_owned();
    let app_on_remote = first_machine(remote).await?;
    call(
        remote,
        "/api/machines/agent-access",
        Some(json!({"id": new_id(), "environmentId": app_on_remote["id"], "allowed": true})),
        200,
    )
    .await?;
    until_value(
        format!("agent access on {name}"),
        || async {
            let list = app.get("/api/machines").await?;
            Ok(list["machines"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["id"] == machine_id))
                .cloned()
                .unwrap_or(Value::Null))
        },
        |row| row["status"] == "online" && row["agentAccess"] == true,
    )
    .await?;
    Ok(())
}

async fn assert_no_crash(page: &Browser, step: &str) -> Result<()> {
    page.expect_clean(step)?;
    if let Some(screen) = page.crash_screen().await? {
        return Err(format!("{step}: crash screen shown: {screen}").into());
    }
    Ok(())
}

async fn tap(page: &Browser, element: Element) -> Result<()> {
    let point = page
        .on(
            element,
            "function() {
        this.scrollIntoView({block: 'nearest', inline: 'nearest'});
        const rect = this.getBoundingClientRect();
        return {x: rect.x + rect.width / 2, y: rect.y + rect.height / 2};
    }",
        )
        .await?;
    page.call(
        "Input.dispatchTouchEvent",
        json!({"type": "touchStart", "touchPoints": [point]}),
    )
    .await?;
    page.call(
        "Input.dispatchTouchEvent",
        json!({"type": "touchEnd", "touchPoints": []}),
    )
    .await?;
    Ok(())
}

async fn tap_tab(page: &Browser, name: &str) -> Result<()> {
    let tabs = page.find("navigation", "Main").await?;
    tap(page, page.find_in("link", name, Some(tabs)).await?).await
}

async fn phone_projects_on(page: &Browser, device: &str, project: &str) -> Result<()> {
    let list = page.find("navigation", "Projects").await?;
    page.find_in("button", project, Some(list)).await?;
    assert_eq!(
        page.evaluate("document.title").await?,
        "Projects · Minarbot"
    );
    let tabs = page.find("navigation", "Main").await?;
    let tab = page.find_in("link", "Projects", Some(tabs)).await?;
    assert_eq!(
        page.on(
            tab,
            "function() { return this.getAttribute('aria-current') }"
        )
        .await?,
        "page",
        "Projects should stay active on {device}"
    );
    let devices = page.find("group", "Devices").await?;
    let chip = page.find_in("button", device, Some(devices)).await?;
    assert_eq!(
        page.on(
            chip,
            "function() { return this.getAttribute('aria-pressed') }"
        )
        .await?,
        "true",
        "selected device in Projects"
    );
    let names = page
        .query("button", None, Some(list))
        .await?
        .into_iter()
        .map(|(_, name)| name)
        .filter(|name| name.contains(" Project") && !name.starts_with("Menu "))
        .collect::<Vec<_>>();
    assert_eq!(names, [project], "projects on {device}");
    assert_no_crash(page, &format!("Projects on {device}")).await
}

/// The phone's device filter stays on Projects. Agents follows the same device
/// and the return trip must restore that device's projects even after a slow load.
#[tokio::test(flavor = "multi_thread")]
async fn phone_switching_devices_keeps_projects_and_returns_from_agents() -> Result<()> {
    use minarbot_testkit::{providers::AgentSpec, server::Servers};

    let slots = Servers::reserve(3).await?;
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start_in(
            &slots,
            ServerConfig::new()
                .real_clock()
                .option("dist", dist)
                .option("machines", json!({"healthIntervalMs": 120_000})),
        )
        .await?;
    seed_instance(&app, &root, &model).await?;
    let local_agent = AgentSpec::new("Studio Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let local_agent_id = local_agent["id"].as_str().ok_or("local agent id")?;
    app.post_expect(
        "/api/environment",
        json!({"id": new_id(), "name": "Studio"}),
        200,
    )
    .await?;
    app.post_expect(
        "/api/projects",
        json!({
            "id": new_id(),
            "name": "Studio Project",
            "members": [{"agent": local_agent_id, "write": false}]
        }),
        200,
    )
    .await?;

    let workshop_root = TestRoot::new()?;
    let workshop = workshop_root
        .start_in(
            &slots,
            ServerConfig::new()
                .real_clock()
                .executable("claude", fakes::path(Fake::Claude)?),
        )
        .await?;
    let lab_root = TestRoot::new()?;
    let lab = lab_root
        .start_in(
            &slots,
            ServerConfig::new()
                .real_clock()
                .executable("claude", fakes::path(Fake::Claude)?),
        )
        .await?;

    setup_paired_machine(
        &app,
        &workshop,
        "Workshop",
        "Workshop Agent",
        "Workshop Project",
    )
    .await?;
    setup_paired_machine(&app, &lab, "Lab", "Lab Agent", "Lab Project").await?;

    browser::smoke("phone-device-switch", async |page: &Browser| {
        page.phone(390, 844).await?;
        page.goto(&app.url("/")).await?;
        mark_document(page).await?;
        let list = page.find("navigation", "Projects").await?;
        let devices = page.find("group", "Devices").await?;
        page.find_in("button", "Workshop", Some(devices)).await?;
        page.find_in("button", "Lab", Some(devices)).await?;
        // Leave a room with its environment lookup still in flight, then
        // let the reply arrive after switching to a paired device.
        page.pause_requests("*/api/environment").await?;
        tap(
            page,
            page.find_in("link", "# general in Studio Project", Some(list))
                .await?,
        )
        .await?;
        page.find("button", "Back").await?;
        until("conversation environment lookup", || async {
            Ok((!page.paused().is_empty()).then_some(()))
        })
        .await?;
        ensure!(
            phone_back(page).await?,
            "Back did not leave the loading room"
        );
        page.find("navigation", "Projects").await?;
        assert_no_crash(page, "initial phone projects list").await?;

        for (index, chip) in ["Workshop", "Lab", "Workshop"].into_iter().enumerate() {
            let devices = page.find("group", "Devices").await?;
            tap(page, page.find_in("button", chip, Some(devices)).await?).await?;
            let project = format!("{chip} Project");
            phone_projects_on(page, chip, &project).await?;
            tap_tab(page, "Agents").await?;
            page.find("heading", &format!("Agents on {chip}")).await?;
            if index == 0 {
                page.stop_pausing().await?;
            }
            // Wait for the remote Chief of Staff card to mount so the board's
            // reactive remote subscriptions are active before leaving.
            page.find("link", &format!("Vulp on {chip}")).await?;
            assert_no_crash(page, &format!("Agents on {chip}")).await?;
            tap_tab(page, "Projects").await?;
            phone_projects_on(page, chip, &project).await?;
        }
        let room = page.find("link", "# general in Workshop Project").await?;
        let path = page.on(room, "function() { return this.pathname }").await?;
        ensure!(
            path.as_str()
                .is_some_and(|url| url.starts_with("/machines/")),
            "remote section missing its machine"
        );
        tap(page, room).await?;
        page.find("textbox", "Message #general").await?;
        assert_eq!(page.evaluate("location.pathname").await?, path);
        tap(page, page.find("button", "Back").await?).await?;
        phone_projects_on(page, "Workshop", "Workshop Project").await?;
        // A menu that needs mouse hover is unreachable on a touchscreen.
        let menu = page.find("button", "Menu project Workshop Project").await?;
        ensure!(
            page.on(
                menu,
                "function() { return this.checkVisibility({checkOpacity: true}) }"
            )
            .await?
                == true,
            "project menu is invisible without hover"
        );
        tap(page, menu).await?;
        tap(page, page.find("menuitem", "Open project").await?).await?;
        page.find("button", "Manage members & folders").await?;
        fits(page, "paired project").await?;
        tap(page, page.find("button", "Back").await?).await?;
        phone_projects_on(page, "Workshop", "Workshop Project").await?;
        tap_tab(page, "Agents").await?;
        let filters = page.find("group", "Filter agents by device").await?;
        tap(page, page.find_in("button", "Lab", Some(filters)).await?).await?;
        page.find("heading", "Agents on Lab").await?;
        tap_tab(page, "Projects").await?;
        phone_projects_on(page, "Lab", "Lab Project").await?;
        let devices = page.find("group", "Devices").await?;
        tap(
            page,
            page.find_in("button", "This device", Some(devices)).await?,
        )
        .await?;
        phone_projects_on(page, "This device", "Studio Project").await?;
        let devices = page.find("group", "Devices").await?;
        tap(page, page.find_in("button", "All", Some(devices)).await?).await?;
        let list = page.find("navigation", "Projects").await?;
        for project in [
            "Studio Project",
            "Workshop Project Workshop",
            "Lab Project Lab",
        ] {
            page.find_in("button", project, Some(list)).await?;
        }

        // Phone: leaving a paired machine's Agents page via the Automations tab,
        // and leaving This device's Agents page via the Projects tab.
        let devices = page.find("group", "Devices").await?;
        tap(page, page.find_in("button", "Lab", Some(devices)).await?).await?;
        phone_projects_on(page, "Lab", "Lab Project").await?;
        tap_tab(page, "Agents").await?;
        page.find("heading", "Agents on Lab").await?;
        page.find("link", "Vulp on Lab").await?;
        tap_tab(page, "Automations").await?;
        page.find("heading", "Routines").await?;
        assert_no_crash(page, "Lab -> Automations tab").await?;

        // The device chosen for the agents stays chosen, and is shown, there.
        let devices = page.find("group", "Devices").await?;
        page.find_in("button", "Lab", Some(devices)).await?;
        tap(
            page,
            page.find_in("button", "This device", Some(devices)).await?,
        )
        .await?;
        page.find("heading", "Routines").await?;

        tap_tab(page, "Agents").await?;
        page.find("heading", "Agents on This device").await?;
        tap_tab(page, "Projects").await?;
        phone_projects_on(page, "This device", "Studio Project").await?;
        assert_no_crash(page, "This device Agents -> Projects tab").await?;

        // Desktop sidebar & Quick Switcher neighbouring paths.
        page.call("Emulation.clearDeviceMetricsOverride", json!({}))
            .await?;
        page.call(
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled": false}),
        )
        .await?;
        let devices = page.find("group", "Devices").await?;
        page.click_element(page.find_in("button", "Workshop", Some(devices)).await?)
            .await?;
        page.find("heading", "Agents on Workshop").await?;
        page.find("link", "Vulp on Workshop").await?;
        page.click("button", "Routines").await?;
        page.find("heading", "Routines").await?;
        assert_no_crash(page, "desktop Workshop Agents -> Routines").await?;

        for (query, option, heading) in [
            (
                "Agents on Workshop",
                "Agents on Workshop Workshop",
                "Agents on Workshop",
            ),
            ("Agents on Lab", "Agents on Lab Lab", "Agents on Lab"),
            (
                "All agents",
                "Agents All agents & live cards",
                "Agents on This device",
            ),
            (
                "Agents on Workshop",
                "Agents on Workshop Workshop",
                "Agents on Workshop",
            ),
        ] {
            page.click("button", "Quick switcher (Ctrl/Cmd+K)").await?;
            page.fill("combobox", "Jump to", query).await?;
            page.click("option", option).await?;
            page.find("heading", heading).await?;
            assert_no_crash(page, &format!("quick switcher -> {heading}")).await?;
        }
        let devices = page.find("group", "Devices").await?;
        page.click_element(page.find_in("button", "This device", Some(devices)).await?)
            .await?;
        page.find("heading", "Agents on This device").await?;
        assert_no_crash(page, "desktop Workshop -> This device").await?;

        same_document(page, "phone device switching").await?;
        Ok(())
    })
    .await
}
