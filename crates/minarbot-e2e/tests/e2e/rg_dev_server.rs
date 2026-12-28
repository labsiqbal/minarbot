//! Persistent workspace `dev_server` lifecycle across turns.

use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

struct DevServerFixture {
    app: Server,
    _model: ScriptedModel,
    writable: String,
    readonly: String,
    args: Arc<Mutex<HashMap<String, Value>>>,
    results: Arc<Mutex<HashMap<String, Value>>>,
}

impl DevServerFixture {
    async fn start() -> Result<(Self, std::path::PathBuf)> {
        let args: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        let results: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        let model = ScriptedModel::start().await?;
        let (planned, seen) = (args.clone(), results.clone());
        model.respond(move |request| {
            let id = request.last_user_text();
            let last = request.messages().last().cloned().unwrap_or(Value::Null);
            if last["role"] == "tool" {
                let parsed = serde_json::from_str(last["content"].as_str().unwrap_or(""))
                    .unwrap_or(Value::Null);
                if let Ok(mut seen) = seen.lock() {
                    seen.insert(id, parsed);
                }
                return Reply::text("Dev server step complete.");
            }
            let call_args = planned
                .lock()
                .ok()
                .and_then(|map| map.get(&id).cloned())
                .unwrap_or_else(|| json!({"action": "status"}));
            Reply::tool_call(&id, "dev_server", call_args)
        });

        let root = TestRoot::new()?;
        let workspace = root.dir("workspace")?;
        std::fs::write(
            workspace.join("index.html"),
            "<!doctype html><h1>Minarbot Live Preview</h1>\n",
        )?;
        let (writable, readonly) = (new_id(), new_id());
        let config = ServerConfig::new()
            .model(&model)
            .workspace(&writable, &workspace, true)
            .workspace(&readonly, &workspace, false)
            .env("MINARBOT_DEV_SECRET_CANARY", "never-leak-this-canary");
        let app = root.start(config).await?;
        for id in [&writable, &readonly] {
            app.post_expect(
                "/api/agents",
                json!({
                    "id": id,
                    "name": "Builder",
                    "model": "fixture",
                    "instructions": "Build and preview web apps.",
                    "hostShell": true,
                    "modelOptions": {"permissionMode": "bypass"}
                }),
                201,
            )
            .await?;
        }
        Ok((
            Self {
                app,
                _model: model,
                writable,
                readonly,
                args,
                results,
            },
            workspace,
        ))
    }

    async fn run_turn(&self, write: bool, input: Value) -> Result<(Value, Value)> {
        let id = new_id();
        let agent = if write {
            &self.writable
        } else {
            &self.readonly
        };
        let path = format!("/api/agents/{agent}/turns");
        if let Ok(mut args) = self.args.lock() {
            args.insert(id.clone(), input);
        }
        self.app
            .post_expect(&path, json!({"id": id, "text": id}), 202)
            .await?;
        let row = self
            .app
            .wait_row(&path, &id, |r| {
                matches!(r["status"].as_str(), Some("done" | "failed"))
            })
            .await?;
        ensure!(row["status"] == "done", "turn failed: {}", row["error"]);
        let tool_out = self
            .results
            .lock()
            .ok()
            .and_then(|map| map.get(&id).cloned())
            .ok_or("missing dev_server tool output")?;
        Ok((row, tool_out))
    }
}

fn free_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

async fn http_get(port: u16, target: &str) -> Result<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let req =
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn dev_server_survives_across_turns_serves_http_and_stops_cleanly() -> Result<()> {
    let (fx, _workspace) = DevServerFixture::start().await?;
    let port = free_loopback_port()?;

    // Read-only workspace bindings cannot launch dev servers.
    let (_ro_row, ro_out) = fx
        .run_turn(
            false,
            json!({
                "action": "start",
                "command": format!("python3 -m http.server {port} --bind 127.0.0.1"),
                "port": port
            }),
        )
        .await?;
    ensure!(
        ro_out["status"] == 403,
        "expected 403 for read-only workspace: {ro_out}"
    );

    // Turn 1: start persistent dev server in writable workspace.
    let (turn1_row, started) = fx
        .run_turn(
            true,
            json!({
                "action": "start",
                "name": "web",
                "command": format!("env && exec python3 -m http.server {port} --bind 127.0.0.1"),
                "port": port,
                "waitMs": 10000
            }),
        )
        .await?;
    ensure!(
        turn1_row["harnessApprovals"] == json!([]),
        "bypass mode should not request approval: {}",
        turn1_row["harnessApprovals"]
    );
    ensure!(started["status"] == "running", "start status: {started}");
    ensure!(started["ready"] == true, "start ready: {started}");
    ensure!(
        started["url"] == format!("http://localhost:{port}"),
        "start url: {started}"
    );
    ensure!(
        !started["logs"]
            .as_str()
            .unwrap_or("")
            .contains("never-leak-this-canary"),
        "server env leaked into dev_server logs: {started}"
    );

    // AFTER Turn 1 has settled as "done", perform a real HTTP GET against the dev server.
    let response = http_get(port, "/index.html").await?;
    ensure!(
        response.contains("200 OK"),
        "unexpected HTTP status: {response}"
    );
    ensure!(
        response.contains("<h1>Minarbot Live Preview</h1>"),
        "unexpected HTTP body: {response}"
    );

    // Turn 2: inspect status across turns.
    let (_turn2_row, status_out) = fx.run_turn(true, json!({"action": "status"})).await?;
    ensure!(
        status_out["servers"]
            .as_array()
            .is_some_and(|s| s.len() == 1 && s[0]["name"] == "web" && s[0]["ready"] == true),
        "status output: {status_out}"
    );

    // Turn 3: stop the dev server and confirm the port closes cleanly.
    let (_turn3_row, stopped) = fx
        .run_turn(true, json!({"action": "stop", "name": "web"}))
        .await?;
    ensure!(stopped["status"] == "stopped", "stop status: {stopped}");
    ensure!(
        stopped["stopped"] == json!(["web"]),
        "stopped list: {stopped}"
    );
    ensure!(
        TcpStream::connect(("127.0.0.1", port)).await.is_err(),
        "port {port} still accepting connections after stop"
    );

    Ok(())
}

#[tokio::test]
async fn a_killed_server_leaves_no_dev_server_running() -> Result<()> {
    let (mut fx, _workspace) = DevServerFixture::start().await?;
    let (_row, started) = fx
        .run_turn(
            true,
            json!({
                "action": "start",
                "name": "detached",
                "command": "setsid sleep 600 & exec sleep 600"
            }),
        )
        .await?;
    ensure!(started["status"] == "running", "start status: {started}");
    let root = fx.app.root().path().to_path_buf();
    until("the dev server and its detached child", || async {
        Ok((minarbot_testkit::reap::processes_under(&root).len() >= 2).then_some(()))
    })
    .await?;
    fx.app.crash().await?;
    minarbot_testkit::reap::none_left_under(&root, std::time::Duration::from_secs(5)).await
}
