//! Two clean installations. All setup and permissions go through their screens.
use super::*;
use minarbot_testkit::{
    http_stub::{HttpStub, StubResponse},
    server::start_pair,
};

mod automation;
mod chief_of_staff;
mod computer;
mod projects;
mod settings;

async fn capture(page: &Browser, name: &str) -> Result<()> {
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    // A dismissed sheet can leave an unresolved animation promise in Chrome.
    // Only transitions still running should delay a screenshot.
    until_value(
        "visible transitions to settle",
        || {
            page.evaluate(
                r#"document.getAnimations().some(a =>
            a.playState === 'running' && a.effect?.getComputedTiming().iterations !== Infinity
        )"#,
            )
        },
        |running| *running == false,
    )
    .await?;
    page.evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))").await?;
    page.screenshot(&artifacts.join(format!("{name}.png")))
        .await
}

async fn setup(page: &Browser, server: &Server, name: &str, chief: &str) -> Result<()> {
    page.goto(&server.url("/")).await?;
    page.find("heading", "Set up Minarbot").await?;
    page.find("heading", "Claude").await?;
    page.wait_text("Not authenticated").await?;
    page.click("button", "Sign in").await?;
    finish_claude_sign_in(page, "Sign in to Claude").await?;
    page.wait_text("Signed in").await?;
    continue_setup(page).await?;
    wait_models(page).await?;
    page.fill("textbox", "Chief of Staff name", chief).await?;
    page.click("button", &format!("Start chatting with {chief}"))
        .await?;
    page.find("textbox", &format!("Message {chief}")).await?;
    page.find("link", &format!("{chief} Chief of Staff"))
        .await?;
    page.find("link", "Provider configured").await?;
    mark_document(page).await?;
    page.click("link", "Machine").await?;
    page.click("button", "Resources").await?;
    page.fill("textbox", "Name", name).await?;
    page.click("button", "Save name").await?;
    page.wait_text("Machine name saved.").await?;
    page.key("Escape").await?;
    page.gone("dialog", "This device").await?;
    page.key("Escape").await?;
    page.gone("heading", "Machines").await?;
    same_document(page, "editing the machine name").await
}

async fn create_agent(page: &Browser, name: &str) -> Result<()> {
    page.fill("textbox", "Name", name).await?;
    page.find("combobox", "Model").await?;
    let button = page.find("button", "Create agent").await?;
    until("agent form ready", || async {
        Ok((page
            .on(button, "function() { return this.disabled; }")
            .await?
            == false)
            .then_some(()))
    })
    .await?;
    page.click_element(button).await?;
    page.find("textbox", &format!("Message {name}")).await?;
    Ok(())
}

async fn paired(
    name: &str,
    owned: bool,
    journey: impl AsyncFnOnce(&Browser, &Browser, &mut Server) -> Result<()>,
) -> Result<()> {
    // No periodic health check should be needed to propagate a change.
    paired_with(name, owned, 120_000, |host| host, journey).await
}

