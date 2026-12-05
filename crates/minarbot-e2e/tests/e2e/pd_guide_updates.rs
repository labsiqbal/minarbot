//! The Guide checks for a Minarbot update and installs it after Apply.

use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
    release_fixture::{self, MockLauncher},
    server::Gateway,
};
use std::sync::{Arc, Mutex};

const VERSION: &str = "99.0.0";

async fn api(app: &Server, path: &str, body: Option<Value>, status: u16) -> Result<Value> {
    let client = app.client()?;
    let request = match &body {
        Some(body) => client.post(app.url(path)).body(body.to_string()),
        None => client.get(app.url(path)),
    };
    let response = request
        .header("Origin", app.origin())
        .header("Content-Type", "application/json")
        .header("Sec-Fetch-Site", "same-origin")
        .send()
        .await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(code == status, "{path}: HTTP {code} {raw}");
    Ok(serde_json::from_str(&raw)?)
}

/// Starts a server whose Guide answers `check` and `update` with update tools.
async fn guide(
    model: &ScriptedModel,
    root: &TestRoot,
    launcher: Option<&MockLauncher>,
) -> Result<(Server, String)> {
    let releases = root.dir("releases")?;
    release_fixture::publish(
        &releases,
        VERSION,
        "abcdef1234567890abcdef1234567890abcdef12",
        "Fixture",
    )?;
    let mut updates = json!({"releasesDir": releases});
    if let Some(launcher) = launcher {
        updates["launcherSocket"] = json!(launcher.path());
    }
    let config = ServerConfig::new()
        .gateway(Gateway {
            api_key: Some("guide-provider-key".into()),
            default_model: Some("fixture".into()),
            ..Gateway::new(model.base_url())
        })
        .option("testKeyring", json!({}))
        .option("updates", updates);
    let app = root.start(config).await?;
    let agents = api(&app, "/api/agents", None, 200).await?;
    let id = agents["guide"]["id"].as_str().ok_or("guide id")?.to_owned();
    api(
        &app,
        &format!("/api/agents/{id}/edit"),
        Some(
            json!({"id": new_id(), "revision": agents["guide"]["revision"], "model": "fixture",
            "runtime": "api", "confirmRuntime": true}),
        ),
        200,
    )
    .await?;
    Ok((app, format!("/api/agents/{id}/turns")))
}

async fn send(app: &Server, turns: &str, text: &str) -> Result<Value> {
    let id = new_id();
    api(app, turns, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(turns, &id, |row| row["status"] == "done")
        .await
}

fn scripted(model: &ScriptedModel, results: Arc<Mutex<Vec<String>>>) {
    model.respond(move |request| {
        if let Some(last) = request.messages().last().filter(|m| m["role"] == "tool") {
            if let Ok(mut results) = results.lock() {
                results.push(last["content"].to_string());
            }
            return Reply::text("Done.");
        }
        match request.last_user_text().as_str() {
            "check" => Reply::tool("read_update_status", json!({})),
            _ => Reply::tool(
                "install_guide_update",
                json!({"requestId": new_id(), "version": VERSION}),
            ),
        }
    });
}

#[tokio::test]
async fn guide_checks_for_an_update_and_installs_it_after_apply() -> Result<()> {
    let root = TestRoot::new()?;
    let commands = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = commands.clone();
    let launcher = MockLauncher::start(&root.dir("ctl")?.join("control.sock"), move |request| {
        if request["type"] == "status" {
            return json!({"protocol": 1, "current": "development"});
        }
        if let Ok(mut seen) = seen.lock() {
            seen.push(request.clone());
        }
        json!({"accepted": true, "id": request["id"]})
    })
    .await?;
    let model = ScriptedModel::start().await?;
    let results = Arc::new(Mutex::new(Vec::new()));
    scripted(&model, results.clone());
    let (app, turns) = guide(&model, &root, Some(&launcher)).await?;

    // The Guide reads the running version and the newer release.
    send(&app, &turns, "check").await?;
    let read = results.lock().map(|r| r.join("\n")).unwrap_or_default();
    ensure!(
        read.contains(VERSION) && read.contains("launcherAvailable"),
        "update status: {read}"
    );

    // Installing waits for Apply, then hands the release to the launcher.
    let turn = send(&app, &turns, "update").await?;
    let proposal = turn["guide"]["changes"][0].clone();
    ensure!(
        proposal["change"]["tool"] == "install_guide_update"
            && proposal["change"]["target"]["version"] == VERSION,
        "proposal: {turn}"
    );
    ensure!(
        commands.lock().map(|c| c.is_empty()).unwrap_or(false),
        "applied before Apply"
    );
    let id = proposal["id"].as_str().ok_or("proposal id")?;
    let path = format!("/api/guide/changes/{id}");
    let body = json!({"action": "apply", "change": proposal["change"]});
    let applied = api(&app, &path, Some(body), 200).await?;
    ensure!(applied["status"] == "applied", "apply: {applied}");
    let sent = commands.lock().map(|c| c.clone()).unwrap_or_default();
    ensure!(
        sent.len() == 1 && sent[0]["type"] == "apply" && sent[0]["version"] == VERSION,
        "launcher commands: {sent:?}"
    );
    Ok(())
}

#[tokio::test]
async fn guide_says_a_server_outside_the_launcher_cannot_update_itself() -> Result<()> {
    let root = TestRoot::new()?;
    let model = ScriptedModel::start().await?;
    let results = Arc::new(Mutex::new(Vec::new()));
    scripted(&model, results.clone());
    let (app, turns) = guide(&model, &root, None).await?;

    let turn = send(&app, &turns, "update").await?;
    ensure!(
        turn["guide"]["changes"][0].is_null(),
        "proposed anyway: {turn}"
    );
    let read = results.lock().map(|r| r.join("\n")).unwrap_or_default();
    ensure!(read.contains("launcher"), "install refusal: {read}");
    Ok(())
}
