//! A2UI surfaces: the agent shows one with `show_surface`, the user presses
//! a button, and the tool call returns that action to the agent.

use minarbot_testkit::{
    model::{ModelRequest, Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

fn messages(components: Value) -> Value {
    json!({"messages": [{"version": "1.0", "createSurface": {"surfaceId": "trip",
        "components": components, "dataModel": {"form": {"city": "Bandung", "nights": 2}}}}]})
}

fn trip_form() -> Value {
    messages(json!([
        {"id": "root", "component": "Column", "children": ["title", "city", "plan"]},
        {"id": "title", "component": "Text", "text": "Plan a trip"},
        {"id": "city", "component": "TextField", "label": "City", "value": {"@path": "/form/city"}},
        {"id": "plan", "component": "Button", "child": "plan_label", "variant": "primary",
            "action": {"event": {"name": "plan", "context": {"city": {"@path": "/form/city"}}}}},
        {"id": "plan_label", "component": "Text", "text": "Plan"}
    ]))
}

/// Each user message names the surface to show; the reply after the tool
/// result reports what came back.
fn surface_model(model: &ScriptedModel, results: Arc<Mutex<Vec<Value>>>) {
    model.respond(move |request: &ModelRequest| {
        if !request.called("show_surface") {
            let args = match request.last_user_text().split_whitespace().last() {
                Some("static") => messages(json!([
                    {"id": "root", "component": "Card", "child": "note"},
                    {"id": "note", "component": "Text", "text": "Three nights booked."}
                ])),
                Some("password") => {
                    let mut surface = trip_form();
                    let field = &mut surface["messages"][0]["createSurface"]["components"][2];
                    field["label"] = json!("Password");
                    field["variant"] = json!("obscured");
                    surface
                }
                Some("invalid") => messages(json!([{"id": "root", "component": "Marquee"}])),
                _ => trip_form(),
            };
            return Reply::tool_call("surface", "show_surface", args);
        }
        let result = request
            .tool_results()
            .last()
            .and_then(|message| message["content"].as_str())
            .and_then(|content| serde_json::from_str::<Value>(content).ok())
            .unwrap_or(Value::Null);
        if let Ok(mut results) = results.lock() {
            results.push(result.clone());
        }
        Reply::text(format!(
            "Surface {}",
            result["status"].as_str().unwrap_or("error")
        ))
    });
}

#[tokio::test]
async fn surfaces_render_wait_for_a_button_and_return_the_action() -> Result<()> {
    let results = Arc::new(Mutex::new(Vec::new()));
    let model = ScriptedModel::start().await?;
    surface_model(&model, results.clone());
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = app
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "A", "model": "fixture", "instructions": "Help"}),
        )
        .await?;
    let turns = format!("/api/agents/{}/turns", agent["id"].as_str().ok_or("agent")?);
    let last = |results: &Arc<Mutex<Vec<Value>>>| -> Result<Value> {
        Ok(results
            .lock()
            .map_err(|_| "poisoned")?
            .last()
            .cloned()
            .unwrap_or_default())
    };

    // A surface without agent buttons renders and returns at once.
    let id = new_id();
    app.post(&turns, json!({"id": id, "text": "show static"}))
        .await?;
    let done = app
        .wait_row(&turns, &id, |row| row["status"] == "done")
        .await?;
    ensure!(
        done["componentReplies"][0]["surface"]["surfaceId"] == "trip"
            && last(&results)?["status"] == "rendered",
        "static surface: {done}"
    );

    // An invalid surface comes back to the agent as an error it can fix.
    let id = new_id();
    app.post(&turns, json!({"id": id, "text": "show invalid"}))
        .await?;
    app.wait_row(&turns, &id, |row| row["status"] == "done")
        .await?;
    ensure!(
        last(&results)?["error"]
            .as_str()
            .is_some_and(|error| error.contains("not in the basic catalog")),
        "invalid surface: {:?}",
        last(&results)?
    );

    // Obscured fields in ordinary forms still send values to the model.
    // Refuse the entire surface before it can accept any input.
    let id = new_id();
    app.post(&turns, json!({"id":id,"text":"show password"}))
        .await?;
    let blocked = app.wait_status(&turns, &id, "done").await?;
    ensure!(
        blocked["componentReplies"].is_null()
            && blocked["harnessApprovals"] == json!([])
            && last(&results)?["error"]
                .as_str()
                .is_some_and(|e| e.contains("request_secret")),
        "An ordinary surface was allowed to ask for a password"
    );

    // A form waits for its button and returns the bound values.
    let id = new_id();
    app.post(&turns, json!({"id": id, "text": "show form"}))
        .await?;
    let waiting = app
        .wait_row(&turns, &id, |row| {
            row["harnessApprovals"][0]["kind"] == "surface"
        })
        .await?;
    let card = &waiting["harnessApprovals"][0];
    ensure!(
        card["state"] == "approval"
            && card["description"] == "Plan a trip"
            && card["input"]["surface"]["components"]
                .as_array()
                .map(Vec::len)
                == Some(5)
            && waiting["componentReplies"].is_null(),
        "waiting surface: {waiting}"
    );
    let path = format!(
        "{turns}/{id}/harness-approvals/{}",
        card["id"].as_str().unwrap_or_default()
    );
    let press = |name: &str, source: &str, context: Value| {
        json!({"id": new_id(), "revision": 1, "decision": "allow",
            "action": {"name": name, "sourceComponentId": source, "context": context}})
    };
    app.post_expect(&path, press("plan", "title", json!({})), 409)
        .await?;
    app.post_expect(&path, press("plan", "plan", json!({"other": 1})), 400)
        .await?;
    let mut pressed = press("plan", "plan", json!({"city": "Yogyakarta"}));
    // The sent data model is kept for the card but not passed to the agent.
    pressed["dataModel"] = json!({"form": {"city": "Yogyakarta", "nights": 4}});
    let decided = app.post_expect(&path, pressed.clone(), 200).await?;
    ensure!(decided["state"] == "decided", "decided: {decided}");
    ensure!(
        app.post_expect(&path, pressed, 200).await? == decided,
        "replayed press differs"
    );
    let done = app
        .wait_row(&turns, &id, |row| row["status"] == "done")
        .await?;
    let result = last(&results)?;
    ensure!(
        result["status"] == "action"
            && result["action"]["name"] == "plan"
            && result["action"]["surfaceId"] == "trip"
            && result["action"]["sourceComponentId"] == "plan"
            && result["action"]["context"] == json!({"city": "Yogyakarta"})
            && result["action"]["timestamp"].is_string()
            && result.get("dataModel").is_none(),
        "action result: {result}"
    );
    ensure!(
        done["harnessApprovals"][0]["state"] == "decided"
            && done["harnessApprovals"][0]["decision"] == "allow"
            && done["harnessApprovals"][0]["input"]["surface"]["dataModel"]["form"]["nights"] == 4,
        "settled card: {done}"
    );

    // Dismissing tells the agent nothing was chosen.
    let id = new_id();
    app.post(&turns, json!({"id": id, "text": "show form"}))
        .await?;
    let waiting = app
        .wait_row(&turns, &id, |row| {
            row["harnessApprovals"][0]["state"] == "approval"
        })
        .await?;
    let path = format!(
        "{turns}/{id}/harness-approvals/{}",
        waiting["harnessApprovals"][0]["id"]
            .as_str()
            .unwrap_or_default()
    );
    app.post_expect(
        &path,
        json!({"id": new_id(), "revision": 1, "decision": "deny"}),
        200,
    )
    .await?;
    app.wait_row(&turns, &id, |row| row["status"] == "done")
        .await?;
    ensure!(
        last(&results)?["status"] == "dismissed",
        "dismiss: {:?}",
        last(&results)?
    );
    Ok(())
}
