//! Reassigning paused tasks, owner task controls and risk resolution.

use super::support::{agent_body, commit, data, lookup_data, reconcile, report, result_ref, with};
use crate::sb_task_support::{field, one, prepared};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::{digest_command, sha256_hex};
use minarbot_testkit::task_bridge::TaskFixture;

#[tokio::test]
async fn reassign_creates_one_immutable_successor_keeps_original_receipt_and_fences_source_controls(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let recipient = new_id();
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(agent_body(&recipient, "Recipient", &f)),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    let command = f.command(json!({}));
    let accepted = f.admit(&f.owner, &command).await?.expect_ok()?;
    let task = command["requestId"].as_str().ok_or("task")?.to_owned();
    let mut reassign = json!({"requestId": new_id(), "expectedRevision": 1, "operation": "reassign", "recipientAgentId": recipient});
    f.control(&f.owner, &task, reassign.clone())
        .await?
        .expect_code("task_not_paused")?;
    let paused = f
        .control(
            &f.owner,
            &task,
            json!({"requestId": new_id(), "expectedRevision": 1, "operation": "pause"}),
        )
        .await?
        .expect_ok()?;
    reassign["expectedRevision"] = paused.receipt()["recordRevision"].clone();
    let transferred = f
        .control(&f.owner, &task, reassign.clone())
        .await?
        .expect_ok()?;
    let successor = data(&transferred, "taskId")
        .as_str()
        .ok_or("successor")?
        .to_owned();
    ensure!(successor != task, "successor reuses the task id");
    ensure!(
        data(&transferred, "logicalTurnId") == task.as_str(),
        "logical turn: {}",
        transferred.body
    );
    ensure!(
        data(&transferred, "previousTaskId") == task.as_str(),
        "previous task: {}",
        transferred.body
    );
    ensure!(
        data(&transferred, "homeDeviceId") == f.home.as_str(),
        "home: {}",
        transferred.body
    );
    ensure!(
        f.control(&f.owner, &task, reassign.clone())
            .await?
            .expect_ok()?
            .data()
            == transferred.data(),
        "reassign receipt"
    );
    let original = f.lookup(&f.owner, &task).await?.expect_ok()?;
    let next = f.lookup(&f.owner, &successor).await?.expect_ok()?;
    ensure!(
        data(&original, "currentTaskId") == successor.as_str(),
        "current task: {}",
        original.body
    );
    ensure!(
        data(&original, "state") == "transferred",
        "state: {}",
        original.body
    );
    ensure!(
        data(&original, "agentId") == f.agent.as_str(),
        "original agent: {}",
        original.body
    );
    ensure!(
        original.receipt() == accepted.receipt(),
        "original receipt changed"
    );
    ensure!(
        data(&next, "agentId") == recipient.as_str(),
        "successor agent: {}",
        next.body
    );
    ensure!(
        data(&next, "state") == "waiting_device",
        "successor state: {}",
        next.body
    );
    ensure!(
        data(&next, "logicalTurnId") == task.as_str(),
        "successor logical turn: {}",
        next.body
    );
    let mut again = reassign.clone();
    again["requestId"] = json!(new_id());
    f.control(&f.owner, &task, again)
        .await?
        .expect_code("task_transferred")?;
    f.control(
        &f.owner,
        &successor,
        json!({"requestId": new_id(), "expectedRevision": 1, "operation": "pause", "recipientAgentId": recipient}),
    )
    .await?
    .expect_code("recipient_forbidden")?;
    f.control(
        &f.foreign,
        &successor,
        json!({"requestId": new_id(), "expectedRevision": 1, "operation": "pause"}),
    )
    .await?
    .expect_code("resource_not_found")?;
    let immutable = f
        .db()
        .execute("UPDATE tasks SET agent=? WHERE id=?", [&recipient, &task]);
    ensure!(
        immutable
            .as_ref()
            .is_err_and(|error| error.to_string().contains("immutable task admission")),
        "task admission mutable: {immutable:?}"
    );
    ensure!(
        data(&f.admit(&f.owner, &command).await?.expect_ok()?, "taskId") == task.as_str(),
        "admission receipt"
    );
    Ok(())
}

