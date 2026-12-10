use minarbot_testkit::{
    http::Client,
    model::{Reply, ScriptedModel},
    prelude::*,
    workspace::TempWorkspace,
};

#[tokio::test]
async fn workspace_html_open_in_browser_serves_live_site_over_loopback() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Ready."));

    let ws = TempWorkspace::new()?;
    std::fs::write(
        ws.path().join("index.html"),
        "<!doctype html><html><body><h1>Live 3D</h1><script src=\"app.js\"></script></body></html>",
    )?;
    std::fs::write(ws.path().join("app.js"), "console.log('three-ready');")?;
    std::fs::write(ws.path().join(".env"), "API_KEY=secret")?;

    let agent_id = new_id();
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .workspace(&agent_id, ws.path(), false),
        )
        .await?;

    app.post_expect(
        "/api/agents",
        json!({
            "runtime": "api",
            "id": agent_id,
            "name": "Arka",
            "role": "Developer",
            "model": "fixture",
            "instructions": "Build sites."
        }),
        201,
    )
    .await?;

    let opened = app
        .post_expect(
            &format!("/api/agents/{agent_id}/panel/workspace/open-browser"),
            json!({ "path": "index.html" }),
            200,
        )
        .await?;
    let url = opened["url"].as_str().ok_or("missing live preview url")?;
    let port = opened["port"].as_u64().ok_or("missing port")?;
    ensure!(
        url.starts_with(&format!("http://127.0.0.1:{port}/index.html")),
        "unexpected preview url: {opened}"
    );

    let client = Client::new();
    let html_res = client.get(url).send().await?;
    ensure!(
        html_res.status() == 200,
        "html status: {}",
        html_res.status()
    );
    ensure!(
        html_res.headers().get("content-security-policy").is_none(),
        "live browser preview should not inject zero-network CSP"
    );
    ensure!(
        html_res.text().await?.contains("Live 3D"),
        "unexpected html body"
    );

    let js_res = client
        .get(format!("http://127.0.0.1:{port}/app.js"))
        .send()
        .await?;
    ensure!(js_res.status() == 200, "js status: {}", js_res.status());
    ensure!(
        js_res.text().await?.contains("three-ready"),
        "unexpected js body"
    );

    let dotfile = client
        .get(format!("http://127.0.0.1:{port}/.env"))
        .send()
        .await?;
    ensure!(
        dotfile.status() == 403,
        "dotfile must be blocked: {}",
        dotfile.status()
    );

    // Non-HTML files are rejected.
    app.post_expect(
        &format!("/api/agents/{agent_id}/panel/workspace/open-browser"),
        json!({ "path": "app.js" }),
        400,
    )
    .await?;
    Ok(())
}
