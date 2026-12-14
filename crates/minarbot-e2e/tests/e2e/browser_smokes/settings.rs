//! Settings opens as one floating dialog and keeps its navigation mounted.
use super::*;

mod backup;

pub(super) async fn check_sections(page: &Browser) -> Result<()> {
    let nav = page.find("navigation", "Settings").await?;
    let floating = page
        .evaluate(
            "(() => {
        const dialog = document.querySelector('#appearance-dialog:modal');
        if (!dialog) return false;
        const box = dialog.getBoundingClientRect();
        return box.x >= 20 && box.y >= 20 &&
            Math.abs(box.left + box.right - innerWidth) < 2 &&
            Math.abs(box.top + box.bottom - innerHeight) < 2;
    })()",
        )
        .await?;
    ensure!(
        floating == true,
        "desktop Settings did not float over the workspace"
    );
    let sections = page.query("button", None, Some(nav)).await?;
    ensure!(sections.len() >= 10, "settings sections: {sections:?}");
    for (_, section) in &sections {
        let button = page.find_in("button", section, Some(nav)).await?;
        page.click_element(button).await?;
        page.find("heading", section).await?;
        page.expect_clean(section)?;
        same_document(page, section).await?;
    }
    Ok(())
}

/// Holds every request whose URL contains `part`, and whose method is `method` when one is
/// given, until `window.__release()` runs; that resolves once the held requests answered.
pub(super) const HOLD_REQUESTS: &str = "(part, method) => { const fetch = window.fetch; let release; \
    const gate = new Promise(done => { release = done; }); const held = []; \
    window.__release = () => { release(); return Promise.allSettled(held).then(() => true); }; \
    window.fetch = (input, init) => { const verb = (init?.method ?? input?.method ?? 'GET').toUpperCase(); \
        if (!String(input?.url ?? input).includes(part) || method && verb !== method) return fetch(input, init); \
        const answer = gate.then(() => fetch(input, init)); held.push(answer); return answer; }; return true; }";

/// A panel closed while its data is loading takes the late answer without stopping
/// Minarbot.
#[tokio::test]
async fn leaving_a_loading_panel_keeps_minarbot_running() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    browser::smoke("closed-while-loading", async |page: &Browser| {
        page.goto(&app.url("/settings/skills")).await?;
        page.find("tab", "Learning").await?;
        page.evaluate(&format!("({HOLD_REQUESTS})('/learning')"))
            .await?;
        page.click("tab", "Learning").await?;
        page.wait_text("Loading learning history").await?;
        page.click("tab", "Library").await?;
        page.gone("button", "Run learning check").await?;
        page.evaluate("window.__release()").await?;
        page.click("tab", "Learning").await?;
        page.find("button", "Run learning check").await?;
        page.expect_clean("Learning closed while loading")?;
        Ok(())
    })
    .await
}
