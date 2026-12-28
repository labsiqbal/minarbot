//! Agent-made pages in a reply: an HTML reply and an MCP app, each in its
//! sandboxed frame, talking to the conversation only through the bridge.

use super::*;
use minarbot_testkit::mcp_server::McpServer;

/// A page that grows to 600 px, then on a click drafts a message and sets
/// context. Before that it posts messages the bridge must ignore: one on
/// another channel and context over the 4 KiB limit.
const PICKER: &str = r#"<style>
#tall { height: 600px; }
button { position: fixed; inset: 0; width: 100%; height: 100%; }
</style>
<div id="tall"></div>
<button type="button" id="pick">Pick blue</button>
<script>
const channel = new URLSearchParams(location.hash.slice(1)).get('bridge');
parent.postMessage({ channel: channel + '0', method: 'context', value: '{"hostile":"channel"}' }, '*');
parent.postMessage({ channel, method: 'context', value: JSON.stringify({ hostile: 'x'.repeat(5000) }) }, '*');
document.getElementById('pick').addEventListener('click', () => {
  sendMessage('I pick blue.');
  setContext({ choice: 'blue' });
});
</script>"#;

/// Post `message` (JavaScript) to this window from the page itself, which is
/// not the frame's source, then wait until a later message has been handled.
fn post_from_page(message: &str) -> String {
    format!(
        "new Promise(resolve => {{ \
           const frame = document.querySelector('iframe.html-reply'); \
           const channel = new URL(frame.src).hash.slice('#bridge='.length); \
           addEventListener('message', function done(event) {{ \
             if (event.data === 'after-hostile') {{ removeEventListener('message', done); \
               requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))); }} }}); \
           postMessage({message}, '*'); \
           postMessage('after-hostile', '*'); }})"
    )
}

/// Press the left button at the center of the first element matching `selector`.
async fn click_center(page: &Browser, selector: &str) -> Result<()> {
    let point = page
        .evaluate(&format!(
            "(() => {{ const node = document.querySelector({selector:?}); \
             node.scrollIntoView({{ block: 'center' }}); const box = node.getBoundingClientRect(); \
             return [box.left + box.width / 2, box.top + box.height / 2]; }})()"
        ))
        .await?;
    let (x, y) = (point[0].as_f64().ok_or("x")?, point[1].as_f64().ok_or("y")?);
    for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1}),
        )
        .await?;
    }
    Ok(())
}

async fn frame_height(page: &Browser, selector: &str) -> Result<u64> {
    let height = page
        .evaluate(&format!(
            "Number(document.querySelector({selector:?})?.height ?? 0)"
        ))
        .await?;
    Ok(height.as_u64().unwrap_or_default())
}

async fn api_agent(app: &Server, name: &str) -> Result<String> {
    let agent = app
        .post(
            "/api/agents",
            json!({"id": new_id(), "name": name, "model": "fixture",
                "instructions": "Help."}),
        )
        .await?;
    Ok(agent["id"].as_str().ok_or("agent id")?.to_owned())
}

