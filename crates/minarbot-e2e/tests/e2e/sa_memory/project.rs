//! What a model actually receives after switching projects and conversations.
use super::*;

async fn project(app: &Server, agent: &str, name: &str) -> Result<Value> {
    app.post(
        "/api/projects",
        json!({"id": new_id(), "name": name,
        "members": [{"agent":agent, "write":false}]}),
    )
    .await
}

async fn thread(app: &Server, project: &Value, agent: &str) -> Result<String> {
    let side = app
        .post(
            &format!("/api/projects/{}/thread", id(project)?),
            json!({
                "id": new_id(), "name": "Side", "revision":project["revision"], "agent":agent
            }),
        )
        .await?;
    id(&side["threads"][0])
}

fn search_model(model: &ScriptedModel) {
    model.respond(|request| {
        if offers(request, "search_memory") && !after_tool(request) {
            return Reply::tool_call(&new_id(), "search_memory", json!({}));
        }
        Reply::text("Done")
    });
}

async fn addressed(
    app: &Server,
    model: &ScriptedModel,
    channel: &str,
    to: &str,
    text: &str,
    status: &str,
) -> Result<Vec<ModelRequest>> {
    let before = model.calls();
    let key = new_id();
    let path = format!("/api/channels/{channel}/turns");
    app.post(&path, json!({"id":key,"text":text,"recipient":to}))
        .await?;
    let row = settle(app, &path, &key).await?;
    ensure!(row["status"] == status, "{text}: {row}");
    Ok(model
        .requests()
        .into_iter()
        .skip(before)
        .filter(|r| offers(r, "search_memory"))
        .collect())
}

#[tokio::test]
async fn a_handoff_reaches_a_teammate_once_after_success_and_stays_inside_the_project() -> Result<()>
{
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        if !after_tool(request) && offers(request, "search_memory") {
            let text = request.last_user_text();
            if text.contains("SHARE_NOTE") {
                return Reply::tool(
                    "remember_project",
                    json!({"kind":"decision","text":"MAGNOLIA_COMMIT"}),
                );
            }
            if text.contains("LOOK_UP_HISTORY") {
                return Reply::tool("search_history", json!({"query":"HIDDEN_DISCUSSION"}));
            }
            if text.contains("RECALL_NOTE") {
                return Reply::tool("recall", json!({"query":"MAGNOLIA_COMMIT"}));
            }
            if text.contains("SEND_STATUS") {
                let status = if text.contains("READY") {
                    "Preview ready"
                } else {
                    "Preview queued"
                };
                return Reply::tool("remember_project", json!({"kind":"status","text":status}));
            }
            if text.contains("FAIL_ONCE") {
                return Reply::status(400, json!({"error":"simulated"}));
            }
        }
        Reply::text("Done")
    });
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;
    let a = id(&api_agent(&app, "Writer").await?)?;
    let b = id(&api_agent(&app, "Reader").await?)?;
    let p = app
        .post(
            "/api/projects",
            json!({"id":new_id(),"name":"Shared",
         "members":[{"agent":a,"write":false},{"agent":b,"write":false}]}),
        )
        .await?;
    let project_id = id(&p)?;
    let p = app
        .post(
            &format!("/api/projects/{project_id}/sections"),
            json!({"id":new_id(),"revision":p["revision"],"name":"Review"}),
        )
        .await?;
    let from = id(&p["sections"][0])?;
    let dest = id(&p["sections"][1])?;
    let requests = addressed(
        &app,
        &model,
        &from,
        &a,
        "SHARE_NOTE HIDDEN_DISCUSSION",
        "done",
    )
    .await?;
    ensure!(
        requests.iter().any(|r| offers(r, "remember_project")),
        "shared note tool missing"
    );
    let path = format!("/api/projects/{project_id}/memory");
    let notes = app.get(&path).await?;
    ensure!(
        texts(&notes) == ["MAGNOLIA_COMMIT"]
            && notes["items"][0]["attribution"]
                .as_str()
                .is_some_and(|v| v.contains("Writer") && v.contains("decision")),
        "project note: {notes}"
    );
    app.post_expect(&path, command("token=should-never-be-saved", true), 400)
        .await?;
    let failed = addressed(&app, &model, &dest, &b, "FAIL_ONCE", "failed").await?;
    ensure!(
        failed
            .iter()
            .any(|r| r.system().contains("MAGNOLIA_COMMIT")),
        "first attempt missed note"
    );
    app.restart().await?;
    let requests = addressed(&app, &model, &dest, &b, "LOOK_UP_HISTORY", "done").await?;
    let retry = requests.first().ok_or("retry")?.system();
    ensure!(
        retry.contains("MAGNOLIA_COMMIT")
            && retry.contains("Writer")
            && !retry.contains("HIDDEN_DISCUSSION"),
        "incorrect retry context"
    );
    let history = requests
        .iter()
        .find_map(last_tool_result)
        .ok_or("no history")?;
    ensure!(
        history["items"] == json!([]),
        "raw transcript leaked: {history}"
    );
    let done = addressed(&app, &model, &dest, &b, "NEXT", "done").await?;
    ensure!(
        done.iter().all(|r| !r.system().contains("MAGNOLIA_COMMIT")),
        "acknowledged update repeated"
    );
    let recalled = addressed(&app, &model, &dest, &b, "RECALL_NOTE", "done").await?;
    let found = recalled.iter().find_map(last_tool_result).ok_or("recall")?;
    ensure!(
        found["items"][0]["text"] == "MAGNOLIA_COMMIT",
        "shared recall: {found}"
    );
    for status in ["SEND_STATUS", "SEND_STATUS READY", "SEND_STATUS READY"] {
        addressed(&app, &model, &from, &a, status, "done").await?;
    }
    let notes = app.get(&path).await?;
    let saved = texts(&notes);
    ensure!(
        saved.len() == 2 && saved.iter().any(|s| s == "Preview ready"),
        "stale status: {notes}"
    );
    let other = project(&app, &b, "Separate").await?;
    let outside = addressed(
        &app,
        &model,
        &id(&other["sections"][0])?,
        &b,
        "RECALL_NOTE",
        "done",
    )
    .await?;
    ensure!(
        outside
            .iter()
            .all(|r| !r.system().contains("MAGNOLIA_COMMIT")),
        "project note escaped"
    );
    let results = outside
        .iter()
        .find_map(last_tool_result)
        .ok_or("recall outside")?;
    ensure!(
        results["items"] == json!([]),
        "project note was recalled outside: {results}"
    );
    Ok(())
}

