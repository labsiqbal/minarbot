use minarbot_testkit::{
    db::Inspector,
    model::{Reply, ScriptedModel, ToolCall},
    prelude::*,
};
use std::time::Duration;

async fn start(model: &ScriptedModel) -> Result<Server> {
    let root = TestRoot::new()?;
    root.start(
        ServerConfig::new()
            .model(model)
            .option(
                "projectRoot",
                root.path().join("projects").to_string_lossy(),
            )
            .env("HOME", root.path().to_string_lossy()),
    )
    .await
}
async fn add(app: &Server, name: &str) -> Result<String> {
    let id = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id":id, "name":name, "runtime":"api","model":"fixture","instructions":"Initial."}),
        201,
    )
    .await?;
    Ok(id)
}
async fn turn(app: &Server, id: &str, msg: &str) -> Result<String> {
    let path = format!("/api/agents/{id}/turns");
    let tid = new_id();
    app.post_expect(&path, json!({"id":tid,"text":msg}), 202)
        .await?;
    app.wait_status(&path, &tid, "done").await?;
    Ok(tid)
}

#[tokio::test]
async fn vulp_dispatches_one_review_from_the_original_section() -> Result<()> {
    check_review(false).await
}

#[tokio::test]
async fn vulp_limits_the_follow_up_to_the_requested_reviewer() -> Result<()> {
    check_review(true).await
}

