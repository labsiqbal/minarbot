//! The conversation keeps working with any text: emoji and curly quotes typed into the
//! composer, sent, kept as a draft across a reload and shown in the Swarm panel; and typing
//! stays quick with a long conversation on screen.

use super::*;
use minarbot_testkit::providers::AgentSpec;

/// Types `text` into the composer `label` one character at a time, as a keyboard would, so
/// each prefix of it reaches the composer as its own input.
async fn type_text(page: &Browser, label: &str, text: &str) -> Result<()> {
    let composer = page.find("textbox", label).await?;
    page.on(composer, "function() { this.focus(); }").await?;
    for character in text.chars() {
        page.call("Input.insertText", json!({"text": character.to_string()}))
            .await?;
    }
    Ok(())
}

/// The composer's current value.
async fn composer_value(page: &Browser, label: &str) -> Result<Value> {
    let composer = page.find("textbox", label).await?;
    page.on(composer, "function() { return this.value; }").await
}

/// Proves the client still reacts: a typed character enables Send, and clearing it disables
/// Send again.
async fn still_responds(page: &Browser, label: &str, step: &str) -> Result<()> {
    let composer = page.find("textbox", label).await?;
    page.fill_element(composer, "x").await?;
    let send = page.find("button", "Send message").await?;
    until(&format!("{step}: Send enabled"), || async {
        Ok((page
            .on(send, "function() { return this.disabled; }")
            .await?
            == false)
            .then_some(()))
    })
    .await?;
    page.fill_element(composer, "").await?;
    until(&format!("{step}: Send hidden"), || async {
        Ok((page.on(send, "function() { return this.hidden; }").await? == true).then_some(()))
    })
    .await
}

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

#[tokio::test]
async fn composer_draft_and_swarm_panel_survive_emoji_and_curly_quotes() -> Result<()> {
    let root = TestRoot::new()?;
    let (app, _model, agent) = echo_agent(&root).await?;
    let label = "Message Smoke Agent";
    browser::smoke("any-text", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        // Each message has a multi-byte character across its sixth byte once typed.
        for message in ["👍👍 nice", "’Hi’ there", "ok 👍"] {
            type_text(page, label, message).await?;
            page.key("Enter").await?;
            page.wait_text(&format!("Echo: {message}")).await?;
        }
        still_responds(page, label, "after sending").await?;
        // A draft that starts with a curly quote comes back after a reload.
        let draft = "’é漢 draft";
        type_text(page, label, draft).await?;
        page.reload().await?;
        until("restored draft", || async {
            Ok((composer_value(page, label).await? == draft).then_some(()))
        })
        .await?;
        // A swarm goal in curly quotes and emoji opens the Swarm panel with that goal.
        let composer = page.find("textbox", label).await?;
        page.fill_element(composer, "").await?;
        type_text(page, label, "/swarm ’Plan’ 👍 the launch").await?;
        page.key("Enter").await?;
        page.wait_text("Echo: /swarm ’Plan’ 👍 the launch").await?;
        let panel = page.find("dialog", "Conversation panel").await?;
        until("swarm goal in the panel", || async {
            let text = page
                .on(panel, "function() { return this.innerText; }")
                .await?;
            Ok(text
                .as_str()
                .is_some_and(|text| text.contains("’Plan’ 👍 the launch"))
                .then_some(()))
        })
        .await?;
        still_responds(page, label, "with the Swarm panel open").await?;
        Ok(())
    })
    .await
}

/// Records every keyboard and input event's duration (input to next paint) by interaction.
const OBSERVE_KEYS: &str = "(() => { window.__keyTimes = new Map(); \
    new PerformanceObserver(list => { for (const entry of list.getEntries()) { \
        if (!entry.interactionId) continue; \
        const seen = window.__keyTimes.get(entry.interactionId) ?? 0; \
        window.__keyTimes.set(entry.interactionId, Math.max(seen, entry.duration)); } }) \
        .observe({ type: 'event', durationThreshold: 16, buffered: false }); return true; })()";