async fn paired_with(
    name: &str,
    owned: bool,
    health_ms: u64,
    host: impl FnOnce(ServerConfig) -> ServerConfig,
    journey: impl AsyncFnOnce(&Browser, &Browser, &mut Server) -> Result<()>,
) -> Result<()> {
    let registry =
        HttpStub::start(|_| StubResponse::status_json(200, &json!({"version":"2.0.0"}))).await?;
    let config = ServerConfig::new()
        .env("NPM_CONFIG_REGISTRY", registry.origin())
        .real_clock()
        .option("machines", json!({"healthIntervalMs": health_ms}))
        .option(
            "dist",
            browser::client_dist()?.to_string_lossy().into_owned(),
        )
        .executable("claude", fakes::path(Fake::Claude)?);
    let host = host(config.clone());
    let (app, mut host) = start_pair(&TestRoot::new()?, config, &TestRoot::new()?, host).await?;
    browser::smoke(name, async |page: &Browser| {
        browser::smoke(&format!("{name}-host"), async |other: &Browser| {
            setup(page, &app, "Studio", "Orion").await?;
            setup(other, &host, "Workshop", "Aster").await?;
            other.click("link", "Agents 0").await?;
            other.click("button", "New agent").await?;
            create_agent(other, "Ezra").await?;
            other.click("link", "Machine").await?;
            open_pairing_code(other).await?;
            if !owned {
                other.select("Pairing access", "Messages only").await?;
            }
            other.click("button", "Pair on this computer only").await?;
            other.find("region", "One-time pairing code").await?;
            let code = other
                .evaluate("document.querySelector('.machines-code__value').textContent")
                .await?;
            let length = if owned { 16 } else { 12 };
            ensure!(
                code.as_str().is_some_and(|code| code.len() == length),
                "unexpected code type"
            );
            let address = other.find("textbox", "Address").await?;
            let address = other
                .on(address, "function() { return this.value; }")
                .await?;
            page.click("link", "Machine").await?;
            page.click("button", "Add machine").await?;
            page.click("menuitem", "Pair machine").await?;
            page.fill(
                "textbox",
                "Address",
                address.as_str().ok_or("missing address")?,
            )
            .await?;
            page.fill(
                "textbox",
                "Pairing code",
                code.as_str().ok_or("missing code")?,
            )
            .await?;
            page.click("button", "Pair machine").await?;
            page.wait_text("Paired with Workshop.").await?;
            other.wait_text("Paired with Studio.").await?;
            other.gone("dialog", "Show pairing code").await?;
            same_document(other, "incoming pairing").await?;
            same_document(page, "outgoing pairing").await?;
            journey(page, other, &mut host).await
        })
        .await
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn new_agent_appears_on_the_open_paired_board_before_a_health_check() -> Result<()> {
    paired("remote-roster", false, async |page, other, _| {
        page.click("link", "Open workspace").await?;
        page.find("heading", "Agents on Workshop").await?;
        page.find("link", "Ezra on Workshop").await?;
        other.click("button", "Close settings").await?;
        other.click("link", "Agents 1").await?;
        other.click("button", "New agent").await?;
        create_agent(other, "Mika").await?;
        page.click("link", "Mika on Workshop").await?;
        page.find("textbox", "Message Mika on Workshop").await?;
        page.find("link", "Messages only").await?;
        same_document(page, "new remote agent").await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_profiles_show_only_the_permissions_that_apply() -> Result<()> {
    paired("remote-profiles", true, async |page, _, _| {
        page.click("link", "Open workspace").await?;
        page.click("link", "Ezra on Workshop").await?;
        page.find("textbox", "Message Ezra").await?;
        page.click("button", "Edit profile").await?;
        page.click("tab", "Model").await?;
        page.find("combobox", "Permission access").await?;
        page.wait_text("outside its workspace").await?;
        page.select("Permission access", "Ask before sensitive actions")
            .await?;
        page.wait_no_text("outside its workspace").await?;
        page.wait_text("Shows an approval prompt").await?;
        page.select("Permission access", "Bypass all permissions (Default)")
            .await?;
        page.phone(390, 844).await?;
        page.find("combobox", "Permission access").await?;
        fits(page, "editing an agent on a phone").await?;
        capture(page, "remote-profile-phone").await?;
        let on_top = page
            .evaluate(
                r#"(() => {
            const front = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
            return !!front?.closest('dialog:modal')?.querySelector('#agent-panel-model')
                && !document.querySelector('.conversation-panel-shell:modal');
        })()"#,
            )
            .await?;
        ensure!(on_top == true, "conversation drawer covered the profile");
        page.call("Emulation.clearDeviceMetricsOverride", json!({}))
            .await?;
        page.call(
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled": false}),
        )
        .await?;
        page.find("tab", "Model").await?;
        page.key("Escape").await?;
        page.gone("tab", "Model").await?;
        page.find("button", "Close details").await?;
        page.click("link", "Aster Chief of Staff").await?;
        page.find("textbox", "Message Aster").await?;
        page.click("button", "Edit profile").await?;
        page.click("tab", "Model").await?;
        page.find("combobox", "Permission access").await?;
        page.wait_text("outside its workspace").await?;
        page.select("Permission access", "Ask before sensitive actions")
            .await?;
        page.wait_text("Shows an approval prompt").await?;
        page.select("Permission access", "Bypass all permissions (Default)")
            .await?;
        capture(page, "remote-chief-profile").await?;
        Ok(())
    })
    .await
}

async fn last_action(page: &Browser, label: &str) -> Result<()> {
    let group = until("completed reply", || async {
        Ok(page
            .query("group", Some("Reply actions"), None)
            .await?
            .last()
            .map(|(el, _)| *el))
    })
    .await?;
    page.click_element(page.find_in("button", label, Some(group)).await?)
        .await
}

async fn send(page: &Browser, to: &str, text: &str) -> Result<()> {
    page.fill("textbox", to, text).await?;
    page.key("Enter").await?;
    page.wait_text(text).await?;
    until("reply with actions", || async {
        let ready = page
            .evaluate(
                r#"
            [...document.querySelectorAll('article')].filter(a => a.getClientRects().length).at(-1)
                ?.querySelector('.answer-actions:not([hidden]) button')?.getClientRects().length > 0
        "#,
            )
            .await?;
        Ok((ready == true).then_some(()))
    })
    .await
}

async fn turn(page: &Browser) -> Result<Value> {
    page.evaluate(r#"(() => {
        const turn = [...document.querySelectorAll('article')].filter(a => a.getClientRects().length).at(-1);
        const buttons = turn.querySelector('.answer-actions');
        return {
            id: turn.id,
            reply: buttons?.parentElement?.innerText,
            actions: [...buttons.querySelectorAll('button')].map(b => b.ariaLabel)
        };
    })()"#).await
}

async fn partial_reply(page: &Browser) -> Result<Value> {
    until("the first visible reply fragment", || async {
        let partial = page.evaluate(r#"(() => {
            const turn = [...document.querySelectorAll('article')].filter(e => e.getClientRects().length).at(-1);
            const body = turn?.querySelector('.message-body .stream-markdown');
            return body?.getClientRects().length ? { id: turn.id, text: body.innerText.trim() } : null;
        })()"#).await?;
        Ok((partial["text"] == "Harness").then_some(partial))
    }).await
}

async fn stream_from_studio(page: &Browser, other: &Browser, host: &Server) -> Result<()> {
    let url = other.url().await?;
    let agent = url
        .strip_prefix(&host.url("/agents/"))
        .ok_or("not on the host agent")?;
    ensure!(
        !agent.is_empty() && agent.chars().all(|c| c.is_ascii_hexdigit() || c == '-'),
        "invalid host agent id"
    );
    page.fill(
        "textbox",
        "Message Ezra",
        "Full chat from Studio FIRST_PARTIAL_GATE",
    )
    .await?;
    page.key("Enter").await?;
    let remote = partial_reply(page).await?;
    let local = partial_reply(other).await?;
    ensure!(
        local == remote
            && local["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("turn-")),
        "stream differs: {remote} vs {local}"
    );
    // Release only the fake provider after both windows have painted its first fragment.
    let workspace = host.root().path().join("data/agent-workspaces").join(agent);
    std::fs::write(workspace.join(minarbot_testkit::fake::native::RELEASE), "")?;
    page.find("button", "Fork from here").await?;
    other.find("button", "Fork from here").await?;
    ensure!(
        turn(page).await?["id"] == remote["id"],
        "reply replaced the streaming turn"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_chat_follows_the_grant_on_the_host_without_reloading() -> Result<()> {
    paired("remote-grant", false, async |page, other, host| {
        other.click("button", "Open Studio").await?;
        other.find("dialog", "Studio").await?;
        page.click("link", "Open workspace").await?;
        page.click("link", "Ezra on Workshop").await?;
        page.find("textbox", "Message Ezra on Workshop").await?;
        page.wait_no_text("Aster").await?;
        page.fill("textbox", "Message Ezra on Workshop", "Limited message")
            .await?;
        // The Enter that picks an input method's candidate (key code 229, as
        // Safari reports it) does not send the half-composed text.
        for kind in ["rawKeyDown", "keyUp"] {
            page.call(
                "Input.dispatchKeyEvent",
                json!({"type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 229}),
            )
            .await?;
        }
        let field = page.find("textbox", "Message Ezra on Workshop").await?;
        ensure!(
            page.on(field, "function() { return [this.value, this.disabled]; }").await?
                == json!(["Limited message", false]),
            "an input method's Enter sent the message"
        );
        page.click("button", "Send message").await?;
        page.wait_text("finished").await?;
        page.find("button", "Copy reply").await?;
        page.wait_no_text("Done").await?;
        ensure!(
            page.query("button", Some("Inspect run"), None)
                .await?
                .is_empty(),
            "messaging exposed a run"
        );
        capture(page, "remote-messages").await?;
        page.fill("textbox", "Message Ezra on Workshop", "Keep this draft")
            .await?;
        other.click("switch", "Agent access").await?;
        let field = page.find("textbox", "Message Ezra").await?;
        page.gone("link", "View access on Workshop").await?;
        page.find("link", "Aster Chief of Staff").await?;
        page.wait_text("Limited message").await?;
        ensure!(
            page.on(field, "function() {return this.value;}").await? == "Keep this draft",
            "draft lost on grant"
        );
        same_document(page, "receiving access").await?;
        capture(page, "remote-earlier").await?;
        other.key("Escape").await?;
        other.gone("dialog", "Studio").await?;
        other.key("Escape").await?;
        other.find("textbox", "Message Ezra").await?;
        stream_from_studio(page, other, host).await?;
        let local = turn(other).await?;
        let expected = json!([
            "Copy reply",
            "Fork from here",
            "Inspect run",
            "Thumbs up",
            "Thumbs down"
        ]);
        ensure!(
            local["actions"] == expected,
            "missing local buttons: {local}"
        );
        let remote = turn(page).await?;
        ensure!(local == remote, "remote reply differs: {local} vs {remote}");
        capture(page, "remote-full").await?;
        last_action(page, "Thumbs up").await?;
        until("remote feedback", || async {
            let pressed = page.evaluate(
                r#"!!document.querySelector('button[aria-label="Thumbs up"][aria-pressed=true]')"#,
            ).await?;
            Ok((pressed == true).then_some(()))
        })
        .await?;
        last_action(page, "Inspect run").await?;
        page.find("region", "Run inspector").await?;
        page.wait_text("Provider calls").await?;
        last_action(page, "Fork from here").await?;
        page.wait_text("Forked from").await?;
        let path = page.url().await?;
        let thread = path.split_once("/conversations/").ok_or("missing fork")?.1;
        ensure!(path.contains("/machines/"), "fork went to a local chat");
        let link = format!(r#"!!document.querySelector('a[href$="/conversations/{thread}"]')"#);
        until("fork appears on the open host", || async {
            Ok((other.evaluate(&link).await? == true).then_some(()))
        })
        .await?;
        page.click("link", "Aster Chief of Staff").await?;
        send(page, "Message Aster", "Chief check").await?;
        ensure!(
            page.url().await?.contains("/machines/"),
            "opened the local Chief of Staff"
        );
        capture(page, "remote-chief").await?;
        chief_of_staff::verify_agents_board(page).await?;
        page.wait_text("Full chat from Studio").await?;
        other.click("link", "Pair a machine").await?;
        other.click("button", "Open Studio").await?;
        page.expect_clean("before revoking access")?;
        let path = page.url().await?;
        let machine = path
            .split_once("/machines/")
            .and_then(|(_, rest)| rest.split('/').next())
            .ok_or("no machine in the chat URL")?
            .to_owned();
        other.click("switch", "Agent access").await?;
        page.find("textbox", "Message Ezra on Workshop").await?;
        page.wait_no_text("Aster").await?;
        page.wait_no_text("Full chat from Studio").await?;
        page.wait_text("Limited message").await?;
        same_document(page, "losing agent access").await?;
        // The host refuses at once and this machine hears of it a moment
        // later, so the open chat's reads in between are refused. Nothing
        // else may fail.
        let forwarded = format!("/api/machines/{machine}/forward/");
        let problems = page.take_problems();
        ensure!(
            problems.iter().all(
                |problem| problem.starts_with("HTTP 403: GET ") && problem.contains(&forwarded)
            ),
            "losing agent access: page problems:\n  {}",
            problems.join("\n  ")
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_permissions_separate_the_host_grant_from_local_switches() -> Result<()> {
    paired("machine-access", false, async |page, other, _| {
        page.gone("combobox", "Settings for").await?;
        page.click("button", "Review permissions").await?;
        page.find("dialog", "Workshop").await?;
        page.click("switch", "Agent access").await?;
        let toggle = page.find("switch", "Agent access").await?;
        until("opposite grant is active", || async {
            Ok((page
                .on(
                    toggle,
                    "function(){return this.getAttribute('aria-checked')}",
                )
                .await?
                == "true")
                .then_some(()))
        })
        .await?;
        page.wait_text("Your access on Workshop").await?;
        page.wait_text("select Studio and turn on Agent access")
            .await?;
        page.find("heading", "What Workshop can do here").await?;
        capture(page, "access-desktop").await?;
        page.key("Escape").await?;
        page.gone("dialog", "Workshop").await?;
        page.key("Escape").await?;
        page.gone("heading", "Machines").await?;
        page.click("button", "Workshop").await?;
        page.find("heading", "Agents on Workshop").await?;
        page.gone("textbox", "Message Orion").await?;
        page.click("link", "Ezra on Workshop").await?;
        page.find("textbox", "Message Ezra on Workshop").await?;
        page.click("link", "View access on Workshop").await?;
        page.find("dialog", "Workshop").await?;
        page.key("Escape").await?;
        page.gone("dialog", "Workshop").await?;
        page.key("Escape").await?;
        page.gone("heading", "Machines").await?;
        page.phone(375, 812).await?;
        page.find("link", "Messages only").await?;
        fits(page, "messages on phone").await?;
        capture(page, "remote-phone").await?;
        page.click("link", "Messages only").await?;
        page.find("dialog", "Workshop").await?;
        page.wait_text("select Studio and turn on Agent access")
            .await?;
        fits(page, "machine access on phone").await?;
        capture(page, "access-phone").await?;
        other.phone(375, 812).await?;
        other.click("button", "Open Studio").await?;
        other.find("dialog", "Studio").await?;
        fits(other, "sharing access on phone").await?;
        capture(other, "grant-phone").await?;
        other.click("switch", "Agent access").await?;
        page.wait_text("Full access").await?;
        page.wait_no_text("select Studio and turn on Agent access")
            .await?;
        same_document(page, "receiving access on a phone").await?;
        Ok(())
    })
    .await
}

async fn correct_rejected_folder(page: &Browser) -> Result<()> {
    let url = page.url().await?;
    let (origin, path) = url.split_once("/machines/").ok_or("not on a peer")?;
    let (machine, project) = path.split_once("/projects/").ok_or("not a project")?;
    let edit = format!("{origin}/api/machines/{machine}/forward/projects/{project}/edit");
    page.fill("textbox", "Add existing folder", "relative-folder")
        .await?;
    page.expect_clean("before submitting an invalid folder")?;
    page.click("button", "Save project").await?;
    let message = "Enter the full folder path, starting with /.";
    page.wait_text(message).await?;
    ensure!(
        page.take_problems() == [format!("HTTP 400: POST {edit}")],
        "only the invalid project edit should be refused"
    );
    let editor = page.find("textbox", "Add existing folder").await?;
    ensure!(
        page.on(
            editor,
            r#"function() {
            return !this.readOnly && this.closest('dialog:modal')?.innerText
                .includes('Enter the full folder path, starting with /.');
        }"#
        )
        .await?
            == true,
        "project editor hid the error or locked the rejected form"
    );
    ensure!(
        page.text().await?.matches(message).count() == 1,
        "repeated folder error"
    );
    page.wait_no_text("Project change is not confirmed").await?;
    page.click("button", "Remove folder relative-folder")
        .await?;
    page.wait_no_text(message).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn full_access_opens_remote_projects_rooms_and_agent_creation() -> Result<()> {
    paired("remote-workspace", true, async |page, other, _| {
        other.key("Escape").await?;
        other.gone("heading", "Machines").await?;
        page.click("link", "Open workspace").await?;
        page.find("link", "Aster Chief of Staff").await?;
        page.click("link", "Settings").await?;
        settings::selected(page, "Workshop").await?;
        page.click("button", "Close settings").await?;
        page.gone("heading", "General").await?;
        page.find("link", "Providers on Workshop").await?;
        page.click("button", "New project").await?;
        page.find("heading", "New project on Workshop").await?;
        page.fill("textbox", "Project name", "Studio handoff")
            .await?;
        page.find("combobox", "Add project member").await?;
        page.select("Add project member", "Ezra").await?;
        let access = page.find("combobox", "Access for Ezra").await?;
        ensure!(
            page.on(
                access,
                "function(){ return this.disabled && this.value === 'read'; }"
            )
            .await?
                == true,
            "no folder allowed a write grant"
        );
        page.click("button", "Create project").await?;
        page.find("textbox", "Message #general").await?;
        ensure!(
            page.url().await?.contains("/machines/"),
            "room opened locally"
        );
        send(page, "Message #general", "Studio to Workshop").await?;
        other.click("link", "# general in Studio handoff").await?;
        other.wait_text("Studio to Workshop").await?;
        page.click("button", "New project").await?;
        page.find("heading", "New project on Workshop").await?;
        page.fill("textbox", "Project name", "Project with files")
            .await?;
        page.click("button", "Add folder").await?;
        page.find("combobox", "Add project member").await?;
        page.select("Add project member", "Ezra").await?;
        page.select("Access for Ezra", "Can edit").await?;
        page.click("button", "Create project").await?;
        page.wait_text("outside the project without asking you")
            .await?;
        let confirm = page.query("alertdialog", None, None).await?;
        let confirm = confirm.first().ok_or("no project write confirmation")?.0;
        page.click_element(page.find_in("button", "Cancel", Some(confirm)).await?)
            .await?;
        page.gone("button", "Grant write access").await?;
        other.wait_no_text("Project with files").await?;
        page.select("Access for Ezra", "Read only").await?;
        page.click("button", "Create project").await?;
        page.find("main", "Conversation Project with files / general")
            .await?;
        other
            .find("link", "# general in Project with files")
            .await?;
        page.click("button", "Menu project Project with files")
            .await?;
        page.click("menuitem", "Open project").await?;
        page.click("button", "Manage members & folders").await?;
        correct_rejected_folder(page).await?;
        page.select("Access for Ezra", "Can edit").await?;
        page.click("button", "Save project").await?;
        page.wait_text("outside the project without asking you")
            .await?;
        page.click("button", "Grant write access").await?;
        page.gone("button", "Save project").await?;
        page.wait_text("Can edit").await?;
        page.click("link", "Agents 1").await?;
        page.click("button", "New agent on Workshop").await?;
        page.find("heading", "New agent on Workshop").await?;
        create_agent(page, "Nara").await?;
        ensure!(
            page.url().await?.contains("/machines/"),
            "new agent opened locally"
        );
        other.find("link", "Agents 2").await?;
        send(page, "Message Nara", "Created from Studio").await?;
        other.click("link", "Agents 2").await?;
        other.click("link", "Nara").await?;
        other.wait_text("Created from Studio").await?;
        page.click("button", "This device").await?;
        page.find("link", "Orion Chief of Staff").await?;
        page.gone("textbox", "Message Nara").await?;
        page.wait_no_text("Studio handoff").await?;
        same_document(page, "switching back to this device").await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_project_overview_creates_conversations_and_closes_the_section_dialog() -> Result<()>
{
    paired("remote-project", true, async |page, other, _| {
        other.click("button", "Close settings").await?;
        page.click("link", "Open workspace").await?;
        page.click("button", "New project").await?;
        page.find("heading", "New project on Workshop").await?;
        page.fill("textbox", "Project name", "Studio review")
            .await?;
        page.select("Add project member", "Ezra").await?;
        page.click("button", "Create project").await?;
        page.find("textbox", "Message #general").await?;
        page.click("button", "Menu project Studio review").await?;
        page.click("menuitem", "Open project").await?;
        let overview = page.url().await?;
        page.click("button", "New conversation").await?;
        page.fill("textbox", "Title (optional)", "Private review")
            .await?;
        page.select("Agent", "Ezra").await?;
        page.click("button", "Create conversation").await?;
        page.find("main", "Conversation Private review").await?;
        page.find("textbox", "Message Ezra").await?;
        ensure!(
            page.url().await?.contains("/machines/"),
            "opened a local conversation"
        );
        page.expect_clean("leaving the remote project after creating a conversation")?;
        page.click("link", "Studio review").await?;
        page.click("button", "New section").await?;
        ensure!(page.url().await? == overview, "lost the remote project");
        page.fill("textbox", "Section name", "handoff").await?;
        page.click("button", "Create section").await?;
        page.find("link", "handoff").await?;
        page.gone("dialog", "New section").await?;
        page.gone("dialog", "New conversation").await?;
        page.click("link", "handoff").await?;
        send(page, "Message #handoff", "Check-in complete").await?;
        other.click("link", "# handoff in Studio review").await?;
        other.wait_text("Check-in complete").await?;
        same_document(page, "remote project rooms").await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_conversion_keeps_existing_messages_without_unpairing() -> Result<()> {
    paired("owner-conversion", false, async |page, other, _| {
        page.click("link", "Open workspace").await?;
        page.click("link", "Ezra on Workshop").await?;
        let original = page.url().await?;
        page.fill(
            "textbox",
            "Message Ezra on Workshop",
            "Message before conversion",
        )
        .await?;
        page.click("button", "Send message").await?;
        page.wait_text("finished").await?;
        page.click("link", "View access on Workshop").await?;
        page.click("button", "Use My machines").await?;
        page.find("dialog", "Use My machines").await?;
        open_pairing_code(other).await?;
        other.click("button", "Pair on this computer only").await?;
        other.find("region", "One-time pairing code").await?;
        let code = other
            .evaluate("document.querySelector('.machines-code__value').textContent")
            .await?;
        let code = code.as_str().ok_or("missing owner code")?;
        page.fill("textbox", "Pairing code", code).await?;
        page.click("button", "Cancel").await?;
        page.gone("dialog", "Use My machines").await?;
        page.gone("combobox", "Settings for").await?;
        page.click("button", "Open Workshop").await?;
        page.wait_text("Messages only").await?;
        page.click("button", "Use My machines").await?;
        page.fill("textbox", "Pairing code", "222222222222").await?;
        page.wait_text("This code is for messages only").await?;
        let submit = page.find("button", "Use My machines").await?;
        ensure!(
            page.on(submit, "function() { return this.disabled; }")
                .await?
                == true,
            "a shared code allowed conversion"
        );
        let wrong = if code == "2222222222222222" {
            "3333333333333333"
        } else {
            "2222222222222222"
        };
        page.fill("textbox", "Pairing code", wrong).await?;
        page.click("button", "Use My machines").await?;
        page.wait_text("The other machine refused the pairing code.")
            .await?;
        let url = page.url().await?;
        let origin = url
            .split_once("/settings/")
            .ok_or("missing settings route")?
            .0;
        ensure!(
            page.take_problems() == [format!("HTTP 400: POST {origin}/api/machines")],
            "unexpected error on refused code"
        );
        page.gone("combobox", "Settings for").await?;
        other.find("region", "One-time pairing code").await?;
        page.fill("textbox", "Pairing code", code).await?;
        page.click("button", "Use My machines").await?;
        page.wait_text("Paired with Workshop.").await?;
        other.gone("dialog", "Show pairing code").await?;
        other.wait_text("Paired with Studio.").await?;
        page.find("combobox", "Settings for").await?;
        other.find("combobox", "Settings for").await?;
        page.click("button", "Close settings").await?;
        page.find("textbox", "Message Ezra").await?;
        ensure!(
            page.url().await? == original,
            "conversion changed the conversation"
        );
        page.wait_text("Message before conversion").await?;
        page.find("link", "Aster Chief of Staff").await?;
        other.click("button", "Close settings").await?;
        other.find("textbox", "Message Ezra").await?;
        send(page, "Message Ezra", "After conversion").await?;
        other.wait_text("After conversion").await?;
        same_document(page, "owner conversion").await?;
        same_document(other, "incoming owner conversion").await?;
        Ok(())
    })
    .await
}
