//! Interleaved streaming timeline: commentary appears inline between
//! collapsible work groups with language-badged file chips.

use super::*;
use minarbot_testkit::{
    gated::{Answer, Chunk, GatedModel},
    model::ToolCall,
};

#[tokio::test]
async fn interleaved_timeline_shows_inline_commentary_work_groups_and_file_chips() -> Result<()> {
    let root = TestRoot::new()?;
    let model = GatedModel::start().await?;
    model.catalog(MODELS);
    model.respond(|request| {
        if request
            .last_user_text()
            .starts_with("One verification reminder")
        {
            return Answer::Stream(vec![Chunk::Text("All checks passed.".into())], "stop".into());
        }
        match request.tool_results().len() {
            0 => Answer::Stream(
                vec![Chunk::Tool(ToolCall::new(
                    "step-1",
                    "list_agents",
                    json!({}),
                ))],
                "tool_calls".into(),
            ),
            1 => Answer::Stream(
                vec![
                    Chunk::Text(
                        "Checked workspace files `turn.rs` and `computer-viewer.css` with `cargo fmt --check`."
                            .into(),
                    ),
                    Chunk::Tool(ToolCall::new(
                        "step-2",
                        "list_agents",
                        json!({}),
                    )),
                ],
                "tool_calls".into(),
            ),
            _ => Answer::Stream(vec![Chunk::Text("All checks passed.".into())], "stop".into()),
        }
    });
    let app = start(&root).await?;
    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "smoke-codex",
            "kind": "codex",
            "displayName": "Smoke Codex",
            "enabled": true,
            "binaryPath": fakes::path(Fake::Gateway)?,
            "homePath": codex_home(&root)?,
            "environment": [
                {"name": "MINARBOT_GATEWAY_BASE_URL", "value": model.base_url(), "secret": false},
                {"name": "MINARBOT_GATEWAY_STREAM", "value": "true", "secret": false}
            ]
        }),
        201,
    )
    .await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("interleaved-timeline", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Run multi-step check").await?;
        page.key("Enter").await?;
        page.wait_text("All checks passed.").await?;
        page.wait_text("Checked workspace files").await?;

        let snapshot = page
            .evaluate(
                "(() => {
                    const timeline = document.querySelector('.turn-timeline');
                    if (!timeline) return null;
                    const children = [...timeline.children].map(el => el.className);
                    const workGroups = [...timeline.querySelectorAll('.turn-activity__details.timeline-work')];
                    const commentary = timeline.querySelector('.timeline-commentary');
                    const commentaryVisible = commentary ? getComputedStyle(commentary).display !== 'none' : false;
                    const rustChip = !!commentary?.querySelector('.file-chip .file-chip__icon--rust');
                    const cssChip = !!commentary?.querySelector('.file-chip .file-chip__icon--css');
                    const plainCodes = [...(commentary?.querySelectorAll('code') ?? [])].map(c => c.textContent.trim());
                    return {
                        children,
                        workGroupCount: workGroups.length,
                        openWorkCount: workGroups.filter(d => d.open).length,
                        commentaryVisible,
                        rustChip,
                        cssChip,
                        plainCodes,
                    };
                })()",
            )
            .await?;
        ensure!(
            snapshot["workGroupCount"].as_u64().unwrap_or(0) >= 2,
            "expected >= 2 work groups, got: {snapshot}"
        );
        ensure!(
            snapshot["openWorkCount"] == 0,
            "work groups should be collapsed by default: {snapshot}"
        );
        ensure!(
            snapshot["commentaryVisible"] == true,
            "commentary must be visible inline without opening details: {snapshot}"
        );
        ensure!(
            snapshot["rustChip"] == true && snapshot["cssChip"] == true,
            "expected language-badged file chips: {snapshot}"
        );
        ensure!(
            snapshot["plainCodes"]
                .as_array()
                .is_some_and(|codes| codes.iter().any(|c| c == "cargo fmt --check")),
            "expected shell command to remain plain <code>: {snapshot}"
        );

        page.evaluate("document.querySelector('.timeline-work summary').click()")
            .await?;
        page.find("list", "Turn activity").await?;
        let step_text = page
            .evaluate("[...document.querySelectorAll('.timeline-work .activity-list li')].map(li => li.textContent.trim())")
            .await?;
        ensure!(
            step_text
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "List agents")),
            "expected step item in expanded work group: {step_text}"
        );
        Ok(())
    })
    .await
}
