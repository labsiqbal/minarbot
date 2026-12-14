//! Work an agent hands off reports back to its conversation after the turn
//! that handed it off has ended: subagents started with `swarm_spawn`, and
//! tasks delegated to a teammate.

use crate::fx_support::{gated, id, rows, tool_json};
use minarbot_testkit::{
    gated::{Answer, Gate, GatedModel},
    model::ModelRequest,
    prelude::*,
    wait, Server,
};
use std::time::Duration;

/// How the turn that brings a coordinator back begins.
const REPORT: &str = "Subagents finished";

/// An agent that may start subagents, answered by the model named `lead`.
async fn coordinator(app: &Server) -> Result<String> {
    id(&app
        .post_expect(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Lead", "model": "lead",
                "instructions": "Coordinate.", "swarmEnabled": true}),
            201,
        )
        .await?)
}

fn spawn(names: &[&str]) -> Answer {
    let workers: Vec<Value> = names
        .iter()
        .map(|name| json!({"name": name, "brief": format!("Write {name}.")}))
        .collect();
    Answer::tool("swarm_spawn", json!({"title": "Build", "workers": workers}))
}

/// The subagent a request belongs to, from its assignment.
fn subagent(request: &ModelRequest) -> Option<String> {
    request.texts().iter().find_map(|text| {
        let (_, rest) = text.split_once("Subagent assignment for @")?;
        rest.split_whitespace().next().map(str::to_owned)
    })
}

/// Turns of the coordinator's conversation that report subagent outcomes.
async fn reports(app: &Server, path: &str) -> Result<Vec<Value>> {
    Ok(rows(app, path)
        .await?
        .into_iter()
        .filter(|row| row["text"].as_str().is_some_and(|t| t.contains(REPORT)))
        .collect())
}

/// Waits for the one report turn of `path` to be answered and returns it.
async fn report(app: &Server, path: &str) -> Result<Value> {
    let done = app
        .wait_get(path, |rows| {
            rows.as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["text"].as_str().is_some_and(|t| t.contains(REPORT))
                        && row["status"] == "done"
                })
            })
        })
        .await?;
    let found = reports(app, path).await?;
    ensure!(found.len() == 1, "one report turn, got {found:?} in {done}");
    found.into_iter().next().ok_or_else(|| "no report".into())
}

