//! Committed results, delivery reports and the evidence that reconciles them.

use super::support::{
    commit, journal_entry_body, lookup_data, now_millis, reconcile, report, result_ref,
    stop_evidence_body, with,
};
use crate::sb_task_support::prepared;
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::sha256_hex;
use minarbot_testkit::task_bridge::TaskFixture;

#[tokio::test]
async fn committed_result_survives_lost_ack_revocation_and_offline_history_without_granting_dispatch(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let content = json!({"text": "Saved answer"});
    let (digest, reference) = result_ref(&p.task, &p.action, &content);
    let mut body = report(&p, "acknowledged", "known", 2);
    body["resultDigest"] = json!(digest);
    body["resultRef"] = reference;
    body["resultContent"] = content.clone();
    f.db().execute(
        "UPDATE project_members SET deleted=1 WHERE project=? AND account=?",
        [&f.project, &f.owner.account_id],
    )?;
    let saved = reconcile(&f, &p, body.clone()).await?.expect_ok()?;
    ensure!(
        saved.data()["actionState"] == "acknowledged",
        "action state: {}",
        saved.body
    );
    ensure!(
        saved.data()["dispatchable"] == false,
        "dispatchable: {}",
        saved.body
    );
    ensure!(
        reconcile(&f, &p, body.clone()).await?.body == saved.body,
        "reconcile receipt"
    );
    let mut changed = body.clone();
    changed["resultContent"] = json!({"text": "Changed"});
    reconcile(&f, &p, changed)
        .await?
        .expect_code("result_digest_mismatch")?;
    f.lookup(&f.owner, &p.task)
        .await?
        .expect_code("resource_not_found")?;
    f.db().execute(
        "UPDATE project_members SET deleted=0 WHERE project=? AND account=?",
        [&f.project, &f.owner.account_id],
    )?;
    let detail = lookup_data(&f, &f.owner, &p.task).await?;
    ensure!(
        detail["results"][0]["content"] == content,
        "result: {detail}"
    );
    let context = f
        .task_op("context", &p.task, json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": saved.receipt()["recordRevision"]}), &p.token)
        .await?
        .expect_ok()?;
    ensure!(
        context.data()["snapshot"]["toolJournal"]
            .as_array()
            .map(Vec::len)
            == Some(1),
        "tool journal: {}",
        context.body
    );
    Ok(())
}

#[tokio::test]
async fn not_sent_and_uncertain_reports_require_verifiable_evidence_and_cannot_resurrect_cancelled_work(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let base = report(&p, "not_sent", "none", 2);
    reconcile(&f, &p, base.clone())
        .await?
        .expect_code("stop_evidence_required")?;
    reconcile(
        &f,
        &p,
        with(
            base.clone(),
            json!({"noMarkerEvidence": {}, "stopEvidence": {}}),
        ),
    )
    .await?
    .expect_code("invalid_stop_evidence")?;
    reconcile(
        &f,
        &p,
        with(
            base.clone(),
            json!({"state": "uncertain", "effectStatus": "unknown"}),
        ),
    )
    .await?
    .expect_code("uncertain_reason_required")?;
    f.db().execute(
        "UPDATE tasks SET state='cancelled',revision=revision+1 WHERE id=?",
        [&p.task],
    )?;
    let saved = reconcile(&f, &p, with(base, json!({"state": "uncertain", "effectStatus": "unknown", "uncertainReason": "Provider response lost"})))
        .await?
        .expect_ok()?;
    ensure!(
        saved.data()["taskState"] == "cancelled",
        "task state: {}",
        saved.body
    );
    ensure!(
        saved.data()["actionState"] == "uncertain",
        "action state: {}",
        saved.body
    );
    Ok(())
}

#[tokio::test]
async fn signed_no_marker_evidence_reconciles_original_owner_before_acquire_and_altered_proofs_fail_closed(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let entry = json!({"taskId": p.task, "actionId": p.action, "sequence": 0, "executorGeneration": 1, "actionKind": "read",
        "payloadDigest": p.payload_digest, "intentDigest": p.commit["intentDigest"], "grantRevision": 1, "state": "not_sent",
        "effectStatus": "none", "journalSequence": 2});
    let entry_bytes =
        journal_entry_body(&p.ownership["authorityGeneration"], &f.home, 1, &entry).to_string();
    let no_marker = json!({"entry": entry, "signature": f.signing.sign(entry_bytes.as_bytes())});
    let stop = json!({"v": 1, "sourceAuthority": p.ownership["authorityGeneration"], "taskId": p.task, "actionId": p.action,
        "sourceDeviceId": f.home, "sourceDeviceGeneration": 1, "executorGeneration": 1, "bootId": p.lock_proof["bootId"],
        "processId": p.lock_proof["processId"], "processStart": p.lock_proof["processStart"], "lockId": p.lock_proof["lockId"],
        "observationBootId": p.lock_proof["bootId"], "observation": "process_exited", "children": [], "observedAt": now_millis()?,
        "journalDigest": sha256_hex(&entry_bytes)});
    let stop_evidence = with(
        stop.clone(),
        json!({"signature": f.signing.sign_json(&stop_evidence_body(&stop))}),
    );
    let body = with(
        report(&p, "not_sent", "none", 2),
        json!({"noMarkerEvidence": no_marker, "stopEvidence": stop_evidence}),
    );
    reconcile(
        &f,
        &p,
        with(
            body.clone(),
            json!({"stopEvidence": with(stop_evidence.clone(), json!({"processStart": "1000"}))}),
        ),
    )
    .await?
    .expect_code("stop_evidence_invalid")?;
    let altered = with(
        no_marker.clone(),
        json!({"entry": with(entry.clone(), json!({"intentDigest": "0".repeat(64)}))}),
    );
    reconcile(
        &f,
        &p,
        with(body.clone(), json!({"noMarkerEvidence": altered})),
    )
    .await?
    .expect_code("stop_evidence_invalid")?;
    let accepted = reconcile(&f, &p, body.clone()).await?.expect_ok()?;
    ensure!(
        accepted.data()["actionState"] == "not_sent",
        "action state: {}",
        accepted.body
    );
    ensure!(
        reconcile(&f, &p, body.clone()).await?.body == accepted.body,
        "evidence receipt"
    );
    reconcile(&f, &p, with(body, json!({"stopEvidence": with(stop_evidence, json!({"observedAt": now_millis()? + 1_000_000}))})))
        .await?
        .expect_code("payload_conflict")?;
    let acquire = json!({"requestId": new_id(), "taskId": p.task, "previousExecutorGeneration": 1, "executorTokenHash": sha256_hex(&p.token),
        "lockProof": with(p.lock_proof.clone(), json!({"lockId": new_id(), "reconciledThrough": 3}))});
    f.acquire(acquire.clone(), &p.token)
        .await?
        .expect_code("ownership_conflict")?;
    let mut next = acquire.clone();
    next["lockProof"]["reconciledThrough"] = json!(2);
    let next = f.acquire(next, &p.token).await?.expect_ok()?;
    ensure!(
        next.data()["ownership"]["executorGeneration"] == 2,
        "generation: {}",
        next.body
    );
    f.task_op("context", &p.task, json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": next.receipt()["recordRevision"]}), &p.token)
        .await?
        .expect_code("ownership_conflict")?;
    Ok(())
}

#[tokio::test]
async fn progress_reports_advance_monotonically_immutable_result_publishes_once_and_prepare_sees_changed_context(
) -> Result<()> {
    {
        let f = TaskFixture::new(&["transfer_task"], None).await?;
        let p = prepared(&f).await?;
        f.edit_agent_rules(&f.owner, &f.project, &f.agent, json!({"requestId": new_id(), "expectedParticipationRevision": 1, "rules": "New rules"}))
            .await?
            .expect_ok()?;
        f.commit(&p.task, &p.action, p.commit.clone(), &p.token)
            .await?
            .expect_code("context_stale")?;
    }
    let g = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&g).await?;
    commit(&g, &p).await?;
    let progress = report(&p, "in_flight", "unknown", 2);
    let saved = reconcile(&g, &p, progress.clone()).await?.expect_ok()?;
    ensure!(
        saved.data()["actionState"] == "in_flight",
        "progress: {}",
        saved.body
    );
    let content = json!({"text": "Done"});
    let (digest, reference) = result_ref(&p.task, &p.action, &content);
    let published_body = with(
        progress.clone(),
        json!({"requestId": new_id(), "state": "reported", "effectStatus": "known",
        "journalSequence": 3, "resultContent": content, "resultDigest": digest, "resultRef": reference}),
    );
    let published = reconcile(&g, &p, published_body.clone())
        .await?
        .expect_ok()?;
    ensure!(
        reconcile(&g, &p, progress.clone()).await?.body == saved.body,
        "progress receipt"
    );
    ensure!(
        reconcile(&g, &p, published_body.clone()).await?.body == published.body,
        "result receipt"
    );
    let acknowledged = reconcile(
        &g,
        &p,
        with(
            published_body.clone(),
            json!({"requestId": new_id(), "state": "acknowledged", "journalSequence": 4}),
        ),
    )
    .await?
    .expect_ok()?;
    ensure!(
        acknowledged.data()["actionState"] == "acknowledged",
        "ack: {}",
        acknowledged.body
    );
    reconcile(
        &g,
        &p,
        with(
            published_body,
            json!({"requestId": new_id(), "journalSequence": 5}),
        ),
    )
    .await?
    .expect_code("action_conflict")?;
    reconcile(
        &g,
        &p,
        with(
            progress,
            json!({"requestId": new_id(), "journalSequence": 5}),
        ),
    )
    .await?
    .expect_code("payload_conflict")?;
    Ok(())
}
