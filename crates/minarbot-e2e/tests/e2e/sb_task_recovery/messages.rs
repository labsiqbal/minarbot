//! Task messages, child tasks, group waits and cancellation.

use super::support::{
    admit_for, agent_body, begin, children, lead_channel, lookup_data, new_project, read_intent,
    remember, result_content, run_tool, scope_row, status_of, task_state, with,
};
use crate::sb_task_support::{field, one, stage, task_revision, Task};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::{digest_command, sha256_hex};
use minarbot_testkit::task_bridge::{Envelope, TaskFixture};

async fn context_of(f: &TaskFixture, task: &Task) -> Result<Envelope> {
    let revision = task_revision(f, task).await?;
    f.task_op("context", &task.id, json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": revision}), &task.token)
        .await
}

/// Acquire with a fresh token without expecting success.
async fn try_acquire(f: &TaskFixture, task: &str) -> Result<Envelope> {
    let token = minarbot_testkit::task_bridge::random_token()?;
    f.acquire(
        json!({"requestId": new_id(), "taskId": task, "previousExecutorGeneration": 0, "executorTokenHash": sha256_hex(&token),
            "lockProof": minarbot_testkit::task_bridge::lock_proof()}),
        &token,
    )
    .await
}

async fn control_as(
    f: &TaskFixture,
    actor: &minarbot_testkit::canonical::Account,
    task: &str,
    operation: &str,
) -> Result<Envelope> {
    let revision = lookup_data(f, actor, task).await?["revision"].clone();
    f.control(
        actor,
        task,
        json!({"requestId": new_id(), "expectedRevision": revision, "operation": operation}),
    )
    .await?
    .expect_ok()
}

#[tokio::test]
async fn canonical_messages_retain_full_assignment_isolated_children_group_waits_and_atomic_cancellation(
) -> Result<()> {
    let f = TaskFixture::new(
        &[
            "send_message",
            "list_agents",
            "read_provider_settings",
            "search_memory",
        ],
        None,
    )
    .await?;
    let mut peers: Vec<String> = (0..11).map(|_| new_id()).collect();
    peers.sort();
    let other = new_project(&f, "Other").await?;
    let foreign = new_id();
    for agent in peers.iter().chain([&foreign]) {
        let project = if *agent == foreign {
            &other
        } else {
            &f.project
        };
        f.human(
            minarbot_testkit::http::Method::POST,
            "/api/agents",
            Some(with(
                agent_body(agent, agent, &f),
                json!({"instructions": "Recipient", "projectId": project}),
            )),
            &f.owner,
        )
        .await?
        .expect_ok()?;
    }
    for agent in std::iter::once(&f.agent).chain(peers.iter()) {
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&f.project, &f.member.account_id, agent],
        )?;
    }
    let member = f.member.clone();
    let new_task = || async {
        let command = f.command(json!({}));
        f.admit(&member, &command).await?.expect_ok()?;
        begin(&f, command["requestId"].as_str().ok_or("task")?, &member).await
    };
    let send = "send_message";
    let message = |recipients: &[&String], text: &str, reply: bool| json!({"recipients": recipients, "text": text, "expects_reply": reply});
    let mut main = new_task().await?;
    let sent = run_tool(
        &f,
        &mut main,
        send,
        message(&[&peers[10]], "Only explicit text", false),
    )
    .await?;
    ensure!(sent["status"] == "sent", "sent: {sent}");
    let mut notice = begin(&f, &children(&f, &sent["request"])?[0], &member).await?;
    let notice_snapshot = context_of(&f, &notice).await?.expect_ok()?.data()["snapshot"].clone();
    ensure!(
        notice_snapshot["conversation"]["message"]
            == json!({"text": "Only explicit text", "files": []}),
        "notice message: {}",
        notice_snapshot["conversation"]
    );
    ensure!(
        notice_snapshot["conversation"]["history"] == json!([]),
        "notice history: {}",
        notice_snapshot["conversation"]
    );
    ensure!(
        !notice_snapshot["tools"]
            .as_array()
            .is_some_and(
                |tools| tools.iter().any(|tool| ["list_agents", "send_message"]
                    .contains(&tool["function"]["name"].as_str().unwrap_or_default()))
            ),
        "notice tools: {}",
        notice_snapshot["tools"]
    );
    stage(&f, &mut notice, &json!({}), "list_agents")
        .await?
        .run(&f)
        .await?
        .expect_code("execution_denied")?;
    let invalid = run_tool(
        &f,
        &mut main,
        send,
        message(&[&peers[0], &foreign], "No partial delivery", false),
    )
    .await?;
    ensure!(invalid["status"] == 404, "foreign recipient: {invalid}");
    ensure!(
        field(
            &f,
            "SELECT count(*) n FROM agent_requests WHERE turn=?",
            [&main.id],
            "n"
        )? == 1,
        "partial delivery saved"
    );
    let upper = peers[0].to_uppercase();
    for args in [
        json!({"recipients": [peers[0], upper], "text": "Duplicate", "expects_reply": false}),
        message(&[&peers[0]], "\u{0}", false),
        json!({"recipients": [], "text": "Empty", "expects_reply": false}),
        json!({"recipients": [peers[0]], "text": "Missing flag"}),
    ] {
        ensure!(
            status_of(&f, &mut main, args.clone(), send)
                .await?
                .is_number(),
            "accepted {args}"
        );
    }
    let atomic = stage(
        &f,
        &mut main,
        &message(&[&peers[0], &peers[1]], "Atomic group", true),
        send,
    )
    .await?;
    let before = field(&f, "SELECT count(*) n FROM tasks", [], "n")?;
    f.db().execute_batch("CREATE TRIGGER fail_message_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'result journal failed'); END")?;
    atomic.run(&f).await?.expect_code("storage_failed")?;
    f.db().execute_batch("DROP TRIGGER fail_message_result")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM tasks", [], "n")? == before,
        "failed group kept tasks"
    );
    let group = result_content(&atomic.run(&f).await?.expect_ok()?);
    ensure!(
        children(&f, &group["request"])?.len() == 2,
        "group deliveries"
    );
    ensure!(
        result_content(&atomic.run(&f).await?.expect_ok()?) == group,
        "group replay"
    );
    context_of(&f, &main).await?.expect_code("waiting_agents")?;
    let ids = children(&f, &group["request"])?;
    let mut child = begin(&f, &ids[0], &member).await?;
    ensure!(
        !one(
            &f,
            "SELECT 1 x FROM tasks WHERE id=? AND initiator_account=?",
            [&child.id, &member.account_id]
        )?
        .is_null(),
        "child initiator"
    );
    let roster = run_tool(&f, &mut child, "list_agents", json!({})).await?;
    ensure!(
        !roster["agents"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == f.agent.as_str())),
        "requester listed: {roster}"
    );
    let old_context = context_of(&f, &child).await?.expect_ok()?;
    control_as(&f, &member, &main.id, "pause").await?;
    context_of(&f, &child)
        .await?
        .expect_code("task_not_runnable")?;
    try_acquire(&f, &ids[1])
        .await?
        .expect_code("task_not_runnable")?;
    control_as(&f, &member, &main.id, "resume").await?;
    let old_ref = old_context.data()["snapshotRef"].clone();
    let stale_action = new_id();
    let child_revision = task_revision(&f, &child).await?;
    let stale_payload = sha256_hex("read");
    let sequence = child.sequence;
    let stale_intent = read_intent(
        &child.id,
        &stale_action,
        sequence,
        &child.ownership,
        &stale_payload,
        &old_ref,
    );
    f.prepare(&child.id, &stale_action, json!({"requestId": new_id(), "sequence": sequence, "ownership": child.ownership, "payloadDigest": stale_payload,
        "actionKind": "read", "contextSnapshotId": old_ref["snapshotId"], "contextDigest": old_ref["digest"], "grantRevision": 1,
        "expectedTaskRevision": child_revision, "journalSequence": sequence + 1, "intentDigest": stale_intent}), &child.token)
        .await?
        .expect_code("context_stale")?;
    control_as(&f, &member, &child.id, "pause").await?;
    control_as(&f, &member, &main.id, "pause").await?;
    control_as(&f, &member, &main.id, "resume").await?;
    ensure!(
        task_state(&f, &member, &child.id).await? == "paused",
        "main resume resumed a paused child"
    );
    let paused_context = context_of(&f, &child).await?.expect_ok()?;
    let paused_ref = paused_context.data()["snapshotRef"].clone();
    let paused_revision = task_revision(&f, &child).await?;
    let paused_action = new_id();
    let paused_call =
        json!({"id": paused_action, "function": {"name": "list_agents", "arguments": "{}"}});
    let paused_digest = minarbot_testkit::task_bridge::tool_digest(
        &paused_call,
        &json!(paused_revision.as_i64().unwrap_or(0) + 1),
        None,
    );
    let paused_intent = digest_command(&json!([
        child.id,
        paused_action,
        child.sequence,
        child.ownership,
        paused_digest,
        "canonical",
        paused_ref["snapshotId"],
        paused_ref["digest"],
        null,
        null,
        1,
        null,
        null,
        null
    ]));
    f.prepare(&child.id, &paused_action, json!({"requestId": new_id(), "sequence": child.sequence, "ownership": child.ownership,
        "payloadDigest": paused_digest, "actionKind": "canonical", "contextSnapshotId": paused_ref["snapshotId"], "contextDigest": paused_ref["digest"],
        "grantRevision": 1, "expectedTaskRevision": paused_revision, "journalSequence": child.sequence + 1, "intentDigest": paused_intent}), &child.token)
        .await?
        .expect_code("task_not_runnable")?;
    control_as(&f, &member, &child.id, "resume").await?;
    let nested = run_tool(
        &f,
        &mut child,
        send,
        message(&[&peers[2]], "Nested explicit task", true),
    )
    .await?;
    let grandchild = children(&f, &nested["request"])?[0].clone();
    for task in &ids {
        control_as(&f, &member, task, "cancel").await?;
    }
    ensure!(
        task_state(&f, &member, &grandchild).await? == "cancelled",
        "grandchild not cancelled"
    );
    try_acquire(&f, &grandchild)
        .await?
        .expect_code("execution_denied")?;
    let coordination =
        context_of(&f, &main).await?.expect_ok()?.data()["snapshot"]["coordination"].clone();
    let settled = coordination
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["request"] == group["request"]))
        .cloned()
        .unwrap_or_default();
    ensure!(
        settled["replies"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()
                && rows
                    .iter()
                    .all(|row| row["status"] == "cancelled" && row["paused"] == 0)),
        "settled replies: {settled}"
    );
    ensure!(
        task_state(&f, &member, &main.id).await? == "running",
        "main state"
    );
    let channel = lead_channel(&f, &[&f.agent, &peers[0]])?;
    let channel_scope = format!("project:{}/channels:{channel}", f.project);
    let private_scope = format!(
        "project:{}/agents:{}/human:{}",
        f.project, peers[0], member.account_id
    );
    for (scope, kind, root, value) in [
        (&channel_scope, "channel", &channel, "SHARED_ROOM_MEMORY"),
        (&private_scope, "agent", &peers[0], "PRIVATE_AGENT_MEMORY"),
    ] {
        let saved = remember(&f, scope, value)?;
        scope_row(
            &f,
            "memories",
            json!([scope, saved]),
            &member.account_id,
            &f.project,
            if kind == "channel" {
                "project"
            } else {
                "owner"
            },
            root,
        )?;
        f.db().execute(
            "UPDATE record_scopes SET root_kind=? WHERE table_name='memories' AND key_json=?",
            [kind, &json!([scope, saved]).to_string()],
        )?;
    }
    f.db().execute_batch("UPDATE memories SET essential=1")?;
    let room_id = admit_for(
        &f,
        &f.agent,
        &member,
        &f.project,
        "channel",
        &channel,
        "Room request",
    )
    .await?;
    let mut room = begin(&f, &room_id, &member).await?;
    ensure!(
        run_tool(
            &f,
            &mut room,
            send,
            message(&[&peers[0], &peers[1]], "Members only", false)
        )
        .await?["status"]
            == 404,
        "non-member recipient"
    );
    let room_send = run_tool(
        &f,
        &mut room,
        send,
        message(&[&peers[0]], "Room child", true),
    )
    .await?;
    let mut room_child = begin(&f, &children(&f, &room_send["request"])?[0], &member).await?;
    let room_snapshot = context_of(&f, &room_child).await?.expect_ok()?.data()["snapshot"].clone();
    ensure!(
        !room_snapshot["tools"].as_array().is_some_and(|tools| tools
            .iter()
            .any(|tool| tool["function"]["name"] == "read_provider_settings")),
        "room child offered provider settings"
    );
    ensure!(
        room_snapshot["memories"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["text"] == "SHARED_ROOM_MEMORY")),
        "room memory: {}",
        room_snapshot["memories"]
    );
    ensure!(
        !room_snapshot.to_string().contains("PRIVATE_AGENT_MEMORY"),
        "private memory in a room"
    );
    stage(&f, &mut room_child, &json!({}), "read_provider_settings")
        .await?
        .run(&f)
        .await?
        .expect_code("execution_denied")?;
    f.db().execute(
        "DELETE FROM channel_members WHERE channel=? AND agent=?",
        [&channel, &peers[0]],
    )?;
    context_of(&f, &room_child)
        .await?
        .expect_code("execution_denied")?;
    let mut bounded = new_task().await?;
    let eight: Vec<&String> = peers[..8].iter().collect();
    for _ in 0..3 {
        ensure!(
            run_tool(
                &f,
                &mut bounded,
                send,
                message(&eight, "Bounded family", false)
            )
            .await?["status"]
                == "sent",
            "family batch"
        );
    }
    ensure!(
        run_tool(
            &f,
            &mut bounded,
            send,
            message(&eight[..7], "Final family slots", false)
        )
        .await?["status"]
            == "sent",
        "final family batch"
    );
    ensure!(
        run_tool(
            &f,
            &mut bounded,
            send,
            message(&[&peers[0]], "Over family bound", false)
        )
        .await?["status"]
            == 409,
        "family bound"
    );
    let mut deep = new_task().await?;
    for peer in &peers[..7] {
        let next = run_tool(&f, &mut deep, send, message(&[peer], "Bounded depth", true)).await?;
        ensure!(next["status"] == "waiting", "depth step: {next}");
        deep = begin(&f, &children(&f, &next["request"])?[0], &member).await?;
    }
    ensure!(
        run_tool(
            &f,
            &mut deep,
            send,
            message(&[&peers[7]], "Over depth bound", false)
        )
        .await?["status"]
            == 409,
        "depth bound"
    );
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=0,revision=revision+1 WHERE account=? AND agent=?",
        [&member.account_id, &peers[3]],
    )?;
    ensure!(
        run_tool(
            &f,
            &mut main,
            send,
            message(&[&peers[3]], "No grant", false)
        )
        .await?["status"]
            == 404,
        "revoked grant"
    );
    let revoked = run_tool(
        &f,
        &mut main,
        send,
        message(&[&peers[4]], "Accepted before revoke", true),
    )
    .await?;
    let revoked_child = children(&f, &revoked["request"])?[0].clone();
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=0,revision=revision+1 WHERE account=? AND agent=?",
        [&member.account_id, &peers[4]],
    )?;
    try_acquire(&f, &revoked_child)
        .await?
        .expect_code("execution_denied")?;
    f.db().execute(
        "DELETE FROM record_scopes WHERE table_name='agent_requests' AND key_json=?",
        [json!([revoked["request"]]).to_string()],
    )?;
    context_of(&f, &main)
        .await?
        .expect_code("record_scope_missing")?;
    Ok(())
}