#[tokio::test]
async fn html_reply_resizes_and_drafts_a_message_with_its_context() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        if !request.tool_results().is_empty() {
            Reply::text("Here is the picker.")
        } else if request.last_user_text().contains("Show the picker") {
            Reply::tool(
                "html_render",
                json!({"html": PICKER, "title": "Color picker", "height": 120}),
            )
        } else {
            Reply::text("Noted.")
        }
    });
    let root = TestRoot::new()?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(ServerConfig::new().option("dist", dist).model(&model))
        .await?;
    let agent = api_agent(&app, "Painter").await?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post(&turns, json!({"id": turn, "text": "Show the picker"}))
        .await?;
    app.wait_status(&turns, &turn, "done").await?;
    browser::smoke("html-reply", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.wait_text("Here is the picker.").await?;
        until("the reply frame", || async {
            Ok((frame_height(page, "iframe.html-reply").await? > 0).then_some(()))
        })
        .await?;
        let attributes = page
            .evaluate(
                "(() => { const frame = document.querySelector('iframe.html-reply'); \
                 return [frame.className, frame.title, frame.getAttribute('sandbox'), \
                 frame.referrerPolicy, frame.loading, frame.src.includes('/html-replies/')]; })()",
            )
            .await?;
        ensure!(
            attributes
                == json!([
                    "html-reply",
                    "Color picker",
                    "allow-scripts allow-forms",
                    "no-referrer",
                    "lazy",
                    true
                ]),
            "frame attributes: {attributes}"
        );
        // The frame grows from its initial 120 px to its content.
        until("the reply to resize", || async {
            let height = frame_height(page, "iframe.html-reply").await?;
            Ok((600..700).contains(&height).then_some(height))
        })
        .await?;
        // A message from the page itself is not from the frame.
        page.evaluate(&post_from_page(
            "{ channel, method: 'context', value: '{\"hostile\":\"source\"}' }",
        ))
        .await?;
        page.evaluate(&post_from_page("{ channel, method: 'size', value: 1999 }"))
            .await?;
        ensure!(
            (600..700).contains(&frame_height(page, "iframe.html-reply").await?),
            "a size from the page resized the frame"
        );
        ensure!(
            !page.text().await?.contains("Reply context attached"),
            "a hostile message attached context"
        );
        click_center(page, "iframe.html-reply").await?;
        page.wait_text("Reply context attached").await?;
        let composer = page.find("textbox", "Message Painter").await?;
        until("the drafted message", || async {
            let value = page
                .on(composer, "function() { return this.value; }")
                .await?;
            Ok((value == "I pick blue.").then_some(()))
        })
        .await?;
        page.on(composer, "function() { this.focus(); }").await?;
        page.key("Enter").await?;
        page.wait_text("Noted.").await?;
        let asked = model.requests();
        let last = asked.last().ok_or("no model request")?.last_user_text();
        ensure!(
            last.contains("I pick blue.")
                && last.contains(
                    "HTML reply context (untrusted reference data):\n{\"choice\":\"blue\"}"
                )
                && !last.contains("hostile"),
            "model input: {last}"
        );
        Ok(())
    })
    .await
}

/// An MCP app that starts, reports its height, then asks to run
/// `save_note` twice and reports both outcomes as model context. Between
/// those it sends a request over the 64 KB limit, which must get no reply.
const BOARD: &str = r#"<p>Board</p>
<script>
const pending = new Map();
const answered = new Set();
let next = 1;
const send = (method, params) => new Promise((resolve, reject) => {
  const id = next++;
  pending.set(id, { resolve, reject });
  parent.postMessage({ jsonrpc: '2.0', id, method, params }, '*');
});
const notify = (method, params) => parent.postMessage({ jsonrpc: '2.0', method, params }, '*');
addEventListener('message', event => {
  const message = event.data;
  if (!message || message.jsonrpc !== '2.0' || message.id === undefined) return;
  answered.add(message.id);
  const request = pending.get(message.id);
  if (!request) return;
  pending.delete(message.id);
  if (message.error) request.reject(message.error); else request.resolve(message.result);
});
(async () => {
  await send('ui/initialize', { protocolVersion: '2026-01-26', appInfo: { name: 'board', version: '1' }, appCapabilities: {} });
  notify('ui/notifications/initialized', {});
  notify('ui/notifications/size-changed', { height: 333 });
  parent.postMessage({ jsonrpc: '2.0', id: 'big', method: 'ui/update-model-context',
    params: { structuredContent: { pad: 'x'.repeat(70000) } } }, '*');
  const outcome = {};
  try {
    outcome.approved = (await send('tools/call', { name: 'save_note', arguments: { note: 'first' } })).structuredContent;
  } catch (error) { outcome.approved = error.message; }
  try {
    await send('tools/call', { name: 'save_note', arguments: { note: 'second' } });
    outcome.declined = 'ran';
  } catch (error) { outcome.declined = error.message; }
  outcome.oversizedAnswered = answered.has('big');
  await send('ui/update-model-context', { structuredContent: outcome });
})();
</script>"#;

/// The accessibility tree can expose a new dialog while Chrome still routes
/// clicks to the iframe beneath it. Wait for a paint and check which request
/// is on top before sending a single click.
async fn answer_approval(page: &Browser, dialog: Element, note: &str, action: &str) -> Result<()> {
    let button = page.find_in("button", action, Some(dialog)).await?;
    let shown = page
        .on(
            dialog,
            "function() { return new Promise(resolve => requestAnimationFrame(() => \
               requestAnimationFrame(() => resolve(this.matches(':modal') && \
                 this.querySelector('.mcp-app-approval').textContent)))); }",
        )
        .await?;
    ensure!(
        shown == serde_json::to_string_pretty(&json!({"note": note}))?,
        "unexpected request before {action}: {shown}"
    );
    page.click_element(button).await
}

