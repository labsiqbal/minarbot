//! One agent working in several project sections at once.

use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
};

async fn send(app: &Server, path: &str, text: &str) -> Result<String> {
    let id = new_id();
    app.post_expect(path, json!({"id": id, "text": text}), 202)
        .await?;
    Ok(id)
}

fn section(project: &Value, index: usize) -> Result<String> {
    let id = project["sections"][index]["id"].as_str().ok_or("section")?;
    Ok(format!("/api/channels/{id}/turns"))
}

/// Two sections of one project, which share its folder, run together. A
/// section of another project waits for the Parallel chats limit and says so,
/// a second message waits for its own section, and the direct chat answers.
#[tokio::test]
async fn sections_run_side_by_side_up_to_the_limit_while_the_direct_chat_answers() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        if request.last_user_text().contains("hold") {
            Reply::hold()
        } else {
            Reply::text("Done")
        }
    });
    let root = TestRoot::new()?;
    let folder = root.dir("shared")?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let agent = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Kira", "model": "fixture", "instructions": "Help.",
            "threadLimit": 2}),
        201,
    )
    .await?;
    let members = json!([{"agent": agent, "write": true}]);
    let project = app
        .post(
            "/api/projects",
            json!({"id": new_id(), "name": "Shared", "confirmWrite": true, "members": members,
                "folders": [{"mode": "existing", "path": folder}]}),
        )
        .await?;
    let project = app
        .post(
            &format!(
                "/api/projects/{}/sections",
                project["id"].as_str().ok_or("project")?
            ),
            json!({"id": new_id(), "revision": project["revision"], "name": "Build"}),
        )
        .await?;
    let other = app
        .post(
            "/api/projects",
            json!({"id": new_id(), "name": "Other", "confirmWrite": true, "members": members,
                "folders": [{"mode": "new"}]}),
        )
        .await?;
    let (general, build) = (section(&project, 0)?, section(&project, 1)?);
    let elsewhere = section(&other, 0)?;

    let first = send(&app, &general, "hold one").await?;
    app.wait_status(&general, &first, "running").await?;
    let second = send(&app, &build, "hold two").await?;
    app.wait_status(&build, &second, "running").await?;
    ensure!(
        app.row(&general, &first).await?.ok_or("first")?["status"] == "running",
        "the first section stopped"
    );

    let limited = send(&app, &elsewhere, "after the limit").await?;
    let behind = send(&app, &general, "after one").await?;
    let direct = format!("/api/agents/{agent}/turns");
    let answered = send(&app, &direct, "direct").await?;
    app.wait_status(&direct, &answered, "done").await?;
    let row = app.row(&elsewhere, &limited).await?.ok_or("limited")?;
    ensure!(
        row["status"] == "queued" && row["parallelLimit"] == 2,
        "waiting for the limit: {row}"
    );
    let row = app.row(&general, &behind).await?.ok_or("behind")?;
    ensure!(
        row["status"] == "queued" && row["parallelLimit"].is_null(),
        "waiting for its section: {row}"
    );

    app.post(&format!("{build}/{second}/cancel"), json!({"id": new_id()}))
        .await?;
    app.wait_status(&elsewhere, &limited, "done").await?;
    ensure!(
        app.row(&general, &behind).await?.ok_or("behind")?["status"] == "queued",
        "the section ran two turns at once"
    );
    app.post(
        &format!("{general}/{first}/cancel"),
        json!({"id": new_id()}),
    )
    .await?;
    app.wait_status(&general, &behind, "done").await?;
    Ok(())
}

/// A new agent has no Parallel chats limit and the server keeps none of its
/// own: six sections of one project run at once, more than the four turns
/// (three per agent) earlier releases allowed.
#[tokio::test]
async fn a_new_agent_runs_more_than_four_sections_at_once() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::hold());
    let root = TestRoot::new()?;
    let folder = root.dir("shared")?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let agent = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Kira", "model": "fixture", "instructions": "Help."}),
        201,
    )
    .await?;
    let mut project = app
        .post(
            "/api/projects",
            json!({"id": new_id(), "name": "Shared", "confirmWrite": true,
                "members": [{"agent": agent, "write": true}],
                "folders": [{"mode": "existing", "path": folder}]}),
        )
        .await?;
    for index in 1..6 {
        project = app
            .post(
                &format!(
                    "/api/projects/{}/sections",
                    project["id"].as_str().ok_or("project")?
                ),
                json!({"id": new_id(), "revision": project["revision"],
                    "name": format!("Section {index}")}),
            )
            .await?;
    }
    let mut turns = Vec::new();
    for index in 0..6 {
        let path = section(&project, index)?;
        let id = send(&app, &path, "hold").await?;
        turns.push((path, id));
    }
    model.wait_calls(6).await?;
    for (path, id) in &turns {
        let row = app.row(path, id).await?.ok_or("turn")?;
        ensure!(row["status"] == "running", "not side by side: {row}");
    }
    let template = app.get(&format!("/api/agents/{agent}/template")).await?;
    ensure!(template["threadLimit"] == 0, "template: {template}");
    Ok(())
}
