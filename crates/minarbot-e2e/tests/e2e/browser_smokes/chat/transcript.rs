//! Transcript helpers in the real client: find in conversation, the minimap's wheel and
//! preview, turn tab stops, message times and a room reply's work log.

use super::*;

/// Every focusable control inside a turn that is not in its own form, dialog, menu or list
/// box, with its tab index.
const TURN_TAB_STOPS: &str = "[...document.querySelectorAll('article.turn-block :is(button, a[href], input, textarea, select, [contenteditable=\"true\"], summary)')]\
    .filter(node => !node.closest('form, dialog, [role=\"menu\"], [role=\"listbox\"]')).map(node => node.tabIndex)";

const SCROLL_TOP: &str = "document.querySelector('.transcript').scrollTop";

/// Sizes of both find highlights and the current match's text.
const HIGHLIGHTS: &str = "(() => { const all = CSS.highlights.get('message-find'); \
    const current = CSS.highlights.get('message-find-current'); \
    const range = current && [...current][0]; \
    return { all: all ? all.size : -1, current: current ? current.size : -1, \
        text: range ? range.toString() : null, \
        turn: range ? range.startContainer.parentElement.closest('article.turn-block')?.id ?? null : null }; })()";

/// The current match's distance below the transcript's top edge, less its scroll padding.
const MATCH_OFFSET: &str =
    "(() => { const range = [...CSS.highlights.get('message-find-current')][0]; \
    const view = document.querySelector('.transcript'); \
    return Math.round(range.getBoundingClientRect().top - view.getBoundingClientRect().top \
        - parseFloat(getComputedStyle(view).scrollPaddingTop)); })()";

/// Waits for the find bar's match count to read `text`.
async fn match_count(page: &Browser, text: &str) -> Result<()> {
    until(&format!("find count {text}"), || async {
        let shown = page
            .evaluate("document.querySelector('.message-find__count')?.textContent ?? null")
            .await?;
        Ok((shown == text).then_some(()))
    })
    .await
}

/// A selected match sits 16px below the transcript's scroll padding, give or take rounding.
fn below_header(offset: &Value) -> bool {
    offset
        .as_f64()
        .is_some_and(|offset| (15.0..=16.0).contains(&offset))
}

