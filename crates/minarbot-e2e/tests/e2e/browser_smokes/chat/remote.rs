//! Chat with a paired machine's agent and project rooms: with agent access
//! granted, its agents open here with the full conversation, expressive board
//! cards, agent form, and device-scoped project rooms.

use super::*;
use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{providers::AgentSpec, server::start_pair, wait::until_value};

#[tokio::test]
async fn a_paired_machines_agents_open_with_the_full_ui() -> Result<()> {
    let model = catalog_model().await?;
    model.respond(|request| {
        if request.mentions("Sync across devices") {
            Reply::deltas(["Synced ", "in the paired project room."])
        } else {
            Reply::deltas(["Hello ", "from the other machine."])
        }
    });
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let (here, there) = (TestRoot::new()?, TestRoot::new()?);
    let (a, b) = start_pair(
        &here,
        ServerConfig::new()
            .option("dist", dist.clone())
            .option("machines", json!({"healthIntervalMs": 200})),
        &there,
        ServerConfig::new().option("dist", dist),
    )
    .await?;
    seed_instance(&b, &there, &model).await?;
    let agent = AgentSpec::new("Remote Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&b)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let project = b
        .post_expect(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": "Remote Studio",
                "members": [{"agent": agent, "write": false}]
            }),
            200,
        )
        .await?;
    let project_id = project["id"].as_str().ok_or("project id")?.to_owned();
    let project_rev = project["revision"].as_i64().unwrap_or(1);
    let with_room = b
        .post_expect(
            &format!("/api/projects/{project_id}/sections"),
            json!({"id": new_id(), "revision": project_rev, "name": "launch"}),
            201,
        )
        .await?;
    let room = with_room["sections"]
        .as_array()
        .and_then(|sections| sections.iter().find(|section| section["name"] == "launch"))
        .and_then(|section| section["id"].as_str())
        .ok_or("launch room id")?
        .to_owned();
    let (b_on_a, ..) = pair(&a, &b).await?;
    let machine = b_on_a["id"].as_str().ok_or("machine id")?.to_owned();
    let a_on_b = first_machine(&b).await?;
    call(
        &b,
        "/api/machines/agent-access",
        Some(json!({"id": new_id(), "environmentId": a_on_b["id"], "allowed": true})),
        200,
    )
    .await?;
    until_value(
        "agent access",
        || async { first_machine(&a).await },
        |machine| machine["agentAccess"] == true,
    )
    .await?;
    browser::smoke("remote-agent", async |page: &Browser| {
        page.goto(&a.url(&format!("/machines/{machine}/agents/{agent}")))
            .await?;
        // The conversation runs on the other machine, with its side panel.
        let composer = page.find("textbox", "Message Remote Agent").await?;
        page.fill_element(composer, "Hi there").await?;
        page.key("Enter").await?;
        page.wait_text("Hello from the other machine.").await?;
        page.find("link", "Main chat").await?;

        // Direct-chat header actions hide the agent there, and the open
        // conversation reloads to show it hidden.
        page.evaluate("window.beforeHide = true").await?;
        page.click("button", "Actions for Remote Agent").await?;
        page.click("menuitem", "Hide").await?;
        page.click("button", "Hide agent").await?;
        until_value(
            "hidden on the other machine",
            || async { b.get("/api/agents").await },
            |list| {
                list["agents"].as_array().is_some_and(|agents| {
                    agents
                        .iter()
                        .any(|item| item["id"] == agent.as_str() && item["hidden"] == true)
                })
            },
        )
        .await?;
        until_value(
            "conversation reloaded",
            // Reading it mid-reload can fail; that counts as not yet.
            || async {
                Ok(page
                    .evaluate("window.beforeHide === undefined")
                    .await
                    .unwrap_or_default())
            },
            |reloaded| *reloaded == true,
        )
        .await?;
        // The conversation shows it hidden and restores it there. The side
        // panel may still be loading and moving the composer, so the button
        // is clicked in place rather than at its position.
        let restore = page.find("button", "Restore").await?;
        page.evaluate("window.beforeRestore = true").await?;
        page.on(restore, "function() { this.click(); }").await?;
        until_value(
            "restored on the other machine",
            || async { b.get("/api/agents").await },
            |list| {
                list["agents"].as_array().is_some_and(|agents| {
                    agents
                        .iter()
                        .any(|item| item["id"] == agent.as_str() && item["hidden"] == false)
                })
            },
        )
        .await?;
        // Restoring reloads the open conversation too, after the other
        // machine has saved it; a menu opened before that reload closes.
        until_value(
            "conversation reloaded after restoring",
            || async {
                Ok(page
                    .evaluate("window.beforeRestore === undefined")
                    .await
                    .unwrap_or_default())
            },
            |reloaded| *reloaded == true,
        )
        .await?;
        page.find("textbox", "Message Remote Agent").await?;

        // Its profile opens from the direct conversation.
        page.wait_text("Hello from the other machine.").await?;
        until_value(
            "chat header pill opened",
            || async {
                page.evaluate("(() => { const el = document.querySelector('summary.chat__pill'); if (!el) return false; el.click(); return true; })()").await
            },
            |ready| *ready == true,
        )
        .await?;
        let edit = page.query("button", Some("Edit profile"), None).await?;
        page.click_element(edit.first().ok_or("no Edit profile")?.0)
            .await?;
        let name = page.find("textbox", "Name").await?;
        ensure!(
            page.on(name, "function() { return this.value; }").await? == "Remote Agent",
            "profile name"
        );
        page.key("Escape").await?;
        page.gone("textbox", "Name").await?;

        // Navigating to the paired machine's Agents Board renders Remote Agent's
        // expressive card (visible, not hidden) and opens New agent on that machine.
        let machine_name = b_on_a["name"].as_str().unwrap_or_default();
        page.evaluate("document.querySelector('a.sidebar__agents-nav').click()")
            .await?;
        let expected_board_path = format!("/machines/{machine}/agents");
        until_value(
            "paired machine agents board route",
            || async { page.evaluate("location.pathname").await },
            |path| path == expected_board_path.as_str(),
        )
        .await?;
        until_value(
            "restored expressive card on the paired machine's agents board",
            || async {
                page.evaluate(
                    "[...document.querySelectorAll('nav[aria-label=\"Choose agent\"] article.agent-card')].some(card => \
                     card.querySelector('.agent-card__name')?.textContent === 'Remote Agent' && \
                     !!card.querySelector('.agent-card__mascot svg') && \
                     !!card.querySelector('button[aria-label=\"Actions for Remote Agent\"]')) && \
                     !document.querySelector('.agents-board__hidden')",
                )
                .await
            },
            |rendered| *rendered == true,
        )
        .await?;

        let create = page
            .find("button", &format!("New agent on {machine_name}"))
            .await?;
        page.on(create, "function() { this.click(); }").await?;
        page.find("radio", "Draft with AI").await?;
        page.find("radio", "Manual").await?;
        page.key("Escape").await?;
        page.gone("radio", "Manual").await?;

        // Per-device projects & rooms forward across paired machines:
        // Remote Studio shows under the paired machine pill AND under All devices,
        // and opening /machines/{machine}/rooms/{room} on `a` executes a live room turn on `b`.
        until_value(
            "remote project listed under paired machine in sidebar",
            || async {
                page.evaluate(
                    "[...document.querySelectorAll('nav[aria-label=\"Projects\"] .project-navigation__name')].some(link => \
                     link.textContent.includes('Remote Studio'))",
                )
                .await
            },
            |present| *present == true,
        )
        .await?;
        let devices = page.find("group", "Devices").await?;
        let all_pill = page.find_in("button", "All", Some(devices)).await?;
        page.click_element(all_pill).await?;
        let badge_name = json!(machine_name);
        until_value(
            "remote project listed with machine badge under All devices",
            || async {
                page.evaluate(&format!(
                    "[...document.querySelectorAll('nav[aria-label=\"Projects\"] .project-navigation__name')].some(link => \
                     link.textContent.includes('Remote Studio') && \
                     link.querySelector('.project-navigation__device')?.textContent === {badge_name})"
                ))
                .await
            },
            |present| *present == true,
        )
        .await?;

        let room_link = page.find("link", "# launch in Remote Studio").await?;
        page.click_element(room_link).await?;
        let expected_room_path = format!("/machines/{machine}/rooms/{room}");
        until_value(
            "paired machine room route",
            || async { page.evaluate("location.pathname").await },
            |path| path == expected_room_path.as_str(),
        )
        .await?;
        let room_composer = page.find("textbox", "Message #launch").await?;
        page.fill_element(room_composer, "Remote Agent, Sync across devices")
            .await?;
        page.key("Enter").await?;
        page.wait_text("Synced in the paired project room.").await?;
        until_value(
            "room turn recorded on paired machine b",
            || async { b.get(&format!("/api/channels/{room}/turns")).await },
            |turns| {
                turns.as_array().is_some_and(|rows| {
                    rows.iter().any(|turn| {
                        turn["status"] == "done"
                            && turn["reply"]
                                .as_str()
                                .is_some_and(|r| r.contains("Synced in the paired project room."))
                    })
                })
            },
        )
        .await?;
        Ok(())
    })
    .await
}
