//! Canonical transfer to a successor and the canonical RPC boundary.

use super::support::{agent_body, channel_payload, lookup_data, result_content, result_ref, with};
use crate::sb_task_support::{field, prepared};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::digest_command;
use minarbot_testkit::task_bridge::{tool_digest, Actor, TaskFixture};

struct Transfer {
    task: String,
    recipient: String,
    token: String,
    ownership: Value,
    action: String,
    commit: Value,
    mutation: Value,
}

async fn canonical_transfer(f: &TaskFixture) -> Result<Transfer> {
    let recipient = new_id();
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(agent_body(&recipient, "Recipient", f)),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    let channel = new_id();
    f.db().execute(
        "INSERT INTO channels(id,name,instructions,lead) VALUES (?,?,?,?)",
        [
            &channel,
            &"Transfer".to_owned(),
            &"Project work".to_owned(),
            &f.agent,
        ],
    )?;
    for agent in [&f.agent, &recipient] {
        f.db().execute(
            "INSERT INTO channel_members VALUES (?,?)",
            [&channel, agent],
        )?;
    }
    f.db().execute(
        "INSERT INTO record_scopes VALUES ('channels',?,?,?,'project','channel',?)",
        [
            json!([channel]).to_string(),
            f.owner.account_id.clone(),
            f.project.clone(),
            channel.clone(),
        ],
    )?;
    let command = f.command(json!({"payload": channel_payload(&channel, "Research this"),
        "expectedRevisions": {"project": 1, "agent": 1, "homeBinding": 1, "membership": 1, "assignment": 1, "capability": 1, "channel": 1}}));
    f.admit(&f.owner, &command).await?.expect_ok()?;
    let task = command["requestId"].as_str().ok_or("task")?.to_owned();
    let (token, ownership, revision) = f.acquire_task(&task).await?;
    let context = f
        .task_op("context", &task, json!({"requestId": new_id(), "ownership": ownership, "expectedTaskRevision": revision}), &token)
        .await?
        .expect_ok()?;
    let reference = context.data()["snapshotRef"].clone();
    let action = new_id();
    let tool_call = json!({"id": "transfer", "function": {"name": "transfer_task",
        "arguments": json!({"recipient": recipient, "task": "Continue from saved evidence"}).to_string()}});
    let expected = json!(revision.as_i64().unwrap_or(0) + 1);
    let payload_digest = tool_digest(&tool_call, &expected, None);
    let intent = digest_command(&json!([
        task,
        action,
        0,
        ownership,
        payload_digest,
        "canonical",
        reference["snapshotId"],
        reference["digest"],
        null,
        null,
        1,
        null,
        null,
        null
    ]));
    f.prepare(&task, &action, json!({"requestId": new_id(), "sequence": 0, "ownership": ownership, "payloadDigest": payload_digest,
        "actionKind": "canonical", "contextSnapshotId": reference["snapshotId"], "contextDigest": reference["digest"], "grantRevision": 1,
        "expectedTaskRevision": revision, "journalSequence": 1, "intentDigest": intent}), &token)
        .await?
        .expect_ok()?;
    let commit = json!({"requestId": new_id(), "ownership": ownership, "intentDigest": intent, "expectedTaskRevision": revision, "journalSequence": 1});
    let mutation = json!({"toolCall": tool_call, "expectedRevision": expected, "requestId": new_id(), "actionId": action,
        "ownership": ownership, "payloadDigest": payload_digest});
    Ok(Transfer {
        task,
        recipient,
        token,
        ownership,
        action,
        commit,
        mutation,
    })
}