/// States of the subagents of the latest swarm of a conversation (`scope`,
/// such as `/api/threads/<id>`), by name.
async fn subagent_states(app: &Server, scope: &str) -> Result<Vec<(String, String)>> {
    let listed = app.get(&format!("{scope}/swarms")).await?;
    let Some(swarm) = listed["swarms"].as_array().and_then(|swarms| {
        swarms
            .iter()
            .find(|s| !s["id"].as_str().unwrap_or("").starts_with("delegation-"))
    }) else {
        return Ok(Vec::new());
    };
    let detail = app
        .get(&format!(
            "/api/swarms/{}",
            swarm["id"].as_str().unwrap_or("")
        ))
        .await?;
    Ok(detail["workers"]
        .as_array()
        .map(|workers| {
            workers
                .iter()
                .map(|w| {
                    (
                        w["name"].as_str().unwrap_or("").to_owned(),
                        w["state"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default())
}

async fn until_states(app: &Server, scope: &str, wanted: &[(&str, &str)]) -> Result<()> {
    wait::until("subagent states", || async {
        let states = subagent_states(app, scope).await?;
        Ok(wanted
            .iter()
            .all(|(name, state)| states.iter().any(|(n, s)| n == name && s == state))
            .then_some(()))
    })
    .await
}

#[tokio::test]
async fn subagents_outlive_their_turn_and_report_once_while_the_owner_is_answered() -> Result<()> {
    let (alpha, beta) = (Gate::new(), Gate::new());
    let model = GatedModel::start().await?;
    let (first, second) = (alpha.clone(), beta.clone());
    model.respond(move |request| {
        match subagent(request).as_deref() {
            Some("alpha") => return Answer::after(&first, Answer::text("ALPHA wrote a.txt")),
            Some("beta") => return Answer::after(&second, Answer::text("BETA wrote b.txt")),
            _ => {}
        }
        let text = request.last_user_text();
        if text.contains(REPORT) {
            return Answer::text("Both reported.");
        }
        if text.contains("How is it going") {
            return Answer::text("Still working.");
        }
        if request.tool_results().is_empty() {
            return spawn(&["alpha", "beta"]);
        }
        Answer::text("Subagents started.")
    });
    let root = TestRoot::new()?;
    let app = root.start(gated(&model)).await?;
    let lead = coordinator(&app).await?;
    // A named conversation, where an agent's running conversations are
    // limited: subagents must not take its places.
    let thread = id(&app
        .post(
            &format!("/api/agents/{lead}/threads"),
            json!({"id": new_id(), "name": "Build"}),
        )
        .await?)?;
    let scope = format!("/api/threads/{thread}");
    let turns = format!("{scope}/turns");
    let start = new_id();
    app.post_expect(&turns, json!({"id": start, "text": "Build it"}), 202)
        .await?;
    let started = app.wait_status(&turns, &start, "done").await?;
    ensure!(started["reply"] == "Subagents started.", "start: {started}");
    until_states(&app, &scope, &[("alpha", "working"), ("beta", "working")]).await?;

    // The coordinator's turn has ended; both subagents still work, and the
    // owner's next message is answered before they finish.
    let question = new_id();
    app.post_expect(
        &turns,
        json!({"id": question, "text": "How is it going?"}),
        202,
    )
    .await?;
    let answered = app.wait_status(&turns, &question, "done").await?;
    ensure!(answered["reply"] == "Still working.", "answer: {answered}");
    until_states(&app, &scope, &[("alpha", "working"), ("beta", "working")]).await?;

    alpha.open();
    until_states(&app, &scope, &[("alpha", "done"), ("beta", "working")]).await?;
    beta.open();
    let report = report(&app, &turns).await?;
    let text = report["text"].as_str().unwrap_or("");
    ensure!(
        text.contains("@alpha: done")
            && text.contains("ALPHA wrote a.txt")
            && text.contains("@beta: done")
            && text.contains("BETA wrote b.txt"),
        "report carries both outcomes: {text}"
    );
    ensure!(report["reply"] == "Both reported.", "report: {report}");
    Ok(())
}

#[tokio::test]
async fn a_coordinator_that_waited_in_place_is_not_woken_for_the_same_subagents() -> Result<()> {
    let model = GatedModel::start().await?;
    model.respond(move |request| {
        if let Some(name) = subagent(request) {
            return Answer::text(format!("{} finished.", name.to_uppercase()));
        }
        let text = request.last_user_text();
        if text.contains(REPORT) {
            return Answer::text("Reported.");
        }
        let last = request.tool_results().last().map(tool_json);
        if text.contains("Wait here") {
            return match last {
                None => spawn(&["alpha"]),
                Some(last) if last["allSettled"] == true => Answer::text("Waited."),
                Some(last) => Answer::tool(
                    "swarm_wait",
                    json!({"since": last["head"].as_i64().unwrap_or(0), "timeout_seconds": 60}),
                ),
            };
        }
        match last {
            None => spawn(&["beta"]),
            Some(_) => Answer::text("Started."),
        }
    });
    let root = TestRoot::new()?;
    let app = root.start(gated(&model)).await?;
    let lead = coordinator(&app).await?;
    let turns = format!("/api/agents/{lead}/turns");
    let waited = new_id();
    app.post_expect(&turns, json!({"id": waited, "text": "Wait here"}), 202)
        .await?;
    let done = app.wait_status(&turns, &waited, "done").await?;
    ensure!(done["reply"] == "Waited.", "waited: {done}");

    // A later turn that does not wait is brought back for its own subagent
    // only: the one the coordinator waited for was already seen.
    let later = new_id();
    app.post_expect(&turns, json!({"id": later, "text": "Start more"}), 202)
        .await?;
    app.wait_status(&turns, &later, "done").await?;
    let report = report(&app, &turns).await?;
    let text = report["text"].as_str().unwrap_or("");
    ensure!(
        text.contains("@beta: done") && text.contains("BETA finished.") && !text.contains("@alpha"),
        "report: {text}"
    );
    wait::never("a second report", Duration::from_secs(2), || async {
        Ok(reports(&app, &turns).await?.len() > 1)
    })
    .await
}

#[tokio::test]
async fn a_restart_reports_the_subagents_it_stopped() -> Result<()> {
    let model = GatedModel::start().await?;
    model.respond(move |request| {
        if subagent(request).is_some() {
            return Answer::Hang;
        }
        if request.last_user_text().contains(REPORT) {
            return Answer::text("Reported.");
        }
        if request.tool_results().is_empty() {
            return spawn(&["alpha", "beta"]);
        }
        Answer::text("Started.")
    });
    let root = TestRoot::new()?;
    let mut app = root.start(gated(&model)).await?;
    let lead = coordinator(&app).await?;
    let turns = format!("/api/agents/{lead}/turns");
    let start = new_id();
    app.post_expect(&turns, json!({"id": start, "text": "Build it"}), 202)
        .await?;
    app.wait_status(&turns, &start, "done").await?;
    wait::until("both subagents asked the model", || async {
        let asked = model
            .requests()
            .iter()
            .filter(|request| subagent(request).is_some())
            .count();
        Ok((asked >= 2).then_some(()))
    })
    .await?;

    app.restart().await?;
    let report = report(&app, &turns).await?;
    let text = report["text"].as_str().unwrap_or("");
    ensure!(
        text.contains("@alpha: stopped")
            && text.contains("@beta: stopped")
            && text.contains("Server stopped while subagent was running."),
        "report: {text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_delegated_result_reaches_a_conversation_whose_turn_failed() -> Result<()> {
    let child_done = Gate::new();
    let target: std::sync::Arc<std::sync::Mutex<String>> = Default::default();
    let model = GatedModel::start().await?;
    let (gate, child) = (child_done.clone(), target.clone());
    model.respond(move |request| {
        if request.model() == "child" {
            return Answer::after(&gate, Answer::text("CHILD_RESULT"));
        }
        if request
            .last_user_text()
            .contains("Delegated task completed")
        {
            return Answer::text("Parent received result");
        }
        if request.tool_results().is_empty() {
            let agent = child.lock().map(|value| value.clone()).unwrap_or_default();
            return Answer::tool(
                "delegate_task",
                json!({"agent": agent, "task": "Isolated work", "wait": false}),
            );
        }
        Answer::error(500)
    });
    let root = TestRoot::new()?;
    let app = root.start(gated(&model)).await?;
    let child_id = id(&app
        .post_expect(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Child", "model": "child", "instructions": "Help."}),
            201,
        )
        .await?)?;
    if let Ok(mut target) = target.lock() {
        target.clone_from(&child_id);
    }
    let parent = id(&app
        .post_expect(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Parent", "model": "parent", "instructions": "Coordinate."}),
            201,
        )
        .await?)?;
    let turns = format!("/api/agents/{parent}/turns");
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "Delegate it"}), 202)
        .await?;
    app.wait_status(&turns, &turn, "failed").await?;
    child_done.open();
    let rows = app
        .wait_get(&turns, |rows| {
            rows.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["reply"] == "Parent received result")
            })
        })
        .await?;
    let rows = rows.as_array().cloned().unwrap_or_default();
    let wake = rows
        .iter()
        .find(|row| row["reply"] == "Parent received result")
        .ok_or("no wake")?;
    ensure!(
        wake["text"]
            .as_str()
            .is_some_and(|text| text.contains("CHILD_RESULT")),
        "wake: {wake}"
    );
    ensure!(
        rows.iter()
            .any(|row| row["id"] == turn.as_str() && row["status"] == "failed"),
        "the delegating turn stays failed: {rows:?}"
    );
    Ok(())
}
