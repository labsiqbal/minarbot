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
    time::Duration,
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

/// Resumes a paused request and reports whether it was still live (`false`
/// when Chrome had already aborted it, e.g. from an earlier polling epoch).
async fn resume_live(page: &Browser, request: &Value) -> Result<bool> {
    let id = request["requestId"].as_str().ok_or("paused request id")?;
    match page
        .call("Fetch.continueRequest", json!({"requestId": id}))
        .await
    {
        Ok(_) => Ok(true),
        Err(error) if error.to_string().contains("Invalid InterceptionId") => Ok(false),
        Err(error) => Err(error),
    }
}

/// Opens Find in conversation (Ctrl+F), which toggles `chat.finding` and starts a new read epoch.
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
/// populated `chat.active`).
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

/// Proves the composer returns to Send when a running turn finishes mid-read:
/// `/dispatch` must not be requested while `/turns?after=` is still in flight,
/// so once the turn finishes before `/turns?after=` completes, the subsequent
/// `/dispatch` read sees the idle state and returns the composer to Send.
#[tokio::test]
async fn composer_returns_to_send_when_turn_finishes_during_read_cycle() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let finish = Arc::new(AtomicBool::new(false));
    let gate = finish.clone();
    model.respond(move |_| Reply::text("First done.").until(gate.clone()));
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

    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "First"}), 202)
        .await?;
    app.wait_status(&turns, &turn, "running").await?;
    model.wait_calls(1).await?;

    browser::smoke("composer-running-state", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", label).await?;
        page.wait_text("First").await?;
        wait_running_hint(page, "turn running").await?;

        page.pause_patterns(vec![
            json!({"urlPattern": format!("*{turns}?*"), "requestStage": "Request"}),
            json!({"urlPattern": "*dispatch*", "requestStage": "Request"}),
        ])
        .await?;
        for request in page.paused() {
            page.resume(&request).await?;
        }
        open_find(page).await?;

        let early_dispatch = std::cell::Cell::new(false);
        let held_turns = std::cell::RefCell::new(Vec::<Value>::new());
        until("paused turns read", || async {
            for request in page.paused() {
                let url = request["request"]["url"].as_str().unwrap_or_default();
                if url.contains("/dispatch") {
                    if resume_live(page, &request).await? {
                        early_dispatch.set(true);
                    }
                } else if request["request"]["method"] == "GET" && url.contains("/turns?after=") {
                    held_turns.borrow_mut().push(request);
                } else {
                    page.resume(&request).await?;
                }
            }
            Ok((!held_turns.borrow().is_empty()).then_some(()))
        })
        .await?;

        finish.store(true, Ordering::SeqCst);
        app.wait_status(&turns, &turn, "done").await?;
        for request in page.paused() {
            let url = request["request"]["url"].as_str().unwrap_or_default();
            if url.contains("/dispatch") {
                if resume_live(page, &request).await? {
                    early_dispatch.set(true);
                }
            } else if request["request"]["method"] == "GET" && url.contains("/turns?after=") {
                held_turns.borrow_mut().push(request);
            } else {
                page.resume(&request).await?;
            }
        }
        let held = held_turns.into_inner();
        for request in &held {
            page.resume(request).await?;
        }
        page.stop_pausing().await?;

        ensure!(
            !early_dispatch.get(),
            "/dispatch was requested before /turns?after= finished"
        );
        page.wait_text("First done.").await?;
        expect_send_ready(page, label, "after turn finished during read cycle").await?;
        page.expect_clean("composer running state")?;
        Ok(())
    })
    .await
}
