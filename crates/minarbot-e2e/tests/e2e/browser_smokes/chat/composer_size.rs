//! The composer grows and shrinks with its draft while the conversation above it stays still.

use super::any_text::NEXT_PAINT;
use super::*;

const LABEL: &str = "Message Smoke Agent";

/// Records each position the transcript scrolls to, with its height and its content's, before
/// the page's own handler can correct it, and each new height the composer is painted at.
const WATCH: &str = "(() => { window.__scrolls = []; window.__heights = []; \
    new ResizeObserver(entries => window.__heights.push(entries[0].contentRect.height)) \
        .observe(document.querySelector('.composer__input')); \
    document.addEventListener('scroll', event => { \
        const node = event.target; \
        if (node.matches?.('.transcript')) \
            window.__scrolls.push([node.scrollTop, node.clientHeight, node.scrollHeight]); \
    }, { capture: true }); return true; })()";

/// Types each character of `text` at the end of the focused draft, painting after each.
async fn type_painted(page: &Browser, text: &str) -> Result<()> {
    for character in text.chars() {
        if character == '\n' {
            page.key("Shift+Enter").await?;
        } else {
            page.call("Input.insertText", json!({"text": character.to_string()}))
                .await?;
        }
        page.evaluate(NEXT_PAINT).await?;
    }
    // A scroll during the last paint reports its event in the next frame.
    page.evaluate(NEXT_PAINT).await?;
    Ok(())
}

async fn number(page: &Browser, expression: &str) -> Result<f64> {
    let value = page.evaluate(expression).await?;
    value
        .as_f64()
        .ok_or_else(|| format!("{expression}: {value}").into())
}

async fn height(page: &Browser) -> Result<f64> {
    number(
        page,
        "document.querySelector('.composer__input').getBoundingClientRect().height",
    )
    .await
}

async fn wait_height(page: &Browser, step: &str, expected: f64) -> Result<()> {
    until(&format!("{step}: composer {expected} px high"), || async {
        Ok((height(page).await? == expected).then_some(()))
    })
    .await
}

async fn wait_gap(page: &Browser, step: &str, range: std::ops::Range<f64>) -> Result<()> {
    until(
        &format!("{step}: transcript {range:?} px from its end"),
        || async {
            Ok(range
                .contains(&number(page, TRANSCRIPT_GAP).await?)
                .then_some(()))
        },
    )
    .await
}

/// Types `text`, which leaves the draft's line count alone, and checks that neither the
/// composer's height nor the transcript changes, not even for one frame.
async fn types_in_place(page: &Browser, step: &str, text: &str) -> Result<()> {
    page.evaluate(NEXT_PAINT).await?;
    page.evaluate(NEXT_PAINT).await?;
    page.evaluate("window.__scrolls.length = window.__heights.length = 0")
        .await?;
    let before = height(page).await?;
    let top = number(page, "document.querySelector('.transcript').scrollTop").await?;
    let size = page
        .evaluate(
            "(() => { const node = document.querySelector('.transcript'); \
                   return [node.clientHeight, node.scrollHeight]; })()",
        )
        .await?;
    type_painted(page, text).await?;
    let after = height(page).await?;
    ensure!(after == before, "{step}: composer went {before} -> {after}");
    let heights = page.evaluate("window.__heights").await?;
    ensure!(
        heights == json!([]),
        "{step}: composer at {before} was painted at {heights}"
    );
    let scrolls = page.evaluate("window.__scrolls").await?;
    ensure!(
        scrolls == json!([]),
        "{step}: transcript at {top} of {size} scrolled to {scrolls}"
    );
    let now = number(page, "document.querySelector('.transcript').scrollTop").await?;
    ensure!(now == top, "{step}: transcript moved {top} -> {now}");
    Ok(())
}

