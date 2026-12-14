//! The client on a poor network: it starts on a slow link, and a request
//! that never answers ends with an error and a retry instead of holding
//! back the conversation.

use super::*;
use minarbot_testkit::{providers::AgentSpec, wait::until_within};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

async fn echo_agent(root: &TestRoot) -> Result<(Server, ScriptedModel, String)> {
    let model = catalog_model().await?;
    model.respond(|request| Reply::text(format!("Echo: {}", request.last_user_text().trim())));
    let app = start(root).await?;
    seed_instance(&app, root, &model).await?;
    let agent = AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    Ok((app, model, agent))
}

/// Opens `url` on a link of `kbit` kilobits per second and returns the
/// seconds until the composer shows, and whether start-up showed its
/// progress in the meantime.
async fn start_on(page: &Browser, url: &str, kbit: u32) -> Result<(f64, bool)> {
    page.goto("about:blank").await?;
    page.call("Network.clearBrowserCache", json!({})).await?;
    page.throttle(kbit, 150).await?;
    let began = Instant::now();
    page.call("Page.navigate", json!({"url": url})).await?;
    let progress = &Cell::new(false);
    until_within(
        format!("the conversation on a {kbit} kbit/s link"),
        Duration::from_secs(300),
        || async {
            let status = page
                .evaluate("document.getElementById('appearance-startup')?.textContent ?? ''")
                .await?;
            if status.as_str().is_some_and(|text| text.ends_with(" MB")) {
                progress.set(true);
            }
            let stuck = page
                .evaluate("document.querySelector('.app-boot.is-stuck:not([hidden])') !== null")
                .await?;
            ensure!(stuck == false, "start-up gave up: {status}");
            let ready = page
                .query("textbox", Some("Message Smoke Agent"), None)
                .await?;
            Ok((!ready.is_empty()).then_some(()))
        },
    )
    .await?;
    let seconds = began.elapsed().as_secs_f64();
    page.throttle(0, 0).await?;
    Ok((seconds, progress.get()))
}

#[tokio::test]
async fn the_app_starts_on_a_slow_link_and_shows_its_progress() -> Result<()> {
    let root = TestRoot::new()?;
    let (app, _model, agent) = echo_agent(&root).await?;
    let url = app.url(&format!("/agents/{agent}"));
    browser::smoke("slow-link-start", async |page: &Browser| {
        let (megabit, _) = start_on(page, &url, 1000).await?;
        let (slow, progress) = start_on(page, &url, 400).await?;
        eprintln!("start-up: 1 Mbit/s {megabit:.1} s, 400 kbit/s {slow:.1} s");
        ensure!(progress, "start-up on 400 kbit/s showed no progress");
        Ok(())
    })
    .await
}

/// Resumes every paused request except `held`, which stays unanswered.
async fn pass_all_but(page: &Browser, held: &Value) -> Result<()> {
    for request in page.paused() {
        if request["requestId"] != held["requestId"] {
            page.resume(&request).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_request_that_never_answers_ends_and_holds_nothing_back() -> Result<()> {
    let root = TestRoot::new()?;
    let (app, _model, agent) = echo_agent(&root).await?;
    let turns = format!("/api/agents/{agent}/turns");
    browser::smoke("request-time-limits", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.fill("textbox", "Message Smoke Agent", "First").await?;
        page.key("Enter").await?;
        page.wait_text("Echo: First").await?;

        // The page reads the conversation when a change is announced; that
        // read never gets an answer.
        page.pause_requests(&format!("*{turns}*")).await?;
        let id = new_id();
        app.post_expect(&turns, json!({"id": id, "text": "Second"}), 202)
            .await?;
        let held = until("a read of the conversation", || async {
            let mut found = None;
            for request in page.paused() {
                let read = request["request"]["method"] == "GET"
                    && request["request"]["url"]
                        .as_str()
                        .is_some_and(|url| url.contains("/turns?after="));
                if found.is_none() && read {
                    found = Some(request);
                } else {
                    page.resume(&request).await?;
                }
            }
            Ok(found)
        })
        .await?;
        app.wait_status(&turns, &id, "done").await?;
        let began = Instant::now();
        until_within(
            "the reply despite the held read",
            Duration::from_secs(45),
            || async {
                pass_all_but(page, &held).await?;
                Ok(page.text().await?.contains("Echo: Second").then_some(()))
            },
        )
        .await?;
        eprintln!(
            "reply shown {:.1} s after it arrived",
            began.elapsed().as_secs_f64()
        );

        // A send that never gets an answer keeps its message for a retry
        // under the same ID.
        page.fill("textbox", "Message Smoke Agent", "Third").await?;
        page.key("Enter").await?;
        let send = until("the send", || async {
            let mut found = None;
            for request in page.paused() {
                if found.is_none() && request["request"]["method"] == "POST" {
                    found = Some(request);
                } else {
                    page.resume(&request).await?;
                }
            }
            Ok(found)
        })
        .await?;
        until_within("the uncertain send", Duration::from_secs(45), || async {
            pass_all_but(page, &send).await?;
            Ok(page
                .text()
                .await?
                .contains("Send outcome is uncertain")
                .then_some(()))
        })
        .await?;
        page.stop_pausing().await?;
        page.click("button", "Retry send").await?;
        page.wait_text("Echo: Third").await?;
        page.wait_no_text("Send outcome is uncertain").await?;
        let rows = app.get_expect(&turns, 200).await?;
        let sent = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["text"] == "Third")
            .count();
        ensure!(sent == 1, "{sent} messages saved for one send");
        // The time limits ended the held requests: nothing else failed.
        for problem in page.take_problems() {
            ensure!(
                problem.contains("ERR_ABORTED") || problem.contains("canceled"),
                "unexpected problem: {problem}"
            );
        }
        Ok(())
    })
    .await
}