async fn check_review(named: bool) -> Result<()> {
    let model = ScriptedModel::start().await?;
    let app = start(&model).await?;
    let db = Inspector::open(app.database())?;
    let lead = add(&app, "Builder").await?;
    let qa = add(&app, "Reviewer").await?;
    let project = new_id();
    let p = app
        .post(
            "/api/projects",
            json!({
                "id":project, "name":"Audit", "folders":[{"mode":"new"}],
                "members":[{"agent":lead,"write":true},{"agent":qa,"write":false}],
                "confirmWrite":true
            }),
        )
        .await?;
    let section = p["sections"][0]["id"].as_str().ok_or("section")?.to_owned();
    let g = &app.get("/api/agents").await?["guide"];
    let vid = g["id"].as_str().ok_or("Vulp")?;
    app.post(
        &format!("/api/agents/{vid}/edit"),
        json!({
            "id":new_id(), "revision":g["revision"], "model":"fixture",
            "runtime":"api", "confirmRuntime":true
        }),
    )
    .await?;
    let reviewer = qa.clone();
    let sid = section.clone();
    let tool = "handoff_to_project_section";
    model.respond(move |request| {
        let text = request.last_user_text();
        let build = text == "Build then review";
        let wake = text.contains("Continue any remaining follow-up");
        if request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool")
        {
            let reply = Reply::text("Dispatched.");
            // Exercise both completion orders relative to the dispatching turn.
            return if build && named {
                reply.delay(Duration::from_millis(350))
            } else {
                reply
            };
        }
        if build {
            let mut args = json!({
                "requestId":new_id(), "project":project, "section":sid,
                "agent":lead, "task":"Build item", "wakeOnComplete":true
            });
            if named {
                args["followUpAgent"] = json!(reviewer);
            }
            return Reply::tool(tool, args);
        }
        if wake && request.tool_names() == [tool] {
            let args = json!({
                "requestId":new_id(), "project":project, "section":sid,
                "agent":reviewer, "task":"Review item"
            });
            let mut duplicate = args.clone();
            duplicate["requestId"] = json!(new_id());
            return Reply::tool_calls(vec![
                ToolCall::new("review", tool, args.clone()),
                ToolCall::new("retry", tool, args),
                ToolCall::new("extra", tool, duplicate),
            ]);
        }
        Reply::text("Work completed.")
    });
    let parent = turn(&app, vid, "Build then review").await?;
    let wake = until("wake completed", || async {
        Ok(db
            .rows(
                "SELECT id,status,origin,reply FROM turns
             WHERE parent=? AND origin='vulp-handoff' AND status IN ('done','failed')",
                [&parent],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        wake["status"] == "done" && wake["reply"] == "Dispatched.",
        "wake {wake}"
    );
    let requests = model.requests();
    let request = requests
        .iter()
        .find(|r| {
            r.last_user_text()
                .contains("Continue any remaining follow-up")
        })
        .ok_or("missing wake")?;
    ensure!(
        request.tool_names() == [tool],
        "wake tools {:?}",
        request.tool_names()
    );
    let props = &request.body["tools"][0]["function"]["parameters"]["properties"];
    let agents = props["agent"]["enum"]
        .as_array()
        .ok_or("missing allowed agents")?;
    ensure!(
        props["section"]["enum"] == json!([section])
            && agents.contains(&json!(qa))
            && agents.len() == if named { 1 } else { 2 }
            && props["newSection"]["enum"] == json!([false])
            && props["swarm"]["enum"] == json!([false])
            && props["followUpAgent"].is_null(),
        "scope {props}"
    );
    let wake_id = wake["id"].as_str().ok_or("wake id")?;
    let dest = until("review completed and reported", || async {
        Ok(db
            .rows(
                "SELECT h.agent,t.channel,t.reply FROM vulp_handoffs h
             JOIN turns t ON h.target_turn=t.id AND h.agent=t.agent
             WHERE h.turn=? AND h.reported=1 AND t.status='done'",
                [wake_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        dest["channel"] == section && dest["agent"] == qa && dest["reply"] == "Work completed.",
        "review {dest}"
    );
    ensure!(
        db.scalar::<i64>(
            "SELECT count(*) FROM turns WHERE agent=? AND channel=?",
            [&qa, &section]
        )? == 1,
        "duplicate review"
    );
    let row = app
        .row(&format!("/api/agents/{vid}/turns"), wake_id)
        .await?
        .ok_or("missing follow-up in history")?;
    let handoffs = row["guide"]["handoffs"]
        .as_array()
        .ok_or("no handoff cards")?;
    ensure!(
        handoffs.len() == 1 && handoffs[0]["agent"] == qa && handoffs[0]["targetStatus"] == "done",
        "handoff cards {handoffs:?}"
    );
    Ok(())
}

#[tokio::test]
async fn owner_edits_survive_stale_instruction_approval_and_revert() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Answered."));
    let app = start(&model).await?;
    let id = add(&app, "Writer").await?;
    let db = Inspector::open(app.database())?;
    let agent = format!("/api/agents/{id}");
    let current = || db.scalar::<String>("SELECT instructions FROM agents WHERE id=?", [&id]);
    let revision = || db.scalar::<i64>("SELECT revision FROM agents WHERE id=?", [&id]);
    for i in 0..3 {
        let t = turn(&app, &id, &format!("Task {i}")).await?;
        app.post(
            &format!("/api/turns/{t}/feedback"),
            json!({"rating":-1,"note":"Needs revision."}),
        )
        .await?;
    }
    let snapshot = app
        .post(&format!("{agent}/learning/run"), json!({}))
        .await?;
    let pending = snapshot["snapshot"]["proposals"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["kind"] == "instruction_diff"))
        .ok_or("missing proposal")?;
    let path = format!(
        "/api/learning/proposals/{}",
        pending["id"].as_str().ok_or("id")?
    );
    let edit = |r: i64, text: &str| json!({"id":new_id(),"revision":r,"name":"Writer","model":"fixture","instructions":text});
    let before = "Initial. Owner A.";
    app.post(&format!("{agent}/edit"), edit(revision()?, before))
        .await?;
    ensure!(current()? == before, "A");
    let fresh = app.get(&format!("{agent}/learning")).await?;
    let reviewed = fresh["proposals"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == pending["id"]))
        .ok_or("review")?;
    ensure!(
        reviewed["conflict"].is_string()
            && reviewed["diffPreview"]
                .as_str()
                .is_some_and(|s| s.contains(before)),
        "stale review {reviewed}"
    );
    app.post_expect(&format!("{path}/approve"), json!({}), 409)
        .await?;
    ensure!(current()? == before, "approval overwrote A");
    app.post(&format!("{path}/reject"), json!({})).await?;
    let next = app
        .post(&format!("{agent}/learning/run"), json!({}))
        .await?;
    let fresh = &next["snapshot"]["proposals"][0];
    let path = format!(
        "/api/learning/proposals/{}",
        fresh["id"].as_str().ok_or("fresh proposal")?
    );
    app.post(&format!("{path}/approve"), json!({})).await?;
    ensure!(
        current()? == fresh["proposedContent"] && current()?.contains(before),
        "fresh approval"
    );
    let after = format!("{} Owner B.", current()?);
    app.post(&format!("{agent}/edit"), edit(revision()?, &after))
        .await?;
    app.post_expect(&format!("{path}/revert"), json!({}), 409)
        .await?;
    ensure!(current()? == after, "revert overwrote B");
    let latest = app.get(&format!("{agent}/learning")).await?;
    let review = &latest["proposals"][0];
    ensure!(
        review["status"] == "approved"
            && review["restoreText"] == before
            && review["conflict"].is_string()
            && review["diffPreview"]
                .as_str()
                .is_some_and(|s| s.contains("Owner B.")),
        "stale revert {review}"
    );
    Ok(())
}

async fn check_skill(applied: i64, repin: bool) -> Result<()> {
    let model = ScriptedModel::start().await?;
    let app = start(&model).await?;
    let aid = add(&app, "Editor").await?;
    let db = Inspector::open(app.database())?;
    let agent = format!("/api/agents/{aid}");
    let save = |r: i64| json!({"id":new_id(),"revision":r,"name":"Checklist","description":"Check it.","content":format!("Review checklist version {}",r+1)});
    let pin = |rev: i64, v: i64| json!({"id":new_id(),"revision":rev,"version":v,"enabled":true});
    let mut args = json!({"kind":"new_skill","title":"Checklist","description":"Review the list","content":"Review all items."});
    if applied == 2 {
        let saved = app.post("/api/skills", save(0)).await?;
        let sid = saved["id"].as_str().ok_or("saved skill")?;
        let mut original = pin(0, 1);
        original["enabled"] = json!(false);
        app.post(&format!("{agent}/skills/{sid}"), original).await?;
        args["kind"] = json!("update_skill");
        args["skill_id"] = json!(sid);
    }
    model.push(Reply::tool("propose_skill_change", args));
    model.push(Reply::text("Proposed."));
    turn(&app, &aid, "Suggest a checklist").await?;
    let snapshot = app.get(&format!("{agent}/learning")).await?;
    let pid = snapshot["proposals"][0]["id"].as_str().ok_or("proposal")?;
    let path = format!("/api/learning/proposals/{pid}");
    let a = app.post(&format!("{path}/approve"), json!({})).await?;
    let sid = a["appliedSkillId"].as_str().ok_or("skill")?;
    let installed = || {
        db.row(
            "SELECT * FROM agent_skills WHERE agent=? AND skill=?",
            [aid.as_str(), sid],
        )
    };
    ensure!(installed()?["version"] == applied, "approval");
    if repin {
        app.post(&format!("/api/skills/{sid}"), save(applied))
            .await?;
        app.post(
            &format!("{agent}/skills/{sid}"),
            pin(installed()?["revision"].as_i64().ok_or("rev")?, applied + 1),
        )
        .await?;
    }
    let pre = installed()?;
    if repin {
        app.post_expect(&format!("{path}/revert"), json!({}), 409)
            .await?;
        let snapshot = app.get(&format!("{agent}/learning")).await?;
        let proposal = &snapshot["proposals"][0];
        ensure!(
            installed()? == pre
                && proposal["status"] == "approved"
                && proposal["conflict"]
                    .as_str()
                    .is_some_and(|s| s.contains(&format!("Version {}", applied + 1))),
            "repin {proposal}"
        );
    } else {
        let r = app.post(&format!("{path}/revert"), json!({})).await?;
        let post = installed()?;
        ensure!(
            r["status"] == "reverted"
                && post["enabled"] == 0
                && post["version"] == 1
                && post["removed"] == i64::from(applied == 1),
            "rollback {post}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn reverting_a_new_skill_removes_its_installation() -> Result<()> {
    check_skill(1, false).await
}

#[tokio::test]
async fn reverting_an_update_restores_the_prior_disabled_pin() -> Result<()> {
    check_skill(2, false).await
}

#[tokio::test]
async fn repinning_a_new_skill_blocks_revert() -> Result<()> {
    check_skill(1, true).await
}

#[tokio::test]
async fn repinning_an_updated_skill_blocks_revert() -> Result<()> {
    check_skill(2, true).await
}
