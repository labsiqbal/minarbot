//! Stop takes Send's place in the composer once a turn starts. A second click on that spot
//! right after Send leaves the new turn running; Stop works once it has settled. Once a
//! turn finishes, the composer returns to Send even if the reply finished mid-read.

use super::*;
use minarbot_testkit::wait::until_within;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[tokio::test]
async fn a_second_click_after_send_does_not_stop_the_new_turn() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let finish = Arc::new(AtomicBool::new(false));
    let gate = finish.clone();
    model.respond(move |request| {
        if request.last_user_text() == "Keep going" {
            Reply::text("Kept going.").until(gate.clone())
        } else {
            Reply::hold()
        }
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("send-stop", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Keep going").await?;
        page.click("button", "Send message").await?;
        // The second click of a double click lands on Stop as soon as it appears.
        let stop = page.find("button", "Stop").await?;
        page.click_element(stop).await?;
        finish.store(true, Ordering::SeqCst);
        page.wait_text("Kept going.").await?;

        // A Stop that has settled stops the turn.
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Wait for me").await?;
        page.click("button", "Send message").await?;
        let stop = page.find("button", "Stop").await?;
        until("Stop ready", || async {
            let held = page
                .on(
                    stop,
                    "function() { return this.getAttribute('aria-disabled'); }",
                )
                .await?;
            Ok(held.is_null().then_some(()))
        })
        .await?;
        page.click_element(stop).await?;
        page.gone("button", "Stop").await?;
        page.expect_clean("send and stop")?;
        Ok(())
    })
    .await
}

/// Checks that typing a character shows the Send button and normal Enter hint (not Steer/Stop).
async fn expect_send_ready(page: &Browser, label: &str, step: &str) -> Result<()> {
    let composer = page.find("textbox", label).await?;
    page.fill_element(composer, "x").await?;
    until_within(
        &format!("{step}: Send button visible"),
        Duration::from_secs(5),
        || async {
            let found = page.query("button", Some("Send message"), None).await?;
            Ok((found.len() == 1).then_some(()))
        },
    )
    .await?;
    let hint = page
        .evaluate("document.getElementById('composer-shortcuts')?.textContent ?? ''")
        .await?;
    ensure!(
        hint.as_str()
            .is_some_and(|text| text.contains("Enter sends your message")),
        "{step}: composer hint stayed in running mode: {hint}"
    );
    page.fill_element(composer, "").await?;
    Ok(())
}

/// Decodes a `Fetch.getResponseBody` answer into text.
async fn response_body(page: &Browser, request_id: &str) -> Result<String> {
    let body = page
        .call("Fetch.getResponseBody", json!({"requestId": request_id}))
        .await?;
    let raw = body["body"].as_str().unwrap_or_default();
    if body["base64Encoded"] == true {
        let decoded = page.evaluate(&format!("atob({})", json!(raw))).await?;
        Ok(decoded.as_str().unwrap_or_default().to_owned())
    } else {
        Ok(raw.to_owned())
    }
}

/// Continues a response-stage paused request; one already released is ignored.
async fn continue_response(page: &Browser, request_id: &str) -> Result<()> {
    match page
        .call("Fetch.continueResponse", json!({"requestId": request_id}))
        .await
    {
        Err(error) if error.to_string().contains("Invalid InterceptionId") => Ok(()),
        other => other.map(drop),
    }
}

/// Opens Find in conversation (Ctrl+F), which toggles `chat.finding` and triggers a read cycle.
async fn open_find(page: &Browser) -> Result<()> {
    for kind in ["keyDown", "keyUp"] {
        page.call(
            "Input.dispatchKeyEvent",
            json!({"type": kind, "key": "f", "code": "KeyF",
                "windowsVirtualKeyCode": 70, "modifiers": 2}),
        )
        .await?;
    }
    page.find("searchbox", "Find in conversation").await?;
    Ok(())
}

/// Waits until the composer shows the running-turn shortcut hint (proving `/dispatch` has
/// populated `chat.active` and the initial stream handshake has completed).
async fn wait_running_hint(page: &Browser, step: &str) -> Result<()> {
    until(&format!("{step}: running shortcut hint"), || async {
        let hint = page
            .evaluate("document.getElementById('composer-shortcuts')?.textContent ?? ''")
            .await?;
        Ok(hint
            .as_str()
            .is_some_and(|text| text.contains("Enter queues a message"))
            .then_some(()))
    })
    .await
}

