//! Review conflicts where only the owner can choose which instructions to keep.

use super::*;

#[tokio::test]
async fn learning_keeps_later_edits_and_shows_the_original_instructions() -> Result<()> {
    let root = TestRoot::new()?;
    let model = ScriptedModel::start().await?;
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", browser::client_dist()?.to_string_lossy())
                .model(&model),
        )
        .await?;
    let agent = new_id();
    let profile = format!("/api/agents/{agent}");
    let original = "Explain the checks you ran.";
    app.post_expect(
        "/api/agents",
        json!({
            "id": agent, "name": "Editor", "runtime": "api", "model": "fixture",
            "instructions": original
        }),
        201,
    )
    .await?;
    for (title, approve) in [("Add examples", true), ("Use shorter paragraphs", false)] {
        model.push(Reply::tool("propose_skill_change", json!({
            "kind":"instruction_diff","title":title,"description":"Make the answer easier to read.",
            "content":format!("{original} {title}.")
        })));
        model.push(Reply::text("Submitted for review."));
        let path = format!("{profile}/turns");
        let turn = new_id();
        app.post_expect(&path, json!({"id":turn, "text":title}), 202)
            .await?;
        app.wait_status(&path, &turn, "done").await?;
        if approve {
            let snapshot = app.get(&format!("{profile}/learning")).await?;
            let id = snapshot["proposals"][0]["id"]
                .as_str()
                .ok_or("missing proposal")?;
            app.post(&format!("/api/learning/proposals/{id}/approve"), json!({}))
                .await?;
        }
    }
    let agents = app.get("/api/agents").await?;
    let revision = agents["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == agent))
        .and_then(|r| r["revision"].as_i64())
        .ok_or("agent revision")?;
    app.post(
        &format!("{profile}/edit"),
        json!({
            "id":new_id(), "revision":revision, "name":"Editor", "model":"fixture",
            "instructions":"Preserve my examples and formatting."
        }),
    )
    .await?;
    browser::smoke("learning-conflicts", async |page: &Browser| {
        page.goto(&app.url("/settings/skills")).await?;
        page.click("tab", "Learning").await?;
        page.find("combobox", "Agent").await?;
        // Selecting the current option in Chrome does not fire a change event.
        if page.evaluate("document.querySelector('#learning-agent').value").await? != agent {
            page.select("Agent", "Editor").await?;
        }
        page.wait_text("The instructions changed after approval")
            .await?;
        page.wait_text("These instructions have changed").await?;
        let actions = page
            .evaluate(
                "Object.fromEntries([...document.querySelectorAll('#skill-panel-learning button')]
              .map(button => [button.innerText.trim(), button.disabled]))",
            )
            .await?;
        ensure!(
            actions["Approve"] == true && actions["Revert"] == true && actions["Reject"] == false,
            "conflict actions: {actions}"
        );
        page.evaluate(
            "[...document.querySelectorAll('#skill-panel-learning details:not([open]) > summary')]
              .filter(s => ['Review proposed diff', 'Instructions before approval'].includes(s.innerText.trim()))
              .forEach(s => s.click())",
        )
        .await?;
        page.wait_text("Preserve my examples and formatting.")
            .await?;
        page.wait_text("To restore part of the instructions")
            .await?;
        let restored = page
            .evaluate(
                "document.querySelector('pre[aria-label=\"Instructions before approval\"]')?.innerText",
            )
            .await?;
        ensure!(
            restored == original,
            "original text for partial recovery: {restored}"
        );
        Ok(())
    })
    .await
}
