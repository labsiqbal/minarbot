//! Chat with a paired machine's agent: with agent access granted, its agents
//! open here with the full conversation, sidebar actions and agent form.

use super::*;
use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{providers::AgentSpec, server::start_pair, wait::until_value};

#[tokio::test]
async fn a_paired_machines_agents_open_with_the_full_ui() -> Result<()> {
    let model = catalog_model().await?;
    model.respond(|_| Reply::deltas(["Hello ", "from the other machine."]));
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

        // The sidebar row hides the agent there, and the open conversation
        // reloads to show it hidden.
        page.evaluate("window.beforeHide = true").await?;
        page.click("button", "Actions for Remote Agent").await?;
        page.click("menuitem", "Hide").await?;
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
        page.find("textbox", "Message Remote Agent").await?;
        // The sidebar redraws that machine's agents once it reads the restore,
        // which replaces the New agent button found before then.
        let machine_name = b_on_a["name"].as_str().unwrap_or_default();
        let row = json!(format!("Remote Agent on {machine_name}"));
        until_value(
            "restored in the sidebar",
            || async {
                page.evaluate(&format!(
                    "[...document.querySelectorAll('a.bot-row')].some(row => \
                     row.getAttribute('aria-label') === {row} && \
                     row.querySelector('.bot-row__preview')?.textContent !== 'Hidden')"
                ))
                .await
            },
            |restored| *restored == true,
        )
        .await?;

        // A new agent there gets the full form. The sidebar may still be
        // settling after the reload, so this click is in place too.
        let create = page
            .find("button", &format!("New agent on {machine_name}"))
            .await?;
        page.on(create, "function() { this.click(); }").await?;
        page.find("radio", "Draft with AI").await?;
        page.find("radio", "Manual").await?;
        page.key("Escape").await?;

        // Its profile opens from the conversation.
        page.evaluate("document.querySelector('.chat__pill').click()")
            .await?;
        let edit = page.query("button", Some("Edit profile"), None).await?;
        page.click_element(edit.first().ok_or("no Edit profile")?.0)
            .await?;
        let name = page.find("textbox", "Name").await?;
        ensure!(
            page.on(name, "function() { return this.value; }").await? == "Remote Agent",
            "profile name"
        );
        Ok(())
    })
    .await
}
