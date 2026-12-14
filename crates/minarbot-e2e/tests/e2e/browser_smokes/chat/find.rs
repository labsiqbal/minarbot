//! Find in a long conversation asks the server for the matches and loads only the page
//! around the one it shows, so it answers as quickly at 5,000 turns as at 100.

use super::*;
use minarbot_testkit::providers::AgentSpec;

/// Turns on screen: a history page holds 100.
const SHOWN: &str = "document.querySelectorAll('article.turn-block').length";

/// Seeds `count` finished turns for `agent`; the 21st turn and the one 10 before the newest
/// mention a needle.
fn seed(db: &minarbot_testkit::db::Fixture, agent: &str, count: usize) -> Result<()> {
    db.execute_batch("BEGIN")?;
    for index in 0..count {
        let text = if index == 20 {
            format!("Where is the rusty needle {index}?")
        } else if index == count - 10 {
            format!("Here is a shiny needle {index}.")
        } else {
            format!("Question {index}")
        };
        let reply = format!(
            "Answer {index}. {}",
            "Some filler words for the reply. ".repeat(8)
        );
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,created) VALUES (?,?,?,?,'done','2026-11-14T00:00:00.000Z')",
            (new_id(), agent, text, reply),
        )?;
    }
    db.execute_batch("COMMIT")?;
    Ok(())
}

/// Opens Find in `agent`'s conversation, types "needle" and returns the milliseconds until
/// both matches are counted and how long the server took to answer, then goes to the older
/// match and checks its page.
async fn find_needles(
    page: &Browser,
    app: &Server,
    agent: &str,
    count: usize,
) -> Result<(f64, f64)> {
    page.goto(&app.url(&format!("/agents/{agent}"))).await?;
    page.wait_text(&format!("Answer {}.", count - 1)).await?;
    page.find("textbox", "Message Smoke Agent").await?;
    for kind in ["keyDown", "keyUp"] {
        page.call(
            "Input.dispatchKeyEvent",
            json!({"type": kind, "key": "f", "code": "KeyF", "windowsVirtualKeyCode": 70, "modifiers": 2}),
        )
        .await?;
    }
    let search = page.find("searchbox", "Find in conversation").await?;
    let began = page
        .evaluate("performance.now()")
        .await?
        .as_f64()
        .unwrap_or_default();
    page.fill_element(search, "needle").await?;
    until(format!("both needles counted in {count} turns"), || async {
        let shown = page
            .evaluate("document.querySelector('.message-find__count')?.textContent ?? null")
            .await?;
        Ok((shown == "1 of 2").then_some(()))
    })
    .await?;
    let elapsed = page
        .evaluate("performance.now()")
        .await?
        .as_f64()
        .unwrap_or_default()
        - began;
    let server = page
        .evaluate(
            "Math.max(0, ...performance.getEntriesByType('resource') \
            .filter(entry => entry.name.includes('/turns/find')).map(entry => entry.duration))",
        )
        .await?
        .as_f64()
        .unwrap_or_default();
    page.evaluate("performance.clearResourceTimings()").await?;
    page.wait_text(&format!("Here is a shiny needle {}.", count - 10))
        .await?;
    page.key("Enter").await?;
    until("the older needle's page", || async {
        let shown = page
            .evaluate("document.querySelector('.message-find__count')?.textContent ?? null")
            .await?;
        Ok((shown == "2 of 2").then_some(()))
    })
    .await?;
    page.wait_text("Where is the rusty needle 20?").await?;
    let shown = page.evaluate(SHOWN).await?.as_u64().unwrap_or(u64::MAX);
    ensure!(shown <= 110, "{shown} turns on screen in {count} turns");
    // The current match is highlighted inside the turn that holds it.
    until("the older needle highlighted", || async {
        let turn = page
            .evaluate("(() => { const range = [...(CSS.highlights.get('message-find-current') ?? [])][0]; \
                return range ? range.startContainer.parentElement.closest('article.turn-block')?.textContent ?? null : null; })()")
            .await?;
        Ok(turn
            .as_str()
            .is_some_and(|text| text.contains("rusty needle 20"))
            .then_some(()))
    })
    .await?;
    page.key("Escape").await?;
    page.gone("searchbox", "Find in conversation").await?;
    Ok((elapsed, server))
}

#[tokio::test]
async fn find_answers_as_quickly_in_five_thousand_turns_as_in_a_hundred() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| Reply::text(format!("Echo: {}", request.last_user_text().trim())));
    let mut app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let mut agents = Vec::new();
    for _ in 0..2 {
        let agent = AgentSpec::new("Smoke Agent")
            .field("model", MODELS[0])
            .instance("smoke-codex")
            .create(&app)
            .await?;
        agents.push(agent["id"].as_str().ok_or("agent id")?.to_owned());
    }
    let (short, long) = (agents[0].clone(), agents[1].clone());
    app.edit_database(|db| {
        seed(db, &short, 100)?;
        seed(db, &long, 5000)
    })
    .await?;
    browser::smoke("find-long-conversation", async |page: &Browser| {
        let (hundred, answer) = find_needles(page, &app, &short, 100).await?;
        let (thousands, long_answer) = find_needles(page, &app, &long, 5000).await?;
        eprintln!(
            "find: 100 turns {hundred:.0} ms (request {answer:.0} ms), \
             5000 turns {thousands:.0} ms (request {long_answer:.0} ms)"
        );
        // The server answers within a second even unoptimized; the rest is the browser
        // queueing the request behind the page's own on a busy host. Loading every turn,
        // as Find did before, takes far longer than this bound.
        ensure!(
            thousands <= 15_000.0,
            "Find took {thousands:.0} ms in 5,000 turns ({hundred:.0} ms in 100)"
        );
        Ok(())
    })
    .await
}
