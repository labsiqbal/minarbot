//! Guide project proposals (#123): the Guide proposes a project with write
//! members, the card shows each member's access, and Apply creates it.

use minarbot_testkit::{
    http::Method,
    model::{Reply, ScriptedModel},
    prelude::*,
};

const CONTEXT: &str = "Minarbot is the owner's self-hosted workspace for AI agents";

async fn browser(app: &Server, path: &str, body: Option<Value>, status: u16) -> Result<Value> {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let mut request = app
        .client()?
        .request(method, app.url(path))
        .header("Origin", app.origin())
        .header("Content-Type", "application/json")
        .header("Sec-Fetch-Site", "same-origin");
    if let Some(body) = body {
        request = request.body(body.to_string());
    }
    let response = request.send().await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(code == status, "{path}: HTTP {code} {raw}");
    Ok(serde_json::from_str(&raw)?)
}

async fn turn(app: &Server, agent: &str, text: &str) -> Result<Value> {
    let turns = format!("/api/agents/{agent}/turns");
    let id = new_id();
    browser(app, &turns, Some(json!({"id": id, "text": text})), 202).await?;
    app.wait_row(&turns, &id, |row| row["status"] == "done")
        .await
}

#[tokio::test]
async fn guide_proposes_a_project_with_write_members_and_apply_creates_it() -> Result<()> {
    let builder = new_id();
    let member = builder.clone();
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let answered = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        if request.last_user_text() == "new project" && !answered {
            Reply::tool(
                "create_project",
                json!({"requestId": new_id(), "name": "Launch site",
                    "description": "Marketing site.", "folders": [{"mode": "new"}],
                    "members": [{"agent": member, "write": true}]}),
            )
        } else {
            Reply::text("Review the project card.")
        }
    });
    let root = TestRoot::new()?;
    let projects = root.path().join("Projects");
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("projectRoot", projects.to_string_lossy())
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": builder, "name": "Builder", "model": "fixture",
            "instructions": "Build sites."}),
        201,
    )
    .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let guide = agents["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(
            json!({"id": new_id(), "revision": guide["revision"], "model": "fixture",
            "runtime": "api", "confirmRuntime": true}),
        ),
        200,
    )
    .await?;

    let done = turn(&app, &guide_id, "new project").await?;
    let proposal = done["guide"]["changes"][0].clone();
    let change = &proposal["change"];
    ensure!(
        change["tool"] == "create_project" && change["target"] == json!({"project": "Launch site"}),
        "proposal: {proposal}"
    );
    ensure!(
        change["settings"]["members"] == json!(["Builder: Read and write"]),
        "write access is not on the card: {change}"
    );
    let folder = projects.join("launch-site");
    ensure!(
        change["settings"]["folders"] == json!([format!("New folder: {}", folder.display())]),
        "folder: {change}"
    );
    let declared: Vec<String> = model
        .requests()
        .iter()
        .flat_map(|request| request.tool_names())
        .collect();
    for name in [
        "create_project",
        "add_project_member",
        "add_project_section",
        "list_projects",
        "read_project",
    ] {
        ensure!(
            declared.iter().any(|declared| declared == name),
            "{name} not declared: {declared:?}"
        );
    }
    let listed = browser(&app, "/api/projects", None, 200).await?;
    ensure!(
        !listed.to_string().contains("Launch site") && !folder.exists(),
        "project created before Apply: {listed}"
    );

    let id = proposal["id"].as_str().ok_or("proposal id")?;
    let applied = browser(
        &app,
        &format!("/api/guide/changes/{id}"),
        Some(json!({"action": "apply", "change": change})),
        200,
    )
    .await?;
    ensure!(applied["status"] == "applied", "apply: {applied}");
    let listed = browser(&app, "/api/projects", None, 200).await?;
    let project = listed["projects"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "Launch site"))
        .ok_or_else(|| format!("project missing: {listed}"))?;
    ensure!(
        project["members"] == json!([{"agent": builder, "write": true}]),
        "members: {project}"
    );
    ensure!(folder.is_dir(), "new folder missing");

    // A regular agent's prompt says where the owner manages skills and MCP.
    turn(&app, &builder, "hello").await?;
    let requests = model.requests();
    let last = requests.last().ok_or("no builder request")?;
    ensure!(
        last.system().contains(CONTEXT) && last.system().contains("Settings > MCP connections"),
        "builder prompt: {}",
        last.system()
    );
    Ok(())
}

/// `list_guide_connections` once locked the database twice on one thread:
/// the turn never finished and the server stopped answering every request.
#[tokio::test]
async fn guide_lists_connections_and_the_server_keeps_answering() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let answered = request
            .messages()
            .last()
            .is_some_and(|message| message["role"] == "tool");
        if request.last_user_text() == "which connection?" && !answered {
            Reply::tool("list_guide_connections", json!({}))
        } else {
            Reply::text("You run on the fixture model.")
        }
    });
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let agents = browser(&app, "/api/agents", None, 200).await?;
    let guide = agents["guide"].clone();
    let guide_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{guide_id}/edit"),
        Some(
            json!({"id": new_id(), "revision": guide["revision"], "model": "fixture",
            "runtime": "api", "confirmRuntime": true}),
        ),
        200,
    )
    .await?;

    let done = turn(&app, &guide_id, "which connection?").await?;
    ensure!(
        done["reply"] == "You run on the fixture model.",
        "turn: {done}"
    );
    let requests = model.requests();
    let result = requests
        .iter()
        .flat_map(|request| request.messages().iter())
        .find(|message| message["role"] == "tool")
        .ok_or("no tool result reached the model")?;
    let content = result["content"].as_str().unwrap_or_default();
    ensure!(
        content.contains("providers") && content.contains("\"model\":\"fixture\""),
        "tool result: {result}"
    );
    browser(&app, "/api/agents", None, 200).await?;
    Ok(())
}
