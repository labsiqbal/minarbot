//! An agent without Computer browses in the Browser panel, which the owner
//! watches over a WebSocket.

use minarbot_testkit::{
    browser::find_browser,
    model::{Reply, ScriptedModel},
    prelude::*,
    socket::JsonSocket,
    stub::{Stub, StubReply},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

const SHOP: &str =
    "<!doctype html><title>Shop fixture</title><h1>Fixture shop</h1><button>Buy now</button>";

type Calls = Arc<Mutex<HashMap<String, (String, Value)>>>;

struct Fixture {
    app: Server,
    model: ScriptedModel,
    agent: String,
    calls: Calls,
    results: Arc<Mutex<HashMap<String, Value>>>,
}

impl Fixture {
    async fn tool(&self, name: &str, args: Value) -> Result<Value> {
        let id = new_id();
        self.calls
            .lock()
            .map_err(|_| "calls lock")?
            .insert(id.clone(), (name.into(), args));
        let path = format!("/api/agents/{}/turns", self.agent);
        self.app
            .post_expect(&path, json!({"id": id, "text": id}), 202)
            .await?;
        let row = self
            .app
            .wait_row(&path, &id, |row| {
                matches!(row["status"].as_str(), Some("done" | "failed"))
            })
            .await?;
        ensure!(row["status"] == "done", "{name} failed: {}", row["error"]);
        self.results
            .lock()
            .map_err(|_| "results lock")?
            .remove(&id)
            .ok_or_else(|| format!("no result for {name}").into())
    }
}

#[tokio::test]
async fn agent_browses_in_the_browser_panel_the_owner_watches() -> Result<()> {
    if std::env::var_os("MINARBOT_SKIP_BROWSER").is_some_and(|value| value == "1") {
        return Ok(());
    }
    let chrome = find_browser()?;
    let shop = Stub::start(|_| {
        StubReply::Raw(
            200,
            vec![("content-type".into(), "text/html".into())],
            SHOP.into(),
        )
    })
    .await?;
    let private = Stub::start(|_| StubReply::Raw(200, Vec::new(), b"private".to_vec())).await?;
    let port: u16 = shop
        .origin()
        .rsplit(':')
        .next()
        .ok_or("stub port")?
        .parse()?;

    let calls: Calls = Arc::default();
    let results: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    let model = ScriptedModel::start().await?;
    let (planned, seen) = (calls.clone(), results.clone());
    model.respond(move |request| {
        let id = request.last_user_text();
        let last = request.messages().last().cloned().unwrap_or(Value::Null);
        if last["role"] == "tool" {
            let content = last["content"].as_str().unwrap_or_default();
            if let Ok(mut seen) = seen.lock() {
                seen.insert(id, serde_json::from_str(content).unwrap_or(Value::Null));
            }
            return Reply::text("Checked.");
        }
        match planned
            .lock()
            .ok()
            .and_then(|calls| calls.get(&id).cloned())
        {
            Some((name, args)) => Reply::tool_call(&id, &name, args),
            None => Reply::text("Nothing to do."),
        }
    });

    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?;
    std::fs::write(
        workspace.join("index.html"),
        "<!doctype html><title>Work in progress</title><h1>Draft landing page</h1>",
    )?;
    let agent = new_id();
    let mut config = ServerConfig::new()
        .model(&model)
        .workspace(&agent, &workspace, true)
        .option(
        "desktop",
        json!({"enabled": false, "testOnlyProxyTarget": {"hostname": "shop.test", "port": port}}),
    );
    if let Some(directory) = chrome.parent() {
        config = config.path_prefix(directory);
    }
    let app = root.start(config).await?;
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Designer", "model": "fixture",
               "instructions": "Check web pages.",
               "hostShell": true, "modelOptions": {"permissionMode": "bypass"}}),
        201,
    )
    .await?;
    let f = Fixture {
        app,
        model,
        agent,
        calls,
        results,
    };

    let opened = f
        .tool(
            "browser_navigate",
            json!({"url": format!("http://shop.test:{port}/")}),
        )
        .await?;
    ensure!(opened["status"] == "done", "navigate: {opened}");
    let offered = f
        .model
        .requests()
        .first()
        .cloned()
        .ok_or("no model request")?;
    let names = offered.tool_names();
    ensure!(
        names.iter().any(|name| name == "browser_snapshot")
            && !names.iter().any(|name| name.starts_with("computer_")),
        "the panel offers only browser tools: {names:?}"
    );
    let navigate = offered.body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|tool| tool["function"]["name"] == "browser_navigate")
        .ok_or("browser_navigate spec")?;
    ensure!(
        navigate["function"]["parameters"]["properties"]["browser"].is_null(),
        "one browser needs no choice: {navigate}"
    );

    let listed = f
        .app
        .wait_get("/api/browser-preview/agents", |list| {
            list["browsers"][0]["title"] == "Shop fixture"
        })
        .await?;
    let browsers = listed["browsers"].as_array().ok_or("browsers")?;
    ensure!(
        browsers.len() == 1
            && browsers[0]["agent"] == f.agent.as_str()
            && browsers[0]["name"] == "Designer"
            && browsers[0]["title"] == "Shop fixture"
            && browsers[0]["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("http://shop.test:")),
        "listed: {listed}"
    );

    let snapshot = f.tool("browser_snapshot", json!({})).await?;
    let tree = snapshot["tree"].as_str().unwrap_or_default();
    ensure!(
        tree.contains("Fixture shop") && tree.contains("Buy now"),
        "snapshot: {snapshot}"
    );

    let mut viewer = JsonSocket::connect(
        &f.app
            .url(&format!("/api/browser-preview/agents/{}/ws", f.agent)),
        f.app.origin(),
    )
    .await?;
    let ready = viewer
        .until(Duration::from_secs(10), |message| {
            message["type"] == "ready"
        })
        .await?;
    ensure!(ready["width"] == 1280 && ready["height"] == 800, "{ready}");
    let frame = viewer
        .until(Duration::from_secs(10), |message| {
            message["type"] == "frame"
        })
        .await?;
    ensure!(
        frame["title"] == "Shop fixture"
            && frame["data"].as_str().is_some_and(|data| data.len() > 100),
        "frame: {}",
        frame["title"]
    );

    let blocked = f
        .tool("browser_navigate", json!({"url": private.origin()}))
        .await?;
    ensure!(
        private.requests().is_empty(),
        "the panel reached a loopback port no dev server owns: {blocked}"
    );

    let port = std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port();
    let started = f
        .tool(
            "dev_server",
            json!({"action": "start", "name": "site", "port": port, "waitMs": 10000,
                   "command": format!("exec python3 -m http.server {port} --bind 127.0.0.1")}),
        )
        .await?;
    ensure!(started["ready"] == true, "dev server: {started}");
    f.tool(
        "browser_navigate",
        json!({"url": format!("http://localhost:{port}/")}),
    )
    .await?;
    let draft = f.tool("browser_snapshot", json!({})).await?;
    ensure!(
        draft["tree"]
            .as_str()
            .is_some_and(|tree| tree.contains("Draft landing page")),
        "the agent's own dev server opens in the panel: {draft}"
    );
    f.tool("dev_server", json!({"action": "stop", "name": "site"}))
        .await?;
    Ok(())
}
