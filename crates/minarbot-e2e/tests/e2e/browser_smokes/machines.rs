use super::*;

mod remote;

async fn open_pairing_code(page: &Browser) -> Result<()> {
    let button = page.find("button", "Show pairing code").await?;
    until_value(
        "the local address and paired machines are ready",
        || page.on(button, "function() { return this.disabled; }"),
        |disabled| *disabled == false,
    )
    .await?;
    page.click_element(button).await?;
    page.find("dialog", "Show pairing code").await?;
    Ok(())
}

async fn capture_machine_themes(
    page: &Browser,
    artifacts: &std::path::Path,
    name: &str,
) -> Result<()> {
    page.call("Emulation.clearDeviceMetricsOverride", json!({}))
        .await?;
    for viewport in ["desktop", "phone"] {
        if viewport == "phone" {
            page.phone(390, 844).await?;
        }
        capture_themes(page, artifacts, &format!("{name}-{viewport}")).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn add_machine_over_ssh_and_see_it_online() -> Result<()> {
    let slots = minarbot_testkit::server::Servers::reserve(2).await?;
    let remote_root = TestRoot::new()?;
    let remote = remote_root.start_in(&slots, ServerConfig::new()).await?;
    remote
        .post_expect(
            "/api/environment",
            json!({"id":new_id(),"name":"Workshop"}),
            200,
        )
        .await?;
    let root = TestRoot::new()?;
    std::fs::write(root.path().join("unknown-key"), "unknown")?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start_in(
            &slots,
            crate::ssh_machines::fixture(&root, &remote)?.option("dist", dist),
        )
        .await?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("ssh-machine", async |page: &Browser| {
        page.call(
            "Emulation.setEmulatedMedia",
            json!({"features":[{"name":"prefers-reduced-motion","value":"reduce"}]}),
        )
        .await?;
        page.goto(&app.url("/settings/machines")).await?;
        page.find("heading", "Machines").await?;
        page.click("button", "Add machine").await?;
        page.click("menuitem", "Add over SSH").await?;
        page.find("dialog", "Add over SSH").await?;
        page.fill("textbox", "SSH address", "fixture-alias").await?;
        page.key("Enter").await?;
        page.wait_text("Verify the SSH host fingerprint").await?;
        capture_machine_themes(page, &artifacts, "ssh-confirm").await?;
        page.click("button", "Trust and install").await?;
        page.gone("dialog", "Add over SSH").await?;
        page.wait_text("Workshop").await?;
        page.wait_text("Online").await?;
        page.click("switch", "Tailscale HTTPS").await?;
        page.find("button", "Pair browser").await?;
        ensure!(
            page.query("link", Some("Open pairing link"), None)
                .await?
                .is_empty(),
            "enabling HTTPS displayed a browser code"
        );
        page.click("button", "Pair browser").await?;
        let link = page.find("link", "Open pairing link").await?;
        ensure!(
            page.on(link, "function() { return this.href; }").await?
                == "https://node.fixture.ts.net/pair",
            "wrong pairing URL"
        );
        page.evaluate("document.getElementById('tailscale-pair-code').textContent = '••••••'")
            .await?;
        capture_machine_themes(page, &artifacts, "ssh-machine-online").await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn remote_new_agent_requires_setup_and_an_online_machine() -> Result<()> {
    use crate::pr_support::{first_machine, pair};
    use minarbot_testkit::{providers::AgentSpec, server::start_pair};

    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let (app, mut remote) = start_pair(
        &root,
        ServerConfig::new()
            .option(
                "dist",
                browser::client_dist()?.to_string_lossy().into_owned(),
            )
            .option("machines", json!({"healthIntervalMs": 500})),
        &TestRoot::new()?,
        ServerConfig::new().executable("claude", fakes::path(Fake::Claude)?),
    )
    .await?;
    seed_instance(&app, &root, &model).await?;
    let local_agent = AgentSpec::new("Local Agent")
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let local_id = local_agent["id"].as_str().ok_or("local agent ID missing")?;
    let local_page = app.url(&format!("/agents/{local_id}"));
    app.post_expect(
        "/api/environment",
        json!({"id":new_id(),"name":"Studio"}),
        200,
    )
    .await?;
    remote
        .post_expect(
            "/api/environment",
            json!({"id":new_id(),"name":"Workshop"}),
            200,
        )
        .await?;
    minarbot_testkit::providers::fake_instance(&remote, "workshop-claude", Fake::Claude).await?;
    let (machine, ..) = pair(&app, &remote).await?;
    let machine_id = machine["id"].as_str().ok_or("machine ID missing")?;
    let back = first_machine(&remote).await?;
    remote
        .post_expect(
            "/api/machines/agent-setup",
            json!({"id":new_id(),"environmentId":back["id"],"allowed":true}),
            200,
        )
        .await?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));

    browser::smoke("remote-new-agent", async |page: &Browser| {
        page.goto(&local_page).await?;
        page.click("DisclosureTriangle", "Create new").await?;
        page.click("button", "New agent").await?;
        page.find("dialog", "New agent").await?;
        page.find("combobox", "Machine").await?;
        let machine_value = format!("document.getElementById('agent-machine').value === {}", json!(machine_id));
        ensure!(
            page.evaluate("document.getElementById('agent-machine').value === ''").await? == true,
            "standard creation did not default to this machine"
        );
        until("local machine name", || async {
            let label = page.evaluate("document.getElementById('agent-machine').options[0].label").await?;
            Ok((label == "Studio").then_some(()))
        }).await?;
        let denied_option = format!(
            "[...document.getElementById('agent-machine').options].some(option => option.value === {} && option.disabled && option.label === 'Workshop · Agent setup off here')",
            json!(machine_id)
        );
        ensure!(page.evaluate(&denied_option).await? == true, "missing disabled option or reason");
        page.goto(&app.url("/settings/machines")).await?;
        page.click("button", "Open Workshop").await?;
        let detail = page.find("dialog", "Workshop").await?;
        ensure!(page
            .query("button", Some("New agent"), Some(detail))
            .await?
            .is_empty(), "default denied machine showed New agent");
        page.click("switch", "Agent setup").await?;
        page.click_element(page.find_in("button", "New agent", Some(detail)).await?)
            .await?;
        page.find("dialog", "New agent").await?;
        page.find("combobox", "Machine").await?;
        ensure!(page.evaluate(&machine_value).await? == true, "Settings did not preselect Workshop");
        let remote_board = app.url(&format!("/machines/{machine_id}/agents"));
        page.goto(&remote_board).await?;
        page.click("button", "New agent on Workshop").await?;
        page.find("combobox", "Machine").await?;
        ensure!(page.evaluate(&machine_value).await? == true, "machine group did not preselect Workshop");
        page.click("button", "Cancel").await?;
        page.goto(&local_page).await?;
        page.click("DisclosureTriangle", "Create new").await?;
        page.click("button", "New agent").await?;
        until("local provider", || async {
            let ready = page.evaluate("!!document.querySelector('#provider-instance option[value=smoke-codex]')").await?;
            Ok((ready == true).then_some(()))
        }).await?;
        page.select("Provider instance", "Smoke Codex").await?;
        page.select("Machine", machine_id).await?;
        ensure!(
            page.evaluate("document.getElementById('provider-instance').value === '' && document.getElementById('model').value === '' && !document.querySelector('#provider-instance option[value=smoke-codex]')").await? == true,
            "switching machines retained a local provider or model"
        );
        page.fill("textbox", "Name", "Workshop Helper").await?;
        page.fill("textbox", "Role Optional", "Workshop planner").await?;
        page.select("Provider instance", "workshop-claude").await?;
        until("peer model catalog", || async {
            let ready = page.evaluate(&format!(
                "[...document.querySelectorAll('#model option')].some(option => option.value === {})",
                json!(CLAUDE_MODELS[1])
            )).await?;
            Ok((ready == true).then_some(()))
        }).await?;
        page.select("Model", CLAUDE_MODELS[1]).await?;
        page.fill("textbox", "Instructions Optional", "Help with workshop tasks.")
            .await?;
        page.fill("spinbutton", "Parallel chats", "4").await?;
        page.fill("spinbutton", "Tool step limit", "50").await?;
        page.evaluate("document.getElementById('agent-form').closest('.k-dialog__body').scrollTop = 0").await?;
        capture_themes(page, &artifacts, "remote-new-agent-desktop").await?;
        page.click("button", "Create agent").await?;
        page.gone("dialog", "New agent").await?;
        let peer_agents = remote.get("/api/agents").await?;
        let created = peer_agents["agents"].as_array().ok_or("peer agent roster missing")?
            .iter().find(|agent| agent["name"] == "Workshop Helper").ok_or("agent was not created on Workshop")?;
        let id = created["id"].as_str().ok_or("agent ID missing")?;
        let path = format!("/machines/{machine_id}/agents/{id}");
        until("creation navigated to the remote agent", || async {
            Ok((page.evaluate("location.pathname").await? == path).then_some(()))
        }).await?;
        page.goto(&remote_board).await?;
        page.find("link", "Workshop Helper on Workshop").await?;
        page.find("button", "New agent on Workshop").await?;
        ensure!(
            created["providerInstance"] == "workshop-claude"
                && created["model"] == CLAUDE_MODELS[1]
                && created["role"] == "Workshop planner"
                && created["instructions"] == "Help with workshop tasks."
                && created["thread_limit"] == 4
                && created["tool_budget"] == 50,
            "wrong peer profile: {created}"
        );

        page.phone(390, 844).await?;
        page.goto(&app.url("/agents")).await?;
        page.click("button", "New agent").await?;
        page.select("Machine", machine_id).await?;
        ensure!(page.evaluate(&machine_value).await? == true, "phone form did not select Workshop");
        fits(page, "new agent on phone").await?;
        capture_themes(page, &artifacts, "remote-new-agent-phone").await?;
        page.call("Emulation.clearDeviceMetricsOverride", json!({})).await?;

        remote.shutdown().await?;
        until("paired machine offline", || async {
            Ok((first_machine(&app).await?["status"] == "offline").then_some(()))
        })
        .await?;
        page.goto(&app.url("/settings/machines")).await?;
        page.click("button", "Open Workshop").await?;
        let detail = page.find("dialog", "Workshop").await?;
        page.find_in("switch", "Agent setup", Some(detail)).await?;
        ensure!(page
            .query("button", Some("New agent"), Some(detail))
            .await?
            .is_empty(), "offline machine showed New agent");
        page.goto(&local_page).await?;
        page.click("DisclosureTriangle", "Create new").await?;
        page.click("button", "New agent").await?;
        page.find("combobox", "Machine").await?;
        let offline_option = denied_option.replace("Agent setup off here", "Offline");
        ensure!(page.evaluate(&offline_option).await? == true, "missing offline option or reason");
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_pairing_explains_local_access_and_connects_two_instances() -> Result<()> {
    use crate::pr_support::{call, command, first_machine};
    use minarbot_testkit::server::start_pair;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let (app, remote) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new().real_clock().option("dist", dist),
        &TestRoot::new()?,
        ServerConfig::new().real_clock(),
    )
    .await?;
    remote
        .post_expect(
            "/api/environment",
            json!({"id":new_id(),"name":"Workshop"}),
            200,
        )
        .await?;
    let code = call(&remote, "/api/pairing-codes", Some(command()), 200).await?;
    browser::smoke("machine-code", async |page: &Browser| {
        page.phone(375, 812).await?;
        page.goto(&app.url("/settings/machines")).await?;
        page.click("button", "Add machine").await?;
        page.click("menuitem", "Pair machine").await?;
        page.fill("textbox", "Address", "https://workshop.example.test:4318")
            .await?;
        page.wait_text("Turn on Tailscale HTTPS on this machine")
            .await?;
        let raw = code["code"].as_str().ok_or("missing code")?.to_lowercase();
        let grouped = format!("{}-{} {}", &raw[..4], &raw[4..8], &raw[8..]);
        page.fill("textbox", "Pairing code", &grouped).await?;
        let submit = page.find("button", "Pair machine").await?;
        ensure!(
            page.on(submit, "function() { return this.disabled; }")
                .await?
                == true,
            "unreachable return address allowed"
        );
        fits(page, "pairing help").await?;
        page.fill("textbox", "Address", remote.origin()).await?;
        let wrong = if raw == "222222222222" {
            "333333333333"
        } else {
            "222222222222"
        };
        page.fill("textbox", "Pairing code", wrong).await?;
        page.click("button", "Pair machine").await?;
        page.wait_text("The other machine refused the pairing code.")
            .await?;
        ensure!(
            page.take_problems() == [format!("HTTP 400: POST {}", app.url("/api/machines"))],
            "unexpected errors for a wrong code"
        );
        page.fill("textbox", "Pairing code", &grouped).await?;
        page.click("button", "Pair machine").await?;
        page.gone("dialog", "Pair machine").await?;
        page.wait_text("Paired with Workshop.").await?;
        fits(page, "paired machine").await?;
        page.click("button", "Review permissions").await?;
        page.find("dialog", "Workshop").await?;
        page.wait_text("Turn on Agent setup on both machines")
            .await?;
        for permission in ["Agent setup", "Agent access"] {
            let toggle = page.find("switch", permission).await?;
            ensure!(
                page.on(
                    toggle,
                    "function() { return this.getAttribute('aria-checked'); }"
                )
                .await?
                    == "false",
                "pairing granted {permission}"
            );
        }
        fits(page, "machine permissions").await?;
        ensure!(
            first_machine(&remote).await?["pairingState"] == "paired",
            "missing return pairing"
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn show_code_enables_https_without_leaving_the_machine_dialog() -> Result<()> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    fakes::install(Fake::Tailscale, &bin, "tailscale")?;
    let app = root
        .start(
            ServerConfig::new()
                .real_clock()
                .path_prefix(bin)
                .env("MINARBOT_FAKE_TAILSCALE", root.path().to_string_lossy())
                .option(
                    "dist",
                    browser::client_dist()?.to_string_lossy().into_owned(),
                ),
        )
        .await?;
    browser::smoke("machine-show-code", async |page: &Browser| {
        page.phone(375, 812).await?;
        page.call(
            "Fetch.enable",
            json!({"patterns":[{"urlPattern":"*/api/environment"}]}),
        )
        .await?;
        page.goto(&app.url("/settings/machines")).await?;
        let pending = page.find("button", "Show pairing code").await?;
        ensure!(
            page.on(pending, "function() { return this.disabled; }")
                .await?
                == true,
            "pairing was available before this device's address loaded"
        );
        page.call("Fetch.disable", json!({})).await?;
        open_pairing_code(page).await?;
        std::fs::write(root.path().join("deny-serve"), "")?;
        page.click("button", "Enable HTTPS and show code").await?;
        page.wait_text("Tailscale needs administrator permission")
            .await?;
        page.wait_text(&format!(
            "sudo tailscale serve --bg --https=443 {}",
            app.origin()
        ))
        .await?;
        ensure!(
            page.take_problems()
                == [format!(
                    "HTTP 409: POST {}",
                    app.url("/api/machines/tailscale")
                )],
            "unexpected errors for denied Tailscale setup"
        );
        page.find("button", "Copy command").await?;
        fits(page, "Tailscale permission help").await?;
        std::fs::remove_file(root.path().join("deny-serve"))?;
        page.click("button", "Enable HTTPS and show code").await?;
        page.find("region", "One-time pairing code").await?;
        let address = page.find("textbox", "Address").await?;
        ensure!(
            page.on(address, "function() { return this.value; }")
                .await?
                == "https://node.fixture.ts.net",
            "shared address stayed local"
        );
        fits(page, "shared code").await?;
        page.click("button", "Close").await?;
        page.gone("dialog", "Show pairing code").await?;
        page.find("button", "Pair browser").await?;
        open_pairing_code(page).await?;
        page.click("button", "Create pairing code").await?;
        page.find("region", "One-time pairing code").await?;
        page.key("Escape").await?;
        page.gone("dialog", "Show pairing code").await?;
        page.find("heading", "Machines").await?;
        Ok(())
    })
    .await
}