/// Resolves after the next frame has painted.
pub(super) const NEXT_PAINT: &str =
    "new Promise(done => requestAnimationFrame(() => setTimeout(() => done(true), 0)))";

/// Types `count` letters into the focused composer, each after the last one painted, and
/// returns the median time from key press to paint in milliseconds, with the style
/// recalculation time per key that Chrome reports.
async fn typing_cost(page: &Browser, count: usize) -> Result<(f64, f64)> {
    page.evaluate(OBSERVE_KEYS).await?;
    page.call("Performance.enable", json!({})).await?;
    let recalc = async || -> Result<f64> {
        let metrics = page.call("Performance.getMetrics", json!({})).await?;
        Ok(metrics["metrics"]
            .as_array()
            .and_then(|all| all.iter().find(|m| m["name"] == "RecalcStyleDuration"))
            .and_then(|m| m["value"].as_f64())
            .unwrap_or_default())
    };
    let before = recalc().await?;
    for index in 0..count {
        let letter = char::from(b'a' + (index % 26) as u8).to_string();
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({"type": kind, "key": letter, "code": format!("Key{}", letter.to_ascii_uppercase()),
                "windowsVirtualKeyCode": 65 + (index % 26)});
            if kind == "keyDown" {
                event["text"] = json!(letter);
            }
            page.call("Input.dispatchKeyEvent", event).await?;
        }
        page.evaluate(NEXT_PAINT).await?;
    }
    page.evaluate(NEXT_PAINT).await?;
    let style = (recalc().await? - before) * 1000.0 / count as f64;
    // Keys under the observer's 16 ms threshold report no entry; they count as 16 ms.
    let times = page
        .evaluate(&format!(
            "(() => {{ const times = [...window.__keyTimes.values()]; \
             while (times.length < {count}) times.push(16); \
             times.sort((a, b) => a - b); return times[Math.floor(times.length / 2)]; }})()"
        ))
        .await?;
    Ok((times.as_f64().ok_or("no key timings")?, style))
}

/// The one smoke that measures time. Typing takes about 16 ms a key with 100 turns on
/// screen; restyling the whole transcript on each key took 280 ms or more. The 120 ms bound
/// leaves room for a busy runner and still fails that.
#[tokio::test]
async fn typing_stays_quick_with_a_hundred_turns_on_screen() -> Result<()> {
    let root = TestRoot::new()?;
    let (app, _model, agent) = echo_agent(&root).await?;
    let turns = format!("/api/agents/{agent}/turns");
    let label = "Message Smoke Agent";
    let mut empty = (0.0, 0.0);
    browser::smoke("typing-latency-empty", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", label).await?;
        page.on(composer, "function() { this.focus(); }").await?;
        empty = typing_cost(page, 24).await?;
        Ok(())
    })
    .await?;
    for index in 0..100 {
        let turn = new_id();
        app.post_expect(
            &turns,
            json!({"id": turn, "text": format!("Question {index}: what is in line {index}?")}),
            202,
        )
        .await?;
        app.wait_status(&turns, &turn, "done").await?;
    }
    browser::smoke("typing-latency-full", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.wait_text("Echo: Question 99: what is in line 99?").await?;
        let composer = page.find("textbox", label).await?;
        page.on(composer, "function() { this.focus(); }").await?;
        let full = typing_cost(page, 24).await?;
        eprintln!(
            "typing: empty median {:.0} ms (style {:.1} ms/key), 100 turns median {:.0} ms (style {:.1} ms/key)",
            empty.0, empty.1, full.0, full.1
        );
        ensure!(
            full.0 <= 120.0,
            "typing with 100 turns takes {:.0} ms a key (empty: {:.0} ms)",
            full.0,
            empty.0
        );
        Ok(())
    })
    .await
}