/// Proves the composer returns to Send after a turn finishes in both read-cycle races:
/// 1. The turn finishes after an earlier `/dispatch` read observed it running, before the
///    accompanying `/turns?after=` read reaches the server.
/// 2. A `/dispatch` response captured while the turn was running is held back until after
///    the turn has finished, then delivered.
#[tokio::test]
async fn composer_returns_to_send_when_turn_finishes_during_read_cycle() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let finish_first = Arc::new(AtomicBool::new(false));
    let finish_second = Arc::new(AtomicBool::new(false));
    let gate_first = finish_first.clone();
    let gate_second = finish_second.clone();
    model.respond(move |request| {
        if request.last_user_text().contains("First") {
            Reply::text("First done.").until(gate_first.clone())
        } else {
            Reply::text("Second done.").until(gate_second.clone())
        }
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let turns = format!("/api/agents/{agent}/turns");
    let label = "Message Smoke Agent";

    let turn1 = new_id();
    app.post_expect(&turns, json!({"id": turn1, "text": "First"}), 202)
        .await?;
    app.wait_status(&turns, &turn1, "running").await?;
    model.wait_calls(1).await?;

    browser::smoke("composer-running-state", async |page: &Browser| {
        // Phase 1: open while turn 1 is already running so initial load and SSE `hello` settle
        // with `chat.active == [turn1]`. Hold both `/turns?after=` and `/dispatch` at the request
        // stage: `/dispatch` must not be sent while `/turns?after=` is still in flight, and once
        // turn 1 finishes before `/turns?after=` reaches the server, Send comes back.
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", label).await?;
        page.wait_text("First").await?;
        wait_running_hint(page, "turn 1 running").await?;

        page.call(
            "Fetch.enable",
            json!({"patterns": [
                {"urlPattern": format!("*{turns}*"), "requestStage": "Request"},
                {"urlPattern": "*dispatch*", "requestStage": "Request"},
            ]}),
        )
        .await?;
        open_find(page).await?;
        let early_dispatch = std::cell::Cell::new(false);
        let held_turns = until("paused turns read", || async {
            let mut found = None;
            for request in page.paused() {
                let url = request["request"]["url"].as_str().unwrap_or_default();
                if url.contains("/dispatch") {
                    early_dispatch.set(true);
                    page.resume(&request).await?;
                } else if found.is_none()
                    && request["request"]["method"] == "GET"
                    && url.contains("/turns?after=")
                {
                    found = Some(request);
                } else {
                    page.resume(&request).await?;
                }
            }
            Ok(found)
        })
        .await?;
        // A parallel `/dispatch` fired before `/turns?after=` arrives within the same tick.
        let deadline = Instant::now() + Duration::from_millis(250);
        while !early_dispatch.get() && Instant::now() < deadline {
            for request in page.paused() {
                if request["request"]["url"]
                    .as_str()
                    .is_some_and(|url| url.contains("/dispatch"))
                {
                    early_dispatch.set(true);
                }
                page.resume(&request).await?;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        finish_first.store(true, Ordering::SeqCst);
        app.wait_status(&turns, &turn1, "done").await?;
        page.resume(&held_turns).await?;
        page.stop_pausing().await?;
        ensure!(
            !early_dispatch.get(),
            "/dispatch was requested before /turns?after= finished"
        );
        page.wait_text("First done.").await?;
        expect_send_ready(page, label, "after turn finished before turns read").await?;

        // Phase 2: hold a `/dispatch` response that still lists turn 2 as running until after
        // turn 2 has finished on the server, then deliver that stale response.
        let turn2 = new_id();
        app.post_expect(&turns, json!({"id": turn2, "text": "Second"}), 202)
            .await?;
        app.wait_status(&turns, &turn2, "running").await?;
        model.wait_calls(2).await?;
        page.reload().await?;
        page.find("textbox", label).await?;
        page.wait_text("Second").await?;
        wait_running_hint(page, "turn 2 running").await?;

        page.call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*dispatch*", "requestStage": "Response"}]}),
        )
        .await?;
        open_find(page).await?;
        let held_dispatch = until("paused running dispatch response", || async {
            let mut found = None;
            for request in page.paused() {
                let id = request["requestId"].as_str().ok_or("paused request id")?;
                if found.is_none() && response_body(page, id).await?.contains(&turn2) {
                    found = Some(id.to_owned());
                } else {
                    continue_response(page, id).await?;
                }
            }
            Ok(found)
        })
        .await?;
        finish_second.store(true, Ordering::SeqCst);
        app.wait_status(&turns, &turn2, "done").await?;
        // Give an independent read cycle a chance to finish applying the `done` turns page
        // while `/dispatch` is still held (bounded so serialized reads do not wait long).
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if page.text().await?.contains("Second done.") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        continue_response(page, &held_dispatch).await?;
        for extra in page.paused() {
            if let Some(id) = extra["requestId"].as_str() {
                continue_response(page, id).await?;
            }
        }
        page.call("Fetch.disable", json!({})).await?;
        page.wait_text("Second done.").await?;
        expect_send_ready(page, label, "after delayed dispatch response").await?;
        page.expect_clean("composer running state")?;
        Ok(())
    })
    .await
}
