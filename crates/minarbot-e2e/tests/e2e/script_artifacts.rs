//! Script access to results and files from conversations and workflows.

use crate::fx_support::{id, rows};
use minarbot_testkit::{
    gated::{Answer, GatedModel},
    http::Method,
    prelude::*,
    server::Gateway,
    Server,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

const SCRIPT_TOKEN: &str = "artifact-test-token-01234567890123456789";

/// Local script client: bearer requests to the app's discovery file.
struct Script {
    directory: PathBuf,
}

impl Script {
    fn connection(&self) -> Result<(String, String)> {
        let value: Value = serde_json::from_str(&std::fs::read_to_string(
            self.directory.join("connection.json"),
        )?)?;
        Ok((
            value["url"].as_str().ok_or("discovery url")?.to_owned(),
            value["token"].as_str().ok_or("discovery token")?.to_owned(),
        ))
    }

    /// Status and raw body of `GET path` (or POST with `body`).
    async fn call(&self, path: &str, body: Option<Value>) -> Result<(u16, Vec<u8>)> {
        let (url, token) = self.connection()?;
        let client = minarbot_testkit::http::Client::builder()
            .no_proxy()
            .build()?;
        let mut request = client
            .request(
                if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                format!("{url}{path}"),
            )
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await?;
        Ok((response.status().as_u16(), response.bytes().await?.to_vec()))
    }

    async fn json(&self, path: &str) -> Result<Value> {
        let (status, bytes) = self.call(path, None).await?;
        ensure!(
            status == 200,
            "GET {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn status(&self, path: &str, body: Option<Value>) -> Result<u16> {
        Ok(self.call(path, body).await?.0)
    }
}

struct App {
    app: Server,
    root: TestRoot,
    _model: GatedModel,
}

async fn app_with(model: GatedModel) -> Result<App> {
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .gateway(Gateway::new(model.base_url()))
                .option("scriptToken", SCRIPT_TOKEN)
                .script_directory(root.path().join("scripts")),
        )
        .await?;
    Ok(App {
        app,
        root,
        _model: model,
    })
}

async fn task_files(mode: &'static str) -> Result<()> {
    let expects_reply = mode != "notice";
    let (owner, worker, leaf, foreign) = (new_id(), new_id(), new_id(), new_id());
    let bytes = "exact teammate bytes";
    let partial = Arc::new(Mutex::new(false));
    let model = GatedModel::start().await?;
    let (recipient, nested_leaf, ask) = (worker.clone(), leaf.clone(), partial.clone());
    model.respond(move |request| {
        let calls = request.tool_calls();
        let model = request.model();
        if calls.is_empty() {
            return if ["owner", "nested"].contains(&model) {
                Answer::tool_id(
                    "send_message",
                    "send_message",
                    json!({"recipients": [if model == "nested" { &nested_leaf } else { &recipient }],
                        "text": "Make artifact", "expects_reply": expects_reply}),
                )
            } else {
                Answer::tool_id("create_text_file", "create_text_file", json!({"name": "teammate.txt", "text": bytes}))
            };
        }
        let asked = calls.iter().any(|call| call["function"]["name"] == "ask_user");
        if ask.lock().map(|p| *p).unwrap_or(false) && model == "owner" && !asked {
            return Answer::tool_id("ask_user", "ask_user", json!({"question": "Continue?", "choices": []}));
        }
        Answer::text("Done")
    });
    let App { app, root, _model } = app_with(model).await?;
    let script = Script {
        directory: root.path().join("scripts"),
    };
    for agent in [&owner, &worker, &leaf, &foreign] {
        let model = if *agent == owner {
            "owner"
        } else if mode == "nested" && *agent == worker {
            "nested"
        } else {
            "worker"
        };
        app.post(
            "/api/agents",
            json!({"runtime": "api", "id": agent, "name": agent, "model": model, "instructions": "Help"}),
        )
        .await?;
    }
    for agent in [&owner, &foreign] {
        app.post(
            &format!("/api/agents/{agent}/scripts"),
            json!({"id": new_id(), "revision": 0, "enabled": true}),
        )
        .await?;
    }
    let thread = new_id();
    app.post_expect(
        &format!("/api/agents/{owner}/threads"),
        json!({"id":thread,"name":"Work"}),
        200,
    )
    .await?;
    let turns = format!("/api/threads/{thread}/turns");
    let mut previous_file = String::new();
    for cancelled in if expects_reply {
        vec![false, true]
    } else {
        vec![false]
    } {
        if let Ok(mut partial) = partial.lock() {
            *partial = cancelled;
        }
        let turn = new_id();
        app.post_expect(&turns, json!({"id":turn,"text":"Make file"}), 202)
            .await?;
        let to_parent = format!("/api/threads/{thread}/turns?focus={turn}");
        if cancelled {
            until("Task asked for input", || async {
                let reply = app.call(Method::GET, &to_parent, None).await?;
                if reply.status == 404 {
                    return Ok(None);
                }
                let first = reply.ok()?[0].clone();
                Ok(first["questions"]
                    .as_array()
                    .is_some_and(|questions| {
                        questions
                            .iter()
                            .any(|question| question["answer"].is_null())
                    })
                    .then_some(()))
            })
            .await?;
            app.post(
                &format!("/api/threads/{thread}/turns/{turn}/cancel"),
                json!({"id": new_id()}),
            )
            .await?;
        }
        app.wait_status(&turns, &turn, if cancelled { "cancelled" } else { "done" })
            .await?;
        let parent = rows(&app, &to_parent).await?[0].clone();
        ensure!(
            parent["agentMessages"][0]["generatedFiles"]
                .as_array()
                .map_or(0, Vec::len)
                == usize::from(expects_reply),
            "visible files {}",
            parent["agentMessages"][0]
        );
        let child = parent["agentMessages"][0].clone();
        let child_turns = format!(
            "/api/threads/{}/turns",
            child["thread"].as_str().ok_or("child thread")?
        );
        let child_turn = app
            .wait_get(&child_turns, |rows| rows[0]["status"] == "done")
            .await?[0]
            .clone();
        let file = if mode == "nested" {
            rows(
                &app,
                &format!(
                    "/api/threads/{}/turns",
                    child_turn["agentMessages"][0]["thread"]
                        .as_str()
                        .ok_or("leaf thread")?
                ),
            )
            .await?[0]["generatedFiles"][0]
                .clone()
        } else {
            child_turn["generatedFiles"][0].clone()
        };
        let file_id = id(&file)?;
        let base = format!("/api/scripts/agents/{owner}/threads/{thread}");
        let path = format!("{base}/turns/{turn}/files");
        let focused = script.json(&format!("{base}/turns?focus={turn}")).await?;
        ensure!(
            focused[0]["generatedFiles"].as_array().map_or(0, Vec::len)
                == usize::from(expects_reply),
            "script files {}",
            focused[0]["generatedFiles"]
        );
        if !expects_reply {
            ensure!(
                script.json(&path).await? == json!([]),
                "notice listed files"
            );
            ensure!(
                script.status(&format!("{path}/{file_id}"), None).await? == 404,
                "notice file readable"
            );
            continue;
        }
        let visible = &parent["agentMessages"][0]["generatedFiles"][0];
        ensure!(visible["id"] == file_id.as_str(), "visible file {visible}");
        let (status, download) = crate::fx_support::fetch(
            &app,
            &format!(
                "/api/threads/{}/files/{file_id}",
                visible["thread"].as_str().unwrap_or_default()
            ),
        )
        .await?;
        ensure!(
            status == 200 && download == bytes.as_bytes(),
            "UI download {status}"
        );
        ensure!(
            script.call(&format!("{path}/{file_id}"), None).await?
                == (200, bytes.as_bytes().to_vec()),
            "script download"
        );
        ensure!(
            script.status(&path.replace(&owner, &foreign), None).await? == 404,
            "foreign agent read files"
        );
        ensure!(
            script
                .status(&format!("{base}/files/{file_id}"), None)
                .await?
                == 404,
            "thread file route"
        );
        ensure!(
            script.status(&path, Some(json!({"id": new_id()}))).await? == 405,
            "POST files"
        );
        let other = app
            .post(
                &format!("/api/agents/{owner}/threads"),
                json!({"id": new_id(), "name": "Unrelated"}),
            )
            .await?;
        ensure!(
            script
                .status(&path.replace(&thread, &id(&other)?), None)
                .await?
                == 404,
            "unrelated thread"
        );
        ensure!(
            script
                .status(&format!("{base}/turns/{}/files/{file_id}", new_id()), None)
                .await?
                == 404,
            "unrelated turn"
        );
        if !previous_file.is_empty() {
            ensure!(
                script
                    .status(&format!("{path}/{previous_file}"), None)
                    .await?
                    == 404,
                "previous file visible"
            );
        }
        previous_file.clone_from(&file_id);
        if !cancelled {
            continue;
        }
        let child_thread = child["thread"].as_str().ok_or("child thread")?.to_owned();
        let side = rows(&app, &format!("/api/agents/{worker}/threads"))
            .await?
            .into_iter()
            .find(|thread| thread["id"] == child_thread.as_str())
            .ok_or("worker side thread")?;
        let archived = app
            .post(
                &format!("/api/threads/{child_thread}/edit"),
                json!({"id": new_id(), "revision": side["revision"], "name": side["name"], "archived": true}),
            )
            .await?;
        app.post(
            &format!("/api/threads/{child_thread}/delete"),
            json!({"id": new_id(), "revision": archived["revision"]}),
        )
        .await?;
        ensure!(
            script.json(&path).await? == json!([]),
            "deleted child files listed"
        );
        ensure!(
            script.status(&format!("{path}/{file_id}"), None).await? == 404,
            "deleted child file readable"
        );
        ensure!(
            rows(&app, &to_parent).await?[0]["agentMessages"][0]["generatedFiles"] == json!([]),
            "deleted file still visible"
        );
    }
    ensure!(
        rows(&app, &format!("/api/agents/{owner}/turns"))
            .await?
            .is_empty(),
        "main chat used"
    );
    app.post(
        &format!("/api/agents/{owner}/scripts"),
        json!({"id": new_id(), "revision": 1, "enabled": false}),
    )
    .await?;
    ensure!(
        script
            .status(
                &format!(
                    "/api/scripts/agents/{owner}/threads/{}/turns/{}/files",
                    new_id(),
                    new_id()
                ),
                None
            )
            .await?
            == 403,
        "revoked script access"
    );
    Ok(())
}

async fn workflow_files(mode: &'static str) -> Result<()> {
    let (owner, worker, teammate, grandchild, foreign) =
        (new_id(), new_id(), new_id(), new_id(), new_id());
    let text = "workflow artifact exact";
    let model = GatedModel::start().await?;
    let (team, grand) = (teammate.clone(), grandchild.clone());
    model.respond(move |request| {
        if request.messages().iter().any(|message| message["role"] == "tool") {
            return Answer::text("Done");
        }
        let model = request.model();
        if ["delegate", "nested", "notice"].contains(&model) {
            Answer::tool_id(
                "file",
                "send_message",
                json!({"recipients": [if model == "nested" { &grand } else { &team }], "text": "Make file",
                    "expects_reply": model != "notice"}),
            )
        } else {
            Answer::tool_id("file", "create_text_file", json!({"name": "workflow.txt", "text": text}))
        }
    });
    let App { app, root, _model } = app_with(model).await?;
    let script = Script {
        directory: root.path().join("scripts"),
    };
    for agent in [&owner, &worker, &teammate, &grandchild, &foreign] {
        let model = if mode != "step" && *agent == worker {
            if mode == "notice" {
                "notice"
            } else {
                "delegate"
            }
        } else if mode == "nested" && *agent == teammate {
            "nested"
        } else {
            "fixture"
        };
        app.post(
            "/api/agents",
            json!({"runtime": "api", "id": agent, "name": agent, "model": model, "instructions": "Help"}),
        )
        .await?;
    }
    for agent in [&owner, &foreign] {
        app.post(
            &format!("/api/agents/{agent}/scripts"),
            json!({"id": new_id(), "revision": 0, "enabled": true}),
        )
        .await?;
    }
    let mut previous_file = String::new();
    for partial in if mode == "notice" {
        vec![false]
    } else {
        vec![false, true]
    } {
        let mut nodes = vec![
            json!({"id": "work", "kind": "agent", "agent": worker, "prompt": "Make file",
            "next": if partial { "ask" } else { "out" }}),
        ];
        if partial {
            nodes.push(
                json!({"id": "ask", "kind": "approval", "prompt": "Continue?", "yes": "out"}),
            );
        }
        nodes.push(json!({"id": "out", "kind": "output"}));
        let workflow = app
            .post(
                &format!("/api/agents/{owner}/workflows"),
                json!({"id": new_id(), "revision": 0, "name": "Files", "graph": {"entry": "work", "maxSteps": 3, "nodes": nodes}}),
            )
            .await?;
        let workflow_id = id(&workflow)?;
        let run_id = new_id();
        app.post(
            &format!("/api/workflows/{workflow_id}/run"),
            json!({"id":run_id,"revision":1,"input":"Work"}),
        )
        .await?;
        let run_path = format!("/api/workflow-runs/{run_id}");
        if partial {
            let run = until("Workflow reached approval", || async {
                let reply = app
                    .call(Method::GET, &format!("/api/workflow-runs/{run_id}"), None)
                    .await?;
                if reply.status == 404 {
                    return Ok(None);
                }
                let run = reply.ok()?;
                Ok((run["status"] == "approval").then_some(run))
            })
            .await?;
            app.post(
                &format!("/api/workflow-runs/{run_id}/cancel"),
                json!({"id": new_id(), "revision": run["revision"]}),
            )
            .await?;
        }
        let status = if partial { "cancelled" } else { "done" };
        app.wait_get(&run_path, |run| run["status"] == status)
            .await?;
        let path = format!("/api/scripts/agents/{owner}/workflow-runs/{run_id}");
        let run = script.json(&path).await?;
        if mode == "step" && !partial {
            ensure!(
                run["status"] == "done" && run["result"] == "Done",
                "run {run}"
            );
        }
        if mode == "notice" {
            let detail = app.get(&format!("/api/workflow-runs/{run_id}")).await?;
            let step = detail["steps"]
                .as_array()
                .and_then(|steps| steps.iter().find(|step| step["thread"].is_string()))
                .ok_or("step thread")?;
            let parent = rows(
                &app,
                &format!(
                    "/api/threads/{}/turns",
                    step["thread"].as_str().unwrap_or_default()
                ),
            )
            .await?[0]
                .clone();
            let child_turns = format!(
                "/api/threads/{}/turns",
                parent["agentMessages"][0]["thread"]
                    .as_str()
                    .ok_or("child")?
            );
            let child_turn = app
                .wait_get(&child_turns, |rows| rows[0]["status"] == "done")
                .await?[0]
                .clone();
            ensure!(
                child_turn["generatedFiles"].as_array().map(Vec::len) == Some(1),
                "teammate file"
            );
            ensure!(
                script.json(&path).await?["generatedFiles"] == json!([]),
                "notice file collected"
            );
            ensure!(
                script
                    .status(
                        &format!("{path}/files/{}", id(&child_turn["generatedFiles"][0])?),
                        None
                    )
                    .await?
                    == 404,
                "notice file readable"
            );
            app.post(
                &format!("/api/workflows/{workflow_id}/delete"),
                json!({"id": new_id(), "revision": 1}),
            )
            .await?;
            continue;
        }
        ensure!(
            run["generatedFiles"].as_array().map(Vec::len) == Some(1),
            "run files {}",
            run["generatedFiles"]
        );
        let file = id(&run["generatedFiles"][0])?;
        ensure!(
            script.call(&format!("{path}/files/{file}"), None).await?
                == (200, text.as_bytes().to_vec()),
            "script download"
        );
        ensure!(
            script
                .status(
                    &format!("/api/scripts/agents/{foreign}/workflow-runs/{run_id}/files/{file}"),
                    None
                )
                .await?
                == 404,
            "foreign agent read the file"
        );
        ensure!(
            script
                .status(&format!("{path}/files/{}", new_id()), None)
                .await?
                == 404,
            "unknown file"
        );
        if !previous_file.is_empty() {
            ensure!(
                script
                    .status(&format!("{path}/files/{previous_file}"), None)
                    .await?
                    == 404,
                "previous file visible"
            );
        }
        previous_file.clone_from(&file);
        let delete_thread = |thread: String, owner_agent: String| {
            let app = &app;
            async move {
                let side = rows(app, &format!("/api/agents/{owner_agent}/threads"))
                    .await?
                    .into_iter()
                    .find(|row| row["id"] == thread.as_str())
                    .ok_or("side thread")?;
                let archived = app
                    .post(&format!("/api/threads/{thread}/edit"), json!({"id": new_id(), "revision": side["revision"], "name": side["name"], "archived": true}))
                    .await?;
                app.post(
                    &format!("/api/threads/{thread}/delete"),
                    json!({"id": new_id(), "revision": archived["revision"]}),
                )
                .await?;
                Ok::<_, minarbot_testkit::Error>(())
            }
        };
        let detail = app.get(&format!("/api/workflow-runs/{run_id}")).await?;
        let step_thread = detail["steps"]
            .as_array()
            .and_then(|steps| steps.iter().find_map(|step| step["thread"].as_str()))
            .ok_or("step thread")?
            .to_owned();
        if !partial && ["reply", "nested"].contains(&mode) {
            let parent = rows(&app, &format!("/api/threads/{step_thread}/turns")).await?[0].clone();
            let child = parent["agentMessages"][0]["thread"]
                .as_str()
                .ok_or("child thread")?
                .to_owned();
            delete_thread(child, teammate.clone()).await?;
            ensure!(
                script.status(&format!("{path}/files/{file}"), None).await? == 404,
                "deleted teammate file readable"
            );
            ensure!(
                script.json(&path).await?["generatedFiles"] == json!([]),
                "deleted teammate file listed"
            );
        }
        if partial {
            delete_thread(step_thread, worker.clone()).await?;
            ensure!(
                script.status(&format!("{path}/files/{file}"), None).await? == 404,
                "deleted step file readable"
            );
            ensure!(
                script.json(&path).await?["generatedFiles"] == json!([]),
                "deleted step file listed"
            );
        }
        app.post(
            &format!("/api/workflows/{workflow_id}/delete"),
            json!({"id": new_id(), "revision": 1}),
        )
        .await?;
        ensure!(
            script.status(&format!("{path}/files/{file}"), None).await? == 404,
            "deleted workflow file readable"
        );
    }
    ensure!(
        rows(&app, &format!("/api/agents/{owner}/turns"))
            .await?
            .is_empty(),
        "main chat used"
    );
    app.post(
        &format!("/api/agents/{owner}/scripts"),
        json!({"id": new_id(), "revision": 1, "enabled": false}),
    )
    .await?;
    ensure!(
        script
            .status(
                &format!("/api/scripts/agents/{owner}/workflow-runs/{}", new_id()),
                None
            )
            .await?
            == 403,
        "revoked script access"
    );
    Ok(())
}

#[tokio::test]
async fn conversation_files_from_teammates_reply() -> Result<()> {
    task_files("reply").await
}

#[tokio::test]
async fn conversation_files_from_teammates_notice() -> Result<()> {
    task_files("notice").await
}

#[tokio::test]
async fn conversation_files_from_teammates_nested() -> Result<()> {
    task_files("nested").await
}

#[tokio::test]
async fn workflow_files_from_step_stay_scoped_to_the_run() -> Result<()> {
    workflow_files("step").await
}

#[tokio::test]
async fn workflow_files_from_reply_stay_scoped_to_the_run() -> Result<()> {
    workflow_files("reply").await
}

#[tokio::test]
async fn workflow_files_from_notice_stay_scoped_to_the_run() -> Result<()> {
    workflow_files("notice").await
}

#[tokio::test]
async fn workflow_files_from_nested_stay_scoped_to_the_run() -> Result<()> {
    workflow_files("nested").await
}