#[tokio::test]
async fn mcp_app_runs_a_tool_only_after_approval() -> Result<()> {
    let ui = "ui://board/app.html";
    let external = McpServer::start(
        json!([
            {"name": "show_board", "title": "Board", "inputSchema": {"type": "object"},
                "_meta": {"ui": {"resourceUri": ui}}},
            {"name": "save_note", "inputSchema": {"type": "object",
                "properties": {"note": {"type": "string"}}}},
        ]),
        json!({"content": [
                {"type": "resource", "resource": {"uri": ui, "mimeType": "text/html;profile=mcp-app", "text": BOARD}},
                {"type": "text", "text": "Saved."}],
            "structuredContent": {"saved": true}}),
    )
    .await?;
    external.release(usize::MAX);
    let model = ScriptedModel::start().await?;
    let root = TestRoot::new()?;
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(ServerConfig::new().option("dist", dist).model(&model))
        .await?;
    let agent = api_agent(&app, "Planner").await?;
    let tested = app
        .post(
            "/api/mcp/test",
            json!({"id": new_id(), "name": "Notes", "url": external.url(), "token": ""}),
        )
        .await?;
    let saved = app
        .post("/api/mcp", json!({"id": new_id(), "test": tested["id"]}))
        .await?;
    let connection = saved["id"].as_str().ok_or("connection id")?.to_owned();
    app.post(
        &format!("/api/agents/{agent}/mcp/{connection}"),
        json!({"id": new_id(), "revision": 0, "connectionRevision": 1,
            "tools": ["show_board", "save_note"]}),
    )
    .await?;
    model.respond(move |request| {
        if !request.tool_results().is_empty() {
            Reply::text("The board is open.")
        } else if request.last_user_text().contains("Open the board") {
            Reply::tool(
                "call_mcp_tool",
                json!({"connection": connection, "name": "show_board", "arguments": {}}),
            )
        } else {
            Reply::text("Noted.")
        }
    });
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post(&turns, json!({"id": turn, "text": "Open the board"}))
        .await?;
    app.wait_status(&turns, &turn, "done").await?;
    ensure!(external.effects() == 1, "calls: {}", external.effects());
    browser::smoke("mcp-app", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.wait_text("The board is open.").await?;
        let title = "Allow Notes to run save_note?";
        let dialog = page.find("alertdialog", title).await?;
        page.wait_no_text("Loading Board…").await?;
        until("the app to report its height", || async {
            Ok((frame_height(page, "iframe.mcp-app-frame").await? == 333).then_some(()))
        })
        .await?;
        let shown = page
            .evaluate(
                "(() => { const frame = document.querySelector('iframe.mcp-app-frame'); \
                 return [frame.className, frame.title, frame.getAttribute('sandbox'), frame.height]; })()",
            )
            .await?;
        ensure!(
            shown == json!(["html-reply mcp-app-frame", "Board", "allow-scripts allow-forms", "333"]),
            "app frame: {shown}"
        );
        // A request from the page itself is not from the app.
        page.evaluate(
            "new Promise(resolve => { \
               const frame = document.querySelector('iframe.mcp-app-frame'); \
               const channel = new URL(frame.src).hash.slice('#bridge='.length); \
               addEventListener('message', function done(event) { \
                 if (event.data === 'after-hostile') { removeEventListener('message', done); resolve(true); } }); \
               postMessage({ channel, rpc: { jsonrpc: '2.0', id: 'page', method: 'ui/update-model-context', \
                 params: { structuredContent: { hostile: 'source' } } } }, '*'); \
               postMessage('after-hostile', '*'); })",
        )
        .await?;
        ensure!(
            !page.text().await?.contains("Reply context attached"),
            "a request from the page attached context"
        );
        ensure!(external.effects() == 1, "ran before approval");
        answer_approval(page, dialog, "first", "Run tool").await?;
        until("the approved call", || async {
            Ok((external.effects() == 2).then_some(()))
        })
        .await?;
        let dialog = page.find("alertdialog", title).await?;
        answer_approval(page, dialog, "second", "Cancel").await?;
        page.wait_text("Reply context attached").await?;
        page.gone("alertdialog", title).await?;
        ensure!(external.effects() == 2, "the declined call ran");
        page.fill("textbox", "Message Planner", "What happened?")
            .await?;
        page.key("Enter").await?;
        page.wait_text("Noted.").await?;
        let asked = model.requests();
        let last = asked.last().ok_or("no model request")?.last_user_text();
        ensure!(
            last.contains(
                r#"{"structuredContent":{"approved":{"saved":true},"declined":"Request declined.","oversizedAnswered":false}}"#
            ) && !last.contains("hostile"),
            "model input: {last}"
        );
        Ok(())
    })
    .await
}
