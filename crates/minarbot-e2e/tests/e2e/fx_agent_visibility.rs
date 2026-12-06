//! Agent visibility (port of `app/agent-visibility.test.ts`).

use crate::{
    fx_agents::create,
    fx_support::{gated, id, row, settle},
};
use minarbot_testkit::{
    db::Inspector,
    gated::{Answer, GatedModel},
    prelude::*,
    FIXED_CLOCK,
};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn hidden_agents_finish_active_work_hold_queue_across_restart_reject_new_work_and_skip_missed_schedules(
) -> Result<()> {
    let model = GatedModel::start().await?;
    let roster: Arc<Mutex<Vec<String>>> = Arc::default();
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, recorded) = (roster.clone(), calls.clone());
    model.respond(move |request| {
        let last = request.messages().last().cloned().unwrap_or(Value::Null);
        let text = last["content"].as_str().unwrap_or_default().to_owned();
        if text == "CHECK ROSTER" {
            return Answer::tool_id("list", "list_agents", json!({}));
        }
        if last["role"] == "tool" {
            let result: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if let Some(agents) = result["agents"].as_array() {
                if let Ok(mut seen) = seen.lock() {
                    seen.extend(
                        agents
                            .iter()
                            .filter_map(|agent| agent["id"].as_str().map(str::to_owned)),
                    );
                }
                return Answer::text("Finished");
            }
        }
        if let Ok(mut recorded) = recorded.lock() {
            recorded.push(text.clone());
        }
        match text.as_str() {
            "WAIT" => Answer::tool_id(
                "wait",
                "wait_for_event",
                json!({"event": "ready", "timeoutSeconds": 3600}),
            ),
            "HOLD" => Answer::Park,
            _ => Answer::text("Finished"),
        }
    });
    let root = TestRoot::new()?;
    let mut app = root.start(gated(&model).concurrency(1)).await?;
    let a = create(&app, "A").await?;
    let b = create(&app, "B").await?;
    let direct = format!("/api/agents/{a}/turns");
    let visibility = format!("/api/agents/{a}/visibility");
    let side = id(&app
        .post(
            &format!("/api/agents/{a}/threads"),
            json!({"id": new_id(), "name": "Side"}),
        )
        .await?)?;
    let channel = id(&app
        .post(
            "/api/channels",
            json!({"id": new_id(), "name": "Team", "instructions": "Help", "lead": a, "members": [a, b]}),
        )
        .await?)?;
    let routine = app
        .post(
            &format!("/api/agents/{a}/routines"),
            json!({"id": new_id(), "name": "Timer", "prompt": "Timer", "nextAt": FIXED_CLOCK + 3_600_000,
                "intervalSeconds": 60, "enabled": true}),
        )
        .await?;
    let routine_id = id(&routine)?;
    let waiting_id = new_id();
    let channel_path = format!("/api/channels/{channel}/turns");
    app.post(
        &channel_path,
        json!({"id": waiting_id, "text": "WAIT", "recipient": a}),
    )
    .await?;
    app.wait_row(&channel_path, &waiting_id, |turn| {
        turn["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
    })
    .await?;
    let (active, queued) = (new_id(), new_id());
    app.post(&direct, json!({"id": active, "text": "HOLD"}))
        .await?;
    let held = model.parked().await?;
    app.post(&direct, json!({"id": queued, "text": "QUEUED"}))
        .await?;
    let channel_queued = new_id();
    app.post(
        &channel_path,
        json!({"id": channel_queued, "text": "CHANNEL QUEUED", "recipient": a}),
    )
    .await?;
    let c = create(&app, "C").await?;
    let group = id(&app
        .post(
            "/api/channels",
            json!({"id": new_id(), "name": "Group", "instructions": "Help", "lead": a, "members": [a, b, c]}),
        )
        .await?)?;
    let group_path = format!("/api/channels/{group}/turns");
    let released = new_id();
    app.post(
        &group_path,
        json!({"id": released, "text": "REASSIGNED", "recipient": a}),
    )
    .await?;
    let hide = json!({"id": new_id(), "revision": 0, "hidden": true});
    let result = app.post(&visibility, hide.clone()).await?;
    ensure!(
        row(&app, &channel_path, &channel_queued).await?["agent"] == b.as_str(),
        "queued channel turn not moved to another member"
    );
    ensure!(
        app.post(&visibility, hide.clone()).await? == result,
        "hide replay"
    );
    let suspended = row(&app, &channel_path, &waiting_id).await?;
    ensure!(
        suspended["agent"] == a.as_str(),
        "waiting turn moved: {suspended}"
    );
    ensure!(
        suspended["routing"] != "released",
        "waiting turn released: {suspended}"
    );
    let waiting = row(&app, &group_path, &released).await?;
    ensure!(
        waiting["routing"] == "released",
        "group turn routing {waiting}"
    );
    app.post(
        &format!("{group_path}/{released}/pause"),
        json!({"id": new_id(), "revision": waiting["revision"]}),
    )
    .await?;
    let paused = row(&app, &group_path, &released).await?;
    app.post(
        &format!("{group_path}/{released}/reassign"),
        json!({"id": new_id(), "revision": paused["revision"], "recipient": b}),
    )
    .await?;
    ensure!(
        row(&app, &group_path, &released).await?["routing"] == "assigned",
        "reassigned routing"
    );
    let mut changed = hide.clone();
    changed["hidden"] = json!(false);
    app.post_expect(&visibility, changed, 409).await?;
    let mut fresh = hide.clone();
    fresh["id"] = json!(new_id());
    app.post_expect(&visibility, fresh, 409).await?;
    for path in [
        direct.clone(),
        format!("/api/threads/{side}/turns"),
        channel_path.clone(),
    ] {
        let mut body = json!({"id": new_id(), "text": "Denied"});
        if path.contains("channels") {
            body["recipient"] = json!(a);
        }
        app.post_expect(&path, body, 409).await?;
    }
    let hidden_lead = new_id();
    app.post_expect(
        &channel_path,
        json!({"id": hidden_lead, "text": "Hidden lead"}),
        202,
    )
    .await?;
    app.post_expect(
        &format!("/api/routines/{routine_id}/test"),
        json!({"id": new_id(), "revision": routine["revision"]}),
        409,
    )
    .await?;
    let workflow = app
        .post(
            &format!("/api/agents/{a}/workflows"),
            json!({"id": new_id(), "revision": 0, "name": "Workflow",
                "graph": {"entry": "out", "maxSteps": 1, "nodes": [{"id": "out", "kind": "output"}]}}),
        )
        .await?;
    let workflow_id = id(&workflow)?;
    app.post_expect(
        &format!("/api/workflows/{workflow_id}/run"),
        json!({"id": new_id(), "revision": 1, "input": "Denied"}),
        409,
    )
    .await?;
    app.post(
        &format!("/api/workflows/{workflow_id}/schedule"),
        json!({"id": new_id(), "revision": 0, "nextAt": FIXED_CLOCK - 1000, "intervalSeconds": null,
            "input": "skip", "enabled": true}),
    )
    .await?;
    let once = id(&app
        .post(
            &format!("/api/agents/{a}/routines"),
            json!({"id": new_id(), "name": "Once", "prompt": "Never run", "nextAt": FIXED_CLOCK - 1000,
                "intervalSeconds": null, "enabled": true}),
        )
        .await?)?;
    held.answer(Answer::text("Finished"));
    settle(&app, &direct, &active, "done").await?;
    ensure!(
        row(&app, &direct, &queued).await?["status"] == "queued",
        "hidden queue ran"
    );
    settle(&app, &channel_path, &channel_queued, "done").await?;
    settle(&app, &group_path, &released, "done").await?;
    // A visible member answers the hidden lead's message. Let it finish first:
    // the restart would interrupt it mid-run and it would never be answered.
    settle(&app, &channel_path, &hidden_lead, "done").await?;
    app.restart().await?;
    let agents = app.get("/api/agents").await?;
    ensure!(
        agents["agents"]
            .as_array()
            .and_then(|agents| agents.iter().find(|agent| agent["id"] == a.as_str()))
            .is_some_and(|agent| agent["hidden"] == true),
        "hidden flag lost: {agents}"
    );
    ensure!(
        row(&app, &direct, &queued).await?["status"] == "queued",
        "queue after restart"
    );
    let source = new_id();
    let roster_path = format!("/api/agents/{b}/turns");
    app.post_expect(
        &roster_path,
        json!({"id": source, "text": "CHECK ROSTER"}),
        202,
    )
    .await?;
    settle(&app, &roster_path, &source, "done").await?;
    {
        let roster = roster.lock().map_err(|_| "roster poisoned")?;
        ensure!(roster.contains(&c), "roster misses C: {roster:?}");
        ensure!(!roster.contains(&a), "roster lists hidden A: {roster:?}");
    }
    let routine2 = routine_id.clone();
    app.edit_database(move |db| {
        db.connection().execute(
            "UPDATE routines SET next_at=? WHERE id=?",
            (FIXED_CLOCK - 180_000, &routine2),
        )?;
        Ok(())
    })
    .await?;
    let restore = json!({"id": new_id(), "revision": 1, "hidden": false});
    app.post(&visibility, restore.clone()).await?;
    app.post(&visibility, restore).await?;
    settle(&app, &direct, &queued, "done").await?;
    settle(&app, &channel_path, &channel_queued, "done").await?;
    {
        let calls = calls.lock().map_err(|_| "calls poisoned")?;
        ensure!(
            calls
                .iter()
                .filter(|text| *text == "CHANNEL QUEUED")
                .count()
                == 1,
            "channel queued calls {calls:?}"
        );
        ensure!(
            calls.iter().filter(|text| *text == "QUEUED").count() == 1,
            "queued calls {calls:?}"
        );
        ensure!(calls.len() == 6, "calls {calls:?}");
    }
    app.shutdown().await?;
    let check = Inspector::open(root.database())?;
    ensure!(
        check.scalar::<i64>("SELECT next_at FROM routines WHERE id=?", [&routine_id])?
            > FIXED_CLOCK,
        "missed routine not moved forward"
    );
    ensure!(check.count("agent_visibility_skips")? == 2, "skips");
    ensure!(
        check.scalar::<i64>("SELECT enabled FROM routines WHERE id=?", [&once])? == 0,
        "one-off routine still enabled"
    );
    ensure!(
        check.scalar::<i64>(
            "SELECT enabled FROM workflow_schedules WHERE workflow=?",
            [&workflow_id]
        )? == 0,
        "workflow schedule still enabled"
    );
    ensure!(
        check.scalar::<String>(
            "SELECT reason FROM workflow_occurrences WHERE workflow=?",
            [&workflow_id]
        )? == "hidden",
        "workflow occurrence reason"
    );
    ensure!(
        check.scalar::<i64>(
            "SELECT count(*) FROM workflow_runs WHERE workflow=?",
            [&workflow_id]
        )? == 0,
        "hidden workflow ran"
    );
    Ok(())
}
