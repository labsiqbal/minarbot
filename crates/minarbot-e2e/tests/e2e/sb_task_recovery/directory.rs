//! The agent directory and activity scoped to project, human and channel.

use super::support::{
    admit_for, agent_body, begin, forced, lead_channel, new_project, run_tool, side_thread,
    status_of, with,
};
use crate::sb_task_support::task_revision;
use minarbot_testkit::prelude::*;
use minarbot_testkit::task_bridge::TaskFixture;

#[tokio::test]
async fn canonical_agent_directory_pages_authorized_teammates_and_scopes_activity_to_project_human_and_channel(
) -> Result<()> {
    let f = TaskFixture::new(&["list_agents"], None).await?;
    let other = new_project(&f, "Other").await?;
    let add = |project: String| {
        let f = &f;
        async move {
            let agent = new_id();
            f.human(
                minarbot_testkit::http::Method::POST,
                "/api/agents",
                Some(with(agent_body(&agent, "Peer", f), json!({"role": "Research agent", "instructions": "x".repeat(400), "projectId": project}))),
                &f.owner,
            )
            .await?
            .expect_ok()?;
            Ok::<_, minarbot_testkit::Error>(agent)
        }
    };
    let mut visible = Vec::new();
    for _ in 0..11 {
        visible.push(add(f.project.clone()).await?);
    }
    visible.sort();
    let hidden = add(f.project.clone()).await?;
    let deleted = add(f.project.clone()).await?;
    let foreign = add(other.clone()).await?;
    let unowned = new_id();
    f.db().execute_batch("CREATE TABLE IF NOT EXISTS agent_visibility(agent TEXT PRIMARY KEY,hidden INTEGER,revision INTEGER);")?;
    f.db()
        .execute("INSERT INTO agent_visibility VALUES (?,1,1)", [&hidden])?;
    f.db().execute(
        "UPDATE agent_projects SET deleted=1 WHERE agent=?",
        [&deleted],
    )?;
    f.db().execute("INSERT INTO agents(id,name,model,instructions) VALUES (?,'Foreign','fixture','PRIVATE_PROFILE')", [&unowned])?;
    f.db().execute(
        "INSERT INTO agent_projects VALUES (?,?,'','{\"tools\":[]}',1,0)",
        [&f.project, &unowned],
    )?;
    f.db().execute(
        "INSERT INTO agent_authority VALUES (?,?,?,NULL,1)",
        [&unowned, &f.foreign.account_id, &f.home],
    )?;
    for agent in [&f.agent, &visible[0]] {
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&f.project, &f.member.account_id, agent],
        )?;
    }
    f.db().execute(
        "INSERT INTO response_policies VALUES (?,?,?,0,1)",
        [&f.project, &f.member.account_id, &visible[0]],
    )?;
    let channel = lead_channel(&f, &[&f.agent, &visible[0], &foreign, &hidden])?;
    let (owner, member) = (f.owner.clone(), f.member.clone());
    let ids = |page: &Value| -> Vec<Value> {
        page["agents"]
            .as_array()
            .map(|rows| rows.iter().map(|row| row["id"].clone()).collect())
            .unwrap_or_default()
    };
    let list = "list_agents";
    let direct = admit_for(&f, &f.agent, &owner, &f.project, "direct", "", "Directory").await?;
    let mut main = begin(&f, &direct, &owner).await?;
    let first = run_tool(&f, &mut main, list, json!({})).await?;
    let first_page: Vec<Value> = visible[..10].iter().map(|id| json!(id)).collect();
    ensure!(ids(&first) == first_page, "first page: {first}");
    ensure!(
        first["next_after"] == visible[9].as_str(),
        "cursor: {first}"
    );
    ensure!(
        first["agents"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row["role"] == "Research agent"
                && row["description"].as_str().map(|text| text.chars().count()) == Some(300)
                && row["status"] == "idle"
                && row["queuedMessages"] == 0)),
        "rows: {first}"
    );
    let second = run_tool(&f, &mut main, list, json!({"after": first["next_after"]})).await?;
    ensure!(
        ids(&second) == [json!(visible[10])],
        "second page: {second}"
    );
    ensure!(second["next_after"].is_null(), "last cursor: {second}");
    for after in [json!(""), Value::Null, json!(42), json!("bad")] {
        ensure!(
            status_of(&f, &mut main, json!({"after": after}), list).await? == 400,
            "after {after} accepted"
        );
    }
    let peer = visible[0].clone();
    let thread = side_thread(&f, &f.agent, &member.account_id, &f.project)?;
    let side_id = admit_for(
        &f,
        &f.agent,
        &member,
        &f.project,
        "side",
        &thread,
        "Directory",
    )
    .await?;
    let mut side = begin(&f, &side_id, &member).await?;
    let room_id = admit_for(
        &f,
        &f.agent,
        &member,
        &f.project,
        "channel",
        &channel,
        "Directory",
    )
    .await?;
    let mut room = begin(&f, &room_id, &member).await?;
    ensure!(
        ids(&run_tool(&f, &mut side, list, json!({})).await?) == [json!(peer)],
        "side directory"
    );
    ensure!(
        ids(&run_tool(&f, &mut room, list, json!({})).await?) == [json!(peer)],
        "room directory"
    );
    let private_id = admit_for(&f, &peer, &owner, &f.project, "direct", "", "Directory").await?;
    begin(&f, &private_id, &owner).await?;
    ensure!(
        run_tool(&f, &mut side, list, json!({})).await?["agents"][0]["status"] == "idle",
        "side sees owner work"
    );
    ensure!(
        run_tool(&f, &mut room, list, json!({})).await?["agents"][0]["status"] == "idle",
        "room sees owner work"
    );
    ensure!(
        run_tool(&f, &mut main, list, json!({})).await?["agents"][0]["status"] == "working",
        "owner work hidden"
    );
    f.db().execute(
        "INSERT INTO agent_projects SELECT ?,agent,rules,capabilities_json,1,0 FROM agent_projects WHERE project=? AND agent=?",
        [&other, &f.project, &peer],
    )?;
    let elsewhere = admit_for(&f, &peer, &owner, &other, "direct", "", "Directory").await?;
    begin(&f, &elsewhere, &owner).await?;
    f.control(
        &owner,
        &private_id,
        json!({"requestId": new_id(), "expectedRevision": 2, "operation": "cancel"}),
    )
    .await?
    .expect_ok()?;
    ensure!(
        run_tool(&f, &mut main, list, json!({})).await?["agents"][0]["status"] == "idle",
        "other-project work counted"
    );
    admit_for(&f, &peer, &member, &f.project, "direct", "", "Directory").await?;
    let queued = run_tool(&f, &mut side, list, json!({})).await?;
    ensure!(
        queued["agents"][0]["status"] == "waiting",
        "queued status: {queued}"
    );
    ensure!(
        run_tool(&f, &mut side, list, json!({})).await?["agents"][0]["queuedMessages"] == 1,
        "queued count"
    );
    ensure!(
        run_tool(&f, &mut room, list, json!({})).await?["agents"][0]["status"] == "idle",
        "room sees direct work"
    );
    let shared_id = admit_for(
        &f,
        &peer,
        &member,
        &f.project,
        "channel",
        &channel,
        "Directory",
    )
    .await?;
    begin(&f, &shared_id, &member).await?;
    let working = run_tool(&f, &mut room, list, json!({})).await?;
    ensure!(
        working["agents"][0]["status"] == "working",
        "room work: {working}"
    );
    ensure!(
        run_tool(&f, &mut room, list, json!({})).await?["agents"][0]["queuedMessages"] == 0,
        "room queue"
    );
    f.control(
        &member,
        &shared_id,
        json!({"requestId": new_id(), "expectedRevision": 2, "operation": "pause"}),
    )
    .await?
    .expect_ok()?;
    ensure!(
        run_tool(&f, &mut room, list, json!({})).await?["agents"][0]["status"] == "waiting",
        "paused room work"
    );
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=0,revision=revision+1 WHERE project=? AND account=? AND agent=?",
        [&f.project, &member.account_id, &peer],
    )?;
    ensure!(
        run_tool(&f, &mut side, list, json!({})).await?["agents"] == json!([]),
        "revoked side directory"
    );
    ensure!(
        run_tool(&f, &mut room, list, json!({})).await?["agents"] == json!([]),
        "revoked room directory"
    );
    forced(&f, &main, list, &json!({"projectId": other}).to_string())
        .await?
        .expect_code("unknown_field")?;
    let revision = task_revision(&f, &main).await?;
    f.control(
        &owner,
        &main.id,
        json!({"requestId": new_id(), "expectedRevision": revision, "operation": "pause"}),
    )
    .await?
    .expect_ok()?;
    let paused = task_revision(&f, &main).await?;
    let moved = f
        .control(&owner, &main.id, json!({"requestId": new_id(), "expectedRevision": paused, "operation": "reassign", "recipientAgentId": peer}))
        .await?
        .expect_ok()?;
    let mut successor = begin(
        &f,
        moved.data()["taskId"].as_str().ok_or("successor")?,
        &owner,
    )
    .await?;
    let page = run_tool(&f, &mut successor, list, json!({})).await?;
    ensure!(
        !ids(&page)
            .iter()
            .any(|id| *id == f.agent.as_str() || *id == peer.as_str()),
        "successor directory: {page}"
    );
    Ok(())
}