#[tokio::test]
async fn reassign_denies_unresolved_effects_revoked_initiators_and_invalid_successor_provenance_atomically(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let recipient = new_id();
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(agent_body(&recipient, "Recipient", &f)),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    let committed = commit(&f, &p).await?;
    let paused = f
        .control(&f.owner, &p.task, json!({"requestId": new_id(), "expectedRevision": committed.receipt()["recordRevision"], "operation": "pause"}))
        .await?
        .expect_ok()?;
    let mut reassign = json!({"requestId": new_id(), "expectedRevision": paused.receipt()["recordRevision"], "operation": "reassign", "recipientAgentId": recipient});
    f.control(&f.owner, &p.task, reassign.clone())
        .await?
        .expect_code("outcome_unresolved")?;
    ensure!(
        lookup_data(&f, &f.owner, &p.task).await?["currentTaskId"] == p.task.as_str(),
        "unresolved task transferred"
    );
    let content = json!({"text": "Reconciled"});
    let (digest, reference) = result_ref(&p.task, &p.action, &content);
    let mut body = report(&p, "acknowledged", "known", 2);
    body["resultContent"] = content;
    body["resultDigest"] = json!(digest);
    body["resultRef"] = reference;
    let published = reconcile(&f, &p, body).await?.expect_ok()?;
    reassign["expectedRevision"] = published.receipt()["recordRevision"].clone();
    let transferred = f
        .control(&f.owner, &p.task, reassign.clone())
        .await?
        .expect_ok()?;
    let next = transferred.data()["taskId"]
        .as_str()
        .ok_or("successor")?
        .to_owned();
    f.task_op("context", &p.task, json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": reassign["expectedRevision"]}), &p.token)
        .await?
        .expect_code("ownership_conflict")?;
    let original = one(&f, "SELECT * FROM tasks WHERE id=?", [&next])?;
    let unused = f.command(json!({}));
    f.admit(&f.owner, &unused).await?.expect_ok()?;
    let unused_id = unused["requestId"].as_str().ok_or("unused")?.to_owned();
    f.db().execute(
        "UPDATE tasks SET state='transferred' WHERE id=?",
        [&unused_id],
    )?;
    let columns: Vec<String> = original
        .as_object()
        .ok_or("task row")?
        .keys()
        .cloned()
        .collect();
    // Copy the row through JSON so every column keeps its SQLite type.
    let insert = format!(
        "INSERT INTO tasks({}) SELECT {}",
        columns.join(","),
        columns
            .iter()
            .map(|column| format!("json_extract(?1,'$.\"{column}\"')"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut base = original.clone();
    base["id"] = json!(new_id());
    base["logical_turn"] = json!(unused_id);
    base["predecessor_task"] = json!(unused_id);
    let run = |row: &Value| f.db().execute(&insert, [row.to_string()]);
    let mut invalid = base.clone();
    invalid["initiator_account"] = json!(f.member.account_id);
    ensure!(
        run(&invalid).is_err_and(|error| error
            .to_string()
            .contains("invalid task successor provenance")),
        "foreign initiator accepted"
    );
    for key in ["capability_snapshot_json", "capability_digest"] {
        let mut forged = base.clone();
        forged[key] = if key == "capability_snapshot_json" {
            json!("{}")
        } else {
            json!("0".repeat(64))
        };
        ensure!(
            run(&forged).is_err_and(|error| error
                .to_string()
                .contains("invalid task successor provenance")),
            "forged {key} accepted"
        );
    }
    run(&base)?;
    f.db().execute(
        "UPDATE project_members SET deleted=1 WHERE project=? AND account=?",
        [&f.project, &f.owner.account_id],
    )?;
    let mut proof = p.lock_proof.clone();
    proof["lockId"] = json!(new_id());
    f.acquire(json!({"requestId": new_id(), "taskId": next, "previousExecutorGeneration": 0, "executorTokenHash": sha256_hex(&p.token), "lockProof": proof}), &p.token)
        .await?
        .expect_code("execution_denied")?;
    Ok(())
}

#[tokio::test]
async fn task_controls_use_current_scope_and_revisions_keep_cancellation_terminal_and_resolve_no_effects_implicitly(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let pause = json!({"requestId": new_id(), "expectedRevision": p.commit["expectedTaskRevision"], "operation": "pause"});
    let paused = f
        .control(&f.owner, &p.task, pause.clone())
        .await?
        .expect_ok()?;
    ensure!(paused.data()["state"] == "paused", "pause: {}", paused.body);
    ensure!(
        f.control(&f.owner, &p.task, pause.clone())
            .await?
            .expect_ok()?
            .data()
            == paused.data(),
        "pause receipt"
    );
    f.commit(&p.task, &p.action, p.commit.clone(), &p.token)
        .await?
        .expect_code("task_not_runnable")?;
    f.control(
        &f.foreign,
        &p.task,
        with(pause, json!({"requestId": new_id()})),
    )
    .await?
    .expect_code("resource_not_found")?;
    let cancelled = f
        .control(&f.owner, &p.task, json!({"requestId": new_id(), "expectedRevision": paused.receipt()["recordRevision"], "operation": "cancel"}))
        .await?
        .expect_ok()?;
    ensure!(
        cancelled.data()["state"] == "cancelled",
        "cancel: {}",
        cancelled.body
    );
    f.control(&f.owner, &p.task, json!({"requestId": new_id(), "expectedRevision": cancelled.receipt()["recordRevision"], "operation": "resume"}))
        .await?
        .expect_code("task_terminal")?;
    Ok(())
}

#[tokio::test]
async fn owner_risk_resolution_reserves_one_replacement_and_cannot_erase_unknown_original_effect(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let uncertain = reconcile(
        &f,
        &p,
        with(
            report(&p, "uncertain", "unknown", 2),
            json!({"uncertainReason": "Response lost"}),
        ),
    )
    .await?
    .expect_ok()?;
    let decision = json!({"requestId": new_id(), "expectedRevision": uncertain.receipt()["recordRevision"], "operation": "resolve_uncertain",
        "decision": {"kind": "retry_with_risk", "actionId": p.action, "acknowledgement": "effect_may_have_happened", "reason": "Owner checked service"}});
    let resolved = f
        .control(&f.owner, &p.task, decision.clone())
        .await?
        .expect_ok()?;
    ensure!(
        resolved.data()["replacementActionId"] == decision["requestId"],
        "replacement: {}",
        resolved.body
    );
    ensure!(
        f.control(&f.owner, &p.task, decision.clone())
            .await?
            .expect_ok()?
            .data()
            == resolved.data(),
        "resolution receipt"
    );
    f.control(
        &f.owner,
        &p.task,
        with(decision.clone(), json!({"requestId": new_id()})),
    )
    .await?
    .expect_code("resolution_conflict")?;
    ensure!(
        field(
            &f,
            "SELECT state FROM task_actions WHERE id=?",
            [&p.action],
            "state"
        )? == "uncertain",
        "original effect erased"
    );
    let deleted = f.db().execute(
        "DELETE FROM task_action_resolutions WHERE action=?",
        [&p.action],
    );
    ensure!(
        deleted.is_err_and(|error| error.to_string().contains("immutable task resolution")),
        "resolution deletable"
    );
    let acquired = f
        .acquire(json!({"requestId": new_id(), "taskId": p.task, "previousExecutorGeneration": 1, "executorTokenHash": sha256_hex(&p.token),
            "lockProof": with(p.lock_proof.clone(), json!({"lockId": new_id(), "reconciledThrough": 2}))}), &p.token)
        .await?
        .expect_ok()?;
    let ownership = acquired.data()["ownership"].clone();
    let revision = lookup_data(&f, &f.owner, &p.task).await?["revision"].clone();
    let context = f
        .task_op("context", &p.task, json!({"requestId": new_id(), "ownership": ownership, "expectedTaskRevision": revision}), &p.token)
        .await?
        .expect_ok()?;
    let reference = context.data()["snapshotRef"].clone();
    let action = decision["requestId"].as_str().ok_or("action")?.to_owned();
    let payload_digest = sha256_hex("new attempt");
    let intent = digest_command(&json!([
        p.task,
        action,
        1,
        ownership,
        payload_digest,
        "read",
        reference["snapshotId"],
        reference["digest"],
        null,
        null,
        1,
        null,
        null,
        decision["requestId"]
    ]));
    let prepared_action = f
        .prepare(&p.task, &action, json!({"requestId": new_id(), "sequence": 1, "ownership": ownership, "payloadDigest": payload_digest,
            "actionKind": "read", "contextSnapshotId": reference["snapshotId"], "contextDigest": reference["digest"], "grantRevision": 1,
            "expectedTaskRevision": revision, "journalSequence": 3, "resolutionRequestId": decision["requestId"], "intentDigest": intent}), &p.token)
        .await?
        .expect_ok()?;
    ensure!(
        prepared_action.data()["state"] == "prepared",
        "replacement prepare: {}",
        prepared_action.body
    );
    Ok(())
}

#[tokio::test]
async fn late_known_result_rejects_risk_retry_and_historical_accepted_receipt_stays_valid_after_a_later_ack(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    reconcile(
        &f,
        &p,
        with(
            report(&p, "uncertain", "unknown", 2),
            json!({"uncertainReason": "Response lost"}),
        ),
    )
    .await?
    .expect_ok()?;
    let content = json!({"text": "Late known output"});
    let (digest, reference) = result_ref(&p.task, &p.action, &content);
    let body = with(
        report(&p, "reported", "known", 3),
        json!({"resultContent": content, "resultDigest": digest, "resultRef": reference}),
    );
    let accepted = reconcile(&f, &p, body.clone()).await?.expect_ok()?;
    let acknowledged = reconcile(
        &f,
        &p,
        with(
            body,
            json!({"requestId": new_id(), "state": "acknowledged", "journalSequence": 4}),
        ),
    )
    .await?
    .expect_ok()?;
    f.control(&f.owner, &p.task, json!({"requestId": new_id(), "expectedRevision": acknowledged.receipt()["recordRevision"], "operation": "resolve_uncertain",
        "decision": {"kind": "retry_with_risk", "actionId": p.action, "acknowledgement": "effect_may_have_happened", "reason": "Should not replay known output"}}))
        .await?
        .expect_code("resolution_conflict")?;
    let resolved = f
        .control(&f.owner, &p.task, json!({"requestId": new_id(), "expectedRevision": acknowledged.receipt()["recordRevision"], "operation": "resolve_uncertain",
            "decision": {"kind": "known_result", "actionId": p.action, "evidenceRequestId": accepted.receipt()["requestId"], "resultRef": reference}}))
        .await?
        .expect_ok()?;
    ensure!(
        resolved.data()["state"] == "running",
        "resolution: {}",
        resolved.body
    );
    ensure!(
        resolved
            .data()
            .get("replacementActionId")
            .is_none_or(Value::is_null),
        "replacement reserved: {}",
        resolved.body
    );
    Ok(())
}