#[tokio::test]
async fn project_notes_follow_sections_threads_and_forks_without_private_history() -> Result<()> {
    let model = ScriptedModel::start().await?;
    search_model(&model);
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;
    let a = id(&api_agent(&app, "A").await?)?;
    let private = format!("/api/agents/{a}");
    app.post(&format!("{private}/memory"), command("PINE_DM_ONLY", true))
        .await?;
    let alpha = project(&app, &a, "Alpha").await?;
    let beta = project(&app, &a, "Beta").await?;
    let pid = id(&alpha)?;
    let alpha = app
        .post(
            &format!("/api/projects/{pid}/sections"),
            json!({"id":new_id(), "revision":alpha["revision"], "name":"Delivery"}),
        )
        .await?;
    let general = format!("/api/channels/{}", id(&alpha["sections"][0])?);
    let delivery = format!("/api/channels/{}", id(&alpha["sections"][1])?);
    let other = format!("/api/channels/{}", id(&beta["sections"][0])?);
    let side = format!("/api/threads/{}", thread(&app, &alpha, &a).await?);
    let (ctx, found) = recall(&app, &model, &format!("{side}/turns"), "done").await?;
    ensure!(
        !ctx.is_empty() && !ctx.join("").contains("PINE_DM_ONLY"),
        "DM pin reached a project thread"
    );
    ensure!(
        !json!(found).to_string().contains("PINE_DM_ONLY"),
        "DM search reached a project thread"
    );

    let notes = format!("/api/projects/{pid}/memory");
    let pin = command("CEDAR_PROJECT", true);
    app.post(&notes, pin.clone()).await?;
    app.post(&notes, command("WALNUT_DECISION", false)).await?;
    app.post(&format!("{general}/memory"), command("MAPLE_SECTION", true))
        .await?;
    app.post(&format!("{side}/memory"), command("OAK_SIDE", true))
        .await?;
    let from = new_id();
    let at = format!("{general}/turns");
    app.post(&at, json!({"id":from,"text":"POPLAR_LOCAL","recipient":a}))
        .await?;
    app.wait_status(&at, &from, "done").await?;
    let fork = app
        .post(&format!("{at}/{from}/fork"), json!({"id":new_id()}))
        .await?;
    let fork = format!("/api/threads/{}", id(&fork)?);
    for (base, local) in [
        (&general, Some("MAPLE_SECTION")),
        (&delivery, None),
        (&side, Some("OAK_SIDE")),
        (&fork, None),
    ] {
        let (ctx, found) = recall(&app, &model, &format!("{base}/turns"), "done").await?;
        let prompts = ctx.join("");
        let items = texts(found.first().ok_or("missing project search")?);
        ensure!(
            prompts.contains("CEDAR_PROJECT") && items.iter().any(|v| v == "WALNUT_DECISION"),
            "missing project notes in {base}: {items:?}"
        );
        for marker in ["PINE_DM_ONLY", "MAPLE_SECTION", "OAK_SIDE"] {
            let expected = Some(marker) == local;
            ensure!(
                prompts.contains(marker) == expected
                    && items.iter().any(|v| v == marker) == expected,
                "unexpected {marker} scope in {base}"
            );
        }
    }
    for base in [&private, &other] {
        let (ctx, found) = recall(&app, &model, &format!("{base}/turns"), "done").await?;
        let all = format!("{ctx:?}{found:?}");
        for marker in [
            "MAPLE_SECTION",
            "OAK_SIDE",
            "CEDAR_PROJECT",
            "WALNUT_DECISION",
            "POPLAR_LOCAL",
        ] {
            ensure!(!all.contains(marker), "{marker} left Alpha via {base}");
        }
    }
    Ok(())
}
