//! Interleaved streaming timeline: commentary appears inline between
//! collapsible work groups with language-badged file chips.

use super::*;
use minarbot_testkit::{
    gated::{Answer, Chunk, Gate, GatedModel},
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
    let (app, agent) = streaming_agent(&root, &model).await?;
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

async fn streaming_agent(root: &TestRoot, model: &GatedModel) -> Result<(Server, String)> {
    let app = start(root).await?;
    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "smoke-codex",
            "kind": "codex",
            "displayName": "Smoke Codex",
            "enabled": true,
            "binaryPath": fakes::path(Fake::Gateway)?,
            "homePath": codex_home(root, &model.base_url())?,
            "environment": [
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
    Ok((app, agent))
}

#[tokio::test]
async fn room_commentary_moves_a_pending_reply_into_the_timeline_before_the_final_answer(
) -> Result<()> {
    let root = TestRoot::new()?;
    let model = GatedModel::start().await?;
    model.catalog(MODELS);
    let comment = Gate::new();
    let finish = Gate::new();
    let before_comment = comment.clone();
    let before_answer = finish.clone();
    model.respond(move |r| {
        let (chunks, reason) = match r.tool_results().len() {
            0 => (
                vec![Chunk::Tool(ToolCall::new(
                    "first",
                    "list_agents",
                    json!({}),
                ))],
                "tool_calls",
            ),
            1 => (
                vec![
                    Chunk::Wait(before_comment.clone()),
                    Chunk::Text("Checking the roster.".into()),
                    Chunk::Tool(ToolCall::new("second", "list_agents", json!({}))),
                ],
                "tool_calls",
            ),
            _ => (
                vec![
                    Chunk::Wait(before_answer.clone()),
                    Chunk::Text("Roster verified.".into()),
                ],
                "stop",
            ),
        };
        Answer::Stream(chunks, reason.into())
    });
    let (app, agent) = streaming_agent(&root, &model).await?;
    let room = new_id();
    let turn = new_id();
    app.post_expect(
        "/api/channels",
        json!({"id": room, "name": "Team", "instructions": "Collaborate.",
            "members": [agent], "lead": null}),
        201,
    )
    .await?;
    // Only a message to Everyone enters the room discussion.
    app.post_expect(
        &format!("/api/channels/{room}/turns"),
        json!({"id": turn, "text": "Check the roster."}),
        202,
    )
    .await?;
    browser::smoke("room-commentary", async |page: &Browser| {
        page.goto(&app.url(&format!("/rooms/{room}"))).await?;
        model.wait_calls(2).await?;
        until("the tool-only reply is in the pending stack", || async {
            let pending = page
                .evaluate(
                    "!!document.querySelector('.room-pending-stack__avatar') &&
                 !document.querySelector('.room-agent')",
                )
                .await?;
            Ok((pending == true).then_some(()))
        })
        .await?;
        comment.open();
        model.wait_calls(3).await?;
        page.wait_text("Checking the roster.").await?;
        let target = format!("#room-reply-{turn}");
        let moved = page
            .evaluate(&format!(
                "document.querySelectorAll('.room-agent').length === 1 &&
             document.querySelector('{target}')?.innerText.includes('Checking the roster.') &&
             !document.querySelector('.room-pending-stack__avatar')"
            ))
            .await?;
        ensure!(
            moved == true,
            "commentary did not move the pending reply into the room"
        );
        finish.open();
        page.wait_text("Roster verified.").await?;
        let count = page
            .evaluate(&format!(
                "document.querySelector('{target}').innerText.split('Roster verified.').length - 1"
            ))
            .await?;
        ensure!(
            count == 1,
            "the final reply should appear once, got {count}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn verification_reminder_shows_one_answer_and_one_work_group() -> Result<()> {
    let root = TestRoot::new()?;
    let model = GatedModel::start().await?;
    model.catalog(MODELS);
    model.respond(|request| {
        if request
            .last_user_text()
            .starts_with("One verification reminder")
        {
            if request.tool_results().len() < 2 {
                return Answer::Stream(
                    vec![Chunk::Tool(ToolCall::new(
                        "check-file",
                        "read_workspace_file",
                        json!({"path": "report.txt"}),
                    ))],
                    "tool_calls".into(),
                );
            }
            return Answer::Stream(
                vec![Chunk::Text("Saved and verified the report.".into())],
                "stop".into(),
            );
        }
        match request.tool_results().len() {
            0 => Answer::Stream(
                vec![Chunk::Tool(ToolCall::new(
                    "make-file",
                    "create_text_file",
                    json!({"name": "report.txt", "text": "Verified contents."}),
                ))],
                "tool_calls".into(),
            ),
            _ => Answer::Stream(
                vec![Chunk::Text("Unverified premature draft.".into())],
                "stop".into(),
            ),
        }
    });
    let (app, agent) = streaming_agent(&root, &model).await?;
    browser::smoke("verification-single-answer", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Write report.txt").await?;
        page.key("Enter").await?;
        page.wait_text("Saved and verified the report.").await?;

        let snapshot = page
            .evaluate(
                "(() => {
                    const turn = document.querySelector('.turn-block');
                    if (!turn) return null;
                    const text = turn.innerText;
                    const workGroups = [...turn.querySelectorAll('.turn-activity__details.timeline-work')];
                    const commentary = [...turn.querySelectorAll('.timeline-commentary')].map(el => el.innerText.trim());
                    return {
                        workGroupCount: workGroups.length,
                        commentary,
                        hasDraft: text.includes('Unverified premature draft.'),
                        verifiedCount: text.split('Saved and verified the report.').length - 1,
                    };
                })()",
            )
            .await?;
        ensure!(
            snapshot["hasDraft"] == false,
            "pre-reminder draft should not be shown: {snapshot}"
        );
        ensure!(
            snapshot["verifiedCount"] == 1,
            "verified reply should appear once: {snapshot}"
        );
        ensure!(
            snapshot["workGroupCount"] == 1,
            "edit and check should collapse into one work group: {snapshot}"
        );
        ensure!(
            snapshot["commentary"]
                .as_array()
                .is_some_and(|items| items.is_empty()),
            "pre-reminder draft should not render as inline commentary: {snapshot}"
        );
        Ok(())
    })
    .await
}
