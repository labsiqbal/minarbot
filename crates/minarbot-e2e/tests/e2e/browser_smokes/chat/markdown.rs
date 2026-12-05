//! Markdown in the real client: an assistant reply and a workflow result
//! render as HTML elements, with links that open in the result panel.

use super::*;

/// A reply that uses the Markdown chat content most often holds.
const REPLY: &str = "## Report ready\n\n\
| Item | Count |\n| :--- | ---: |\n| Apples | 3 |\n\n\
```rust\nfn main() {}\n```\n\n\
See [the guide](https://example.com/guide) and open report.md for the details.";

/// What the reply's Markdown shows: the heading, the aligned table cells and
/// how a right-aligned cell lays out, the code block, the external link and
/// whether the file mention opens a file, read from the last rendered table.
const REPLY_ELEMENTS: &str = "(() => { const all = [...document.querySelectorAll('.markdown')]; \
    const root = all.filter(node => node.querySelector('table')).pop(); \
    if (!root) return null; \
    const text = selector => root.querySelector(selector)?.textContent ?? null; \
    const mention = [...root.querySelectorAll('a[data-minarbot-result]')].find(link => link.textContent === 'report.md'); \
    return { heading: text('h2'), left: text('th[align=left]'), right: text('th[align=right]'), \
        cell: text('td[align=right]'), aligned: getComputedStyle(root.querySelector('td[align=right]')).textAlign, code: text('pre > code.language-rust'), \
        guide: root.querySelector('a[data-minarbot-result][title=\"https://example.com/guide\"]')?.textContent ?? null, \
        file: mention?.title.includes('/files/') ?? false }; })()";

#[tokio::test]
async fn assistant_markdown_renders_tables_code_links_and_file_mentions() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    // The reply follows the saved file. The server may ask once more to check
    // the file; the answer repeats the reply, so the turn ends with it either way.
    model.respond(|request| {
        let reminder = request
            .last_user_text()
            .starts_with("One verification reminder");
        if reminder || request.called("create_text_file") {
            Reply::text(REPLY)
        } else {
            Reply::tool_call(
                "file",
                "create_text_file",
                json!({"name": "report.md", "text": "Apples: 3"}),
            )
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
    browser::smoke("markdown-reply", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Write the report").await?;
        page.key("Enter").await?;
        let want = json!({"heading": "Report ready", "left": "Item", "right": "Count",
            "cell": "3", "aligned": "right", "code": "fn main() {}\n", "guide": "the guide", "file": true});
        let shown = until("the reply's Markdown elements", || async {
            let found = page.evaluate(REPLY_ELEMENTS).await?;
            Ok((found == want).then_some(()))
        })
        .await;
        if let Err(error) = shown {
            let found = page.evaluate(REPLY_ELEMENTS).await?;
            let html = page
                .evaluate("[...document.querySelectorAll('.markdown')].map(node => node.innerHTML)")
                .await?;
            return Err(format!("{error}: want {want}, found {found} in {html}").into());
        }
        capture_themes(page, &artifacts()?, "markdown-reply").await?;
        // The file mention opens the file in the result panel.
        page.click("link", "report.md").await?;
        until("the file in the result panel", || async {
            let url = page.url().await?;
            Ok((url.contains("result=") && url.contains("panel%2Ffiles")).then_some(()))
        })
        .await?;
        Ok(())
    })
    .await
}

/// A workflow input that the output step returns as the run's result.
const RESULT: &str = "**Done** with `3` items:\n\n- [x] Sorted\n- [ ] Shipped\n\n> Checked";

#[tokio::test]
async fn workflow_result_renders_as_markdown() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let graph = json!({"entry": "out", "maxSteps": 1, "nodes": [{"id": "out", "kind": "output"}]});
    let workflow = app
        .post_expect(
            &format!("/api/agents/{agent}/workflows"),
            json!({"id": new_id(), "revision": 0, "name": "Markdown result", "graph": graph}),
            200,
        )
        .await?;
    let workflow = workflow["id"].as_str().ok_or("workflow id")?.to_owned();
    let run = new_id();
    app.post_expect(
        &format!("/api/workflows/{workflow}/run"),
        json!({"id": run, "revision": 1, "input": RESULT}),
        200,
    )
    .await?;
    app.wait_get(&format!("/api/workflow-runs/{run}"), |run| {
        run["status"] == "done"
    })
    .await?;
    browser::smoke("markdown-workflow", async |page: &Browser| {
        page.goto(&app.url("/workflows")).await?;
        let row = until("the workflow row", || async {
            let buttons = page.query("button", None, None).await?;
            Ok(buttons.into_iter().find(|(_, name)| name.starts_with("Markdown result")))
        })
        .await?;
        page.click_element(row.0).await?;
        page.click("button", "Open run").await?;
        let want = json!(["Done", "3", 2, true, "Checked"]);
        until("the run result's Markdown elements", || async {
            let found = page
                .evaluate(
                    "(() => { const root = document.querySelector('.automation-markdown .markdown'); \
                     if (!root) return null; \
                     return [root.querySelector('strong')?.textContent, root.querySelector('code')?.textContent, \
                        root.querySelectorAll('li > input[type=checkbox][disabled]').length, \
                        root.querySelector('li > input[checked]') !== null, \
                        root.querySelector('blockquote')?.textContent.trim()]; })()",
                )
                .await?;
            Ok((found == want).then_some(()))
        })
        .await
        .map_err(|error| format!("{error}: want {want}"))?;
        page.evaluate("document.querySelector('.automation-markdown .markdown').scrollIntoView({block: 'center'})")
            .await?;
        capture_themes(page, &artifacts()?, "markdown-workflow").await?;
        Ok(())
    })
    .await
}

/// Where smokes save their screenshots.
fn artifacts() -> Result<std::path::PathBuf> {
    Ok(std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts")))
}