async fn key_with_ctrl(page: &Browser, key: &str, code: u32) -> Result<()> {
    for kind in ["keyDown", "keyUp"] {
        page.call(
            "Input.dispatchKeyEvent",
            json!({"type": kind, "key": key, "code": format!("Key{}", key.to_ascii_uppercase()),
                "windowsVirtualKeyCode": code, "modifiers": 2}),
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn transcript_finds_matches_scrolls_from_the_minimap_and_skips_turn_controls() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        let asked = request.last_user_text();
        let mut deltas = vec![format!(
            "Answer to {}: the **needle** is in `here`.\n\n",
            asked.trim()
        )];
        deltas.extend((1..=30).map(|line| format!("Filler line {line} of the answer.\n\n")));
        Reply::deltas(deltas)
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("transcript-helpers", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        for round in 1..=3 {
            let composer = page.find("textbox", "Message Smoke Agent").await?;
            page.fill_element(composer, &format!("Question {round}")).await?;
            page.key("Enter").await?;
            page.wait_text(&format!("Answer to Question {round}: the needle"))
                .await?;
        }

        // Message times read as the browser's en-US hour and minute.
        let times = page
            .evaluate("[...document.querySelectorAll('time.message-time')].map(node => [node.textContent, \
                new Date(node.dateTime).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit' })])")
            .await?;
        let times = times.as_array().ok_or("message times")?;
        ensure!(
            times.len() >= 3
                && times.iter().all(|pair| pair[0] == pair[1]
                    && pair[0].as_str().is_some_and(|text| {
                        let bytes = text.as_bytes();
                        bytes.len() >= 7
                            && bytes[..2].iter().all(u8::is_ascii_digit)
                            && bytes[2] == b':'
                            && (text.ends_with("AM") || text.ends_with("PM"))
                    })),
            "message times: {times:?}"
        );

        // Controls inside turns leave the Tab order; Tab moves between turns.
        let stops = page.evaluate(TURN_TAB_STOPS).await?;
        let stops = stops.as_array().ok_or("tab stops")?;
        ensure!(
            !stops.is_empty() && stops.iter().all(|index| index == -1),
            "turn tab stops: {stops:?}"
        );

        // The minimap shows in a gutter wide enough beside the open details panel.
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1800, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        // The minimap preview shows the reply as plain text.
        let hit = page.find("button", "Jump to message: User message").await?;
        let rail = page
            .on(hit, "function() { const box = this.getBoundingClientRect(); return [box.x + box.width / 2, box.y + 1]; }")
            .await?;
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": rail[0], "y": rail[1]}),
        )
        .await?;
        page.find("button", "Jump to message: Question 1").await?;
        let preview = page
            .evaluate("document.querySelector('.timeline-minimap__preview span')?.textContent ?? null")
            .await?;
        ensure!(
            preview.as_str().is_some_and(|text| text.starts_with(
                "Answer to Question 1: the needle is in here. Filler line 1 of the answer. Filler line 2"
            )),
            "minimap preview: {preview}"
        );

        // The wheel over the minimap scrolls the transcript, which lies beside it: read from
        // the top, then wheel down over the rail.
        let center = page
            .evaluate("(() => { const box = document.querySelector('.transcript').getBoundingClientRect(); \
                return [box.x + box.width / 2, box.y + box.height / 2]; })()")
            .await?;
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": center[0], "y": center[1], "deltaX": 0, "deltaY": -100_000}),
        )
        .await?;
        until("the transcript at the top", || async {
            let top = page.evaluate(SCROLL_TOP).await?;
            Ok((top == 0).then_some(()))
        })
        .await?;
        page.find("button", "Jump to latest").await?;
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": rail[0], "y": rail[1], "deltaX": 0, "deltaY": 400}),
        )
        .await?;
        until("the transcript 400px down from the minimap wheel", || async {
            let top = page.evaluate(SCROLL_TOP).await?;
            Ok(top
                .as_f64()
                .filter(|top| (399.0..=401.0).contains(top))
                .map(|_| ()))
        })
        .await?;

        // Find highlights every match and moves between them.
        key_with_ctrl(page, "f", 70).await?;
        let search = page.find("searchbox", "Find in conversation").await?;
        page.fill_element(search, "NEEDLE").await?;
        match_count(page, "1 of 3").await?;
        let first = page.evaluate(HIGHLIGHTS).await?;
        ensure!(
            first["all"] == 3 && first["current"] == 1 && first["text"] == "needle",
            "first match: {first}"
        );
        let offset = page.evaluate(MATCH_OFFSET).await?;
        ensure!(below_header(&offset), "first match offset below the header: {offset}");
        page.key("Enter").await?;
        match_count(page, "2 of 3").await?;
        let second = page.evaluate(HIGHLIGHTS).await?;
        ensure!(
            second["current"] == 1 && second["text"] == "needle" && second["turn"] != first["turn"],
            "second match: {second}, first: {first}"
        );
        let offset = page.evaluate(MATCH_OFFSET).await?;
        ensure!(below_header(&offset), "second match offset below the header: {offset}");
        page.key("Shift+Enter").await?;
        match_count(page, "1 of 3").await?;
        ensure!(
            page.evaluate(HIGHLIGHTS).await?["turn"] == first["turn"],
            "Shift+Enter returns to the first match"
        );
        page.key("Escape").await?;
        page.gone("searchbox", "Find in conversation").await?;
        let cleared = page
            .evaluate("CSS.highlights.has('message-find') || CSS.highlights.has('message-find-current')")
            .await?;
        ensure!(cleared == false, "highlights stay after closing find");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn room_reply_opens_its_work_log_with_tool_steps() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        if request.called("list_agents") {
            Reply::text("Room answer after looking around.")
        } else {
            Reply::tool_call(&new_id(), "list_agents", json!({}))
        }
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let member = minarbot_testkit::providers::AgentSpec::new("Scout")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let room = app
        .post_expect(
            "/api/channels",
            json!({"id": new_id(), "name": "Team", "instructions": "Collaborate.",
                "members": [member["id"]], "lead": null}),
            201,
        )
        .await?;
    let room = room["id"].as_str().ok_or("room id")?.to_owned();
    app.post_expect(
        &format!("/api/channels/{room}/turns"),
        json!({"id": new_id(), "text": "Scout, who is around?"}),
        202,
    )
    .await?;
    browser::smoke("room-work-log", async |page: &Browser| {
        page.goto(&app.url(&format!("/rooms/{room}"))).await?;
        page.wait_text("Room answer after looking around.").await?;
        page.evaluate("document.querySelector('button.room-agent__status').click()")
            .await?;
        page.find("list", "Turn activity").await?;
        let steps = page
            .evaluate("[...document.querySelectorAll('.room-agent__activity .activity-list li')].map(item => \
                [item.textContent, item.querySelector('.activity-step-state')?.dataset.state ?? null])")
            .await?;
        let steps = steps.as_array().ok_or("work log")?;
        ensure!(
            steps.iter().any(|step| step == &json!(["List agents Completed", "Completed"])),
            "work log steps: {steps:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn room_pending_members_render_as_overlapping_avatar_stack_and_computer_lists_artcraft(
) -> Result<()> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let gate = Arc::new(AtomicBool::new(false));
    let responder_gate = gate.clone();
    model.respond(move |request| {
        let sys = request.system();
        let who = if sys.contains("You are Alpha") || request.mentions("Alpha") {
            "Alpha"
        } else {
            "Reply"
        };
        Reply::text(format!("{who} finished.")).until(responder_gate.clone())
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let alpha = minarbot_testkit::providers::AgentSpec::new("Alpha")
        .field("model", MODELS[0])
        .field("instructions", "You are Alpha.")
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let cyrus = minarbot_testkit::providers::AgentSpec::new("Cyrus")
        .field("model", MODELS[0])
        .field("instructions", "You are Cyrus.")
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let room = app
        .post_expect(
            "/api/channels",
            json!({"id": new_id(), "name": "Design Room", "instructions": "Collaborate.",
                "members": [alpha["id"], cyrus["id"]], "lead": null}),
            201,
        )
        .await?;
    let room = room["id"].as_str().ok_or("room id")?.to_owned();
    app.post_expect(
        &format!("/api/channels/{room}/turns"),
        json!({"id": new_id(), "text": "Everyone share a quick status update."}),
        202,
    )
    .await?;

    browser::smoke("room-pending-stack-and-artcraft", async |page: &Browser| {
        page.goto(&app.url(&format!("/rooms/{room}"))).await?;
        until("overlapping room pending avatar stack", || async {
            let state = page
                .evaluate(
                    "(() => { \
                        const stack = document.querySelector('.room-pending-stack:not([hidden])'); \
                        if (!stack) return null; \
                        const avatars = [...stack.querySelectorAll('.room-pending-stack__avatar')]; \
                        if (avatars.length < 2) return null; \
                        const r0 = avatars[0].getBoundingClientRect(); \
                        const r1 = avatars[1].getBoundingClientRect(); \
                        return { \
                            count: avatars.length, \
                            overlapsHorizontally: r1.left < r0.right && r1.left > r0.left, \
                            sameRow: Math.abs(r1.top - r0.top) <= 2, \
                            graduatedCount: document.querySelectorAll('.room-agent').length, \
                            text: stack.innerText \
                        }; \
                    })()",
                )
                .await?;
            if state.is_null() {
                return Ok(None);
            }
            let ok = state["overlapsHorizontally"] == true
                && state["sameRow"] == true
                && state["graduatedCount"] == 0;
            Ok(ok.then_some(state))
        })
        .await?;

        page.evaluate("document.querySelector('.room-pending-stack button')?.click()")
            .await?;
        page.find("region", "Pending reply details").await?;

        gate.store(true, Ordering::SeqCst);
        until("room replies graduate out of pending stack", || async {
            let done = page
                .evaluate(
                    "document.querySelectorAll('.room-agent').length >= 2 \
                     && !document.querySelector('.room-pending-stack:not([hidden])')",
                )
                .await?;
            Ok((done == true).then_some(()))
        })
        .await?;

        page.goto(&app.url("/settings/computer")).await?;
        page.wait_text("Applications").await?;
        page.wait_text("ArtCraft").await?;
        page.expect_clean("room pending stack and computer artcraft")?;
        Ok(())
    })
    .await
}