async fn journey(page: &Browser, url: &str) -> Result<()> {
    page.goto(url).await?;
    page.fill("textbox", LABEL, "First").await?;
    page.key("Enter").await?;
    page.wait_text("Answered: First").await?;
    // The transcript drops the running reply's status line when the turn ends.
    page.gone("button", "Stop").await?;
    wait_gap(page, "after the first reply", 0.0..2.0).await?;
    page.evaluate(WATCH).await?;
    let resting = height(page).await?;
    types_in_place(page, "first line", "Hello").await?;

    // Four lines: taller, and the transcript still ends at its last message.
    type_painted(page, "\ntwo\nthree\nfour").await?;
    let tall = height(page).await?;
    ensure!(tall > resting, "four lines kept the height {resting}");
    let heights = page.evaluate("window.__heights").await?;
    ensure!(heights != json!([]), "growing to {tall} went unrecorded");
    wait_gap(page, "with four lines", 0.0..2.0).await?;
    types_in_place(page, "four lines, at the end", " more").await?;

    // Reading a little above the end, within the composer's height of it.
    let center = page
        .evaluate(
            "(() => { const box = document.querySelector('.transcript').getBoundingClientRect(); \
             return [box.x + box.width / 2, box.y + box.height / 2]; })()",
        )
        .await?;
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseWheel", "x": center[0], "y": center[1], "deltaX": 0, "deltaY": -40}),
    )
    .await?;
    wait_gap(page, "scrolled up", 38.0..42.0).await?;
    page.find("button", "Jump to latest").await?;
    types_in_place(page, "four lines, scrolled up", " text").await?;
    page.click("button", "Jump to latest").await?;
    wait_gap(page, "back at the end", 0.0..2.0).await?;

    // Past its largest size the draft scrolls inside the composer.
    let composer = page.find("textbox", LABEL).await?;
    page.on(composer, "function() { this.focus(); }").await?;
    type_painted(page, &"\nline".repeat(10)).await?;
    let largest = height(page).await?;
    ensure!(largest > tall, "fourteen lines kept the height {tall}");
    types_in_place(page, "past the largest size", "\nline").await?;
    let scrolls = page
        .on(
            composer,
            "function() { return this.scrollHeight > this.clientHeight \
             && getComputedStyle(this).overflowY === 'auto'; }",
        )
        .await?;
    ensure!(scrolls == true, "a long draft does not scroll");
    wait_gap(page, "with a long draft", 0.0..2.0).await?;
    types_in_place(page, "long draft", " more").await?;

    // Deleting some or all of the text and sending each bring the resting height back.
    page.fill_element(composer, "Short").await?;
    wait_height(page, "after deleting", resting).await?;
    type_painted(page, "\ntwo\nthree\nfour").await?;
    wait_height(page, "before clearing", tall).await?;
    page.fill_element(composer, "").await?;
    wait_height(page, "after clearing", resting).await?;
    page.fill_element(composer, "Short").await?;
    type_painted(page, "\ntwo\nthree\nSecond").await?;
    wait_height(page, "before sending", tall).await?;
    page.key("Enter").await?;
    page.wait_text("Answered: Second").await?;
    wait_height(page, "after sending", resting).await?;
    wait_gap(page, "after the second reply", 0.0..2.0).await
}

#[tokio::test]
async fn typing_resizes_the_composer_without_moving_the_transcript() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        let asked = request.last_user_text();
        let last = asked.trim().lines().last().unwrap_or_default().to_owned();
        let lines = "A line of a long answer.\n\n".repeat(40);
        Reply::text(format!("{lines}Answered: {last}"))
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    for (name, phone) in [("composer-size", false), ("composer-size-phone", true)] {
        let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
            .field("model", MODELS[0])
            .instance("smoke-codex")
            .create(&app)
            .await?;
        let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
        let url = app.url(&format!("/agents/{agent}"));
        browser::smoke(name, async |page: &Browser| {
            if phone {
                page.phone(390, 844).await?;
            }
            journey(page, &url).await
        })
        .await?;
    }
    Ok(())
}