#[tokio::test]
async fn canonical_transfer_commits_one_successor_and_immutable_result_fences_old_executor_and_retries_without_mutation(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let t = canonical_transfer(&f).await?;
    let wrong = with(
        t.mutation.clone(),
        json!({"expectedRevision": 2, "payloadDigest": tool_digest(&t.mutation["toolCall"], &json!(2), None)}),
    );
    f.task_op("context-mutations", &t.task, wrong, &t.token)
        .await?
        .expect_code("action_conflict")?;
    f.commit(&t.task, &t.action, t.commit.clone(), &t.token)
        .await?
        .expect_ok()?;
    let result = f
        .task_op("context-mutations", &t.task, t.mutation.clone(), &t.token)
        .await?
        .expect_ok()?;
    let content = result_content(&result);
    let successor = content["taskId"].as_str().ok_or("successor")?.to_owned();
    ensure!(successor != t.task, "successor reuses the task");
    ensure!(
        content["homeDeviceId"] == f.home.as_str(),
        "home: {content}"
    );
    let original = lookup_data(&f, &f.owner, &t.task).await?;
    ensure!(
        original["state"] == "transferred" && original["currentTaskId"] == successor.as_str(),
        "original: {original}"
    );
    ensure!(
        lookup_data(&f, &f.owner, &successor).await?["agentId"] == t.recipient.as_str(),
        "successor agent"
    );
    let payload: Value = serde_json::from_str(
        field(
            &f,
            "SELECT payload_json FROM tasks WHERE id=?",
            [&successor],
            "payload_json",
        )?
        .as_str()
        .ok_or("payload")?,
    )?;
    ensure!(
        payload["message"]["text"] == "Continue from saved evidence",
        "successor payload: {payload}"
    );
    ensure!(
        f.task_op("context-mutations", &t.task, t.mutation.clone(), &t.token)
            .await?
            .body
            == result.body,
        "transfer receipt"
    );
    ensure!(
        field(
            &f,
            "SELECT count(*) n FROM tasks WHERE logical_turn=?",
            [&t.task],
            "n"
        )? == 2,
        "logical turn tasks"
    );
    ensure!(
        field(
            &f,
            "SELECT count(*) n FROM task_results WHERE action=?",
            [&t.action],
            "n"
        )? == 1,
        "results"
    );
    f.task_op(
        "context-mutations",
        &t.task,
        with(t.mutation.clone(), json!({"actionId": new_id()})),
        &t.token,
    )
    .await?
    .expect_code("payload_conflict")?;
    f.task_op(
        "context-mutations",
        &t.task,
        t.mutation.clone(),
        &"x".repeat(43),
    )
    .await?
    .expect_code("executor_invalid")?;
    let mut stranger = f.principal.clone();
    stranger.device_id = new_id();
    let forged = f
        .request(
            minarbot_testkit::http::Method::POST,
            &format!("/api/tasks/{}/context-mutations", t.task),
            Some(t.mutation.clone()),
            Actor::Device(&stranger),
            Some(&t.token),
            None,
        )
        .await?;
    ensure!(!forged.ok(), "foreign device accepted: {}", forged.body);
    f.task_op(
        "context-mutations",
        &t.task,
        with(t.mutation.clone(), json!({"requestId": new_id()})),
        &t.token,
    )
    .await?
    .expect_code("ownership_conflict")?;
    f.db().execute(
        "UPDATE project_members SET deleted=1 WHERE project=? AND account=?",
        [&f.project, &f.owner.account_id],
    )?;
    f.task_op("context-mutations", &t.task, t.mutation.clone(), &t.token)
        .await?
        .expect_code("execution_denied")?;
    Ok(())
}

#[tokio::test]
async fn canonical_rpc_rejects_changed_input_stale_grants_and_fabricated_results_without_partial_transfer(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let t = canonical_transfer(&f).await?;
    let committed = f
        .commit(&t.task, &t.action, t.commit.clone(), &t.token)
        .await?
        .expect_ok()?;
    let mut changed_call = t.mutation["toolCall"].clone();
    changed_call["function"]["arguments"] =
        json!(json!({"recipient": t.recipient, "task": "Changed"}).to_string());
    f.task_op(
        "context-mutations",
        &t.task,
        with(t.mutation.clone(), json!({"toolCall": changed_call})),
        &t.token,
    )
    .await?
    .expect_code("payload_digest_mismatch")?;
    let digest = tool_digest(&changed_call, &t.mutation["expectedRevision"], None);
    f.task_op(
        "context-mutations",
        &t.task,
        with(
            t.mutation.clone(),
            json!({"toolCall": changed_call, "payloadDigest": digest}),
        ),
        &t.token,
    )
    .await?
    .expect_code("action_conflict")?;
    let content = json!({"text": "Forged"});
    let (digest, reference) = result_ref(&t.task, &t.action, &content);
    f.task_op("reconcile", &t.task, json!({"requestId": new_id(), "actionId": t.action, "ownership": t.ownership,
        "payloadDigest": t.mutation["payloadDigest"], "state": "reported", "effectStatus": "known", "journalSequence": 2,
        "resultContent": content, "resultDigest": digest, "resultRef": reference}), &t.token)
        .await?
        .expect_code("canonical_result_required")?;
    f.edit_agent_rules(&f.owner, &f.project, &f.agent, json!({"requestId": new_id(), "expectedParticipationRevision": 1, "rules": "Changed after commit"}))
        .await?
        .expect_ok()?;
    f.task_op("context-mutations", &t.task, t.mutation.clone(), &t.token)
        .await?
        .expect_code("context_stale")?;
    ensure!(
        lookup_data(&f, &f.owner, &t.task).await?["revision"]
            == committed.receipt()["recordRevision"],
        "task revision moved"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM task_results", [], "n")? == 0,
        "partial result"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM tasks", [], "n")? == 1,
        "partial transfer"
    );
    ensure!(
        field(
            &f,
            "SELECT stopped FROM execution_owners WHERE task=?",
            [&t.task],
            "stopped"
        )? == 0,
        "executor stopped"
    );
    Ok(())
}

#[tokio::test]
async fn canonical_transfer_keeps_channel_only_tool_boundary_for_private_tasks() -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let tool_call = json!({"id": "transfer", "function": {"name": "transfer_task", "arguments": json!({"recipient": new_id(), "task": "Handoff"}).to_string()}});
    let digest = tool_digest(&tool_call, &json!(2), None);
    f.task_op("context-mutations", &p.task, json!({"toolCall": tool_call, "expectedRevision": 2, "requestId": new_id(), "actionId": new_id(),
        "ownership": p.ownership, "payloadDigest": digest}), &p.token)
        .await?
        .expect_code("execution_denied")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM tasks", [], "n")? == 1,
        "private transfer created a task"
    );
    Ok(())
}
