//! Disaster recovery batches, owner recovery sessions and recovery proofs.

use super::support::{
    commit, journal_entry_body, lookup_data, now_millis, result_ref, stop_evidence_body, with,
};
use crate::sb_task_support::{field, one, prepared, Prepared};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::sha256_hex;
use minarbot_testkit::task_bridge::TaskFixture;

/// `recoveryEnvelopeBody(generation, requestId, envelope)`.
fn envelope_body(generation: &Value, request: &Value, envelope: &Value) -> Value {
    let entries: Vec<Value> = envelope["entries"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|e| {
                    json!([
                        e["taskId"],
                        e["actionId"],
                        e["sequence"],
                        e["executorGeneration"],
                        e["actionKind"],
                        e["payloadDigest"],
                        e["intentDigest"],
                        e.get("bindingId").cloned().unwrap_or(Value::Null),
                        e.get("bindingRevision").cloned().unwrap_or(Value::Null),
                        e["grantRevision"],
                        e["state"],
                        e["effectStatus"],
                        e.get("resultDigest").cloned().unwrap_or(Value::Null),
                        e.get("resultRef").cloned().unwrap_or(Value::Null),
                        e["journalSequence"],
                        e["signature"]
                    ])
                })
                .collect()
        })
        .unwrap_or_default();
    let stops: Vec<Value> = envelope["stopEvidence"]
        .as_array()
        .map(|stops| {
            stops
                .iter()
                .map(|s| {
                    json!([
                        s["taskId"],
                        s["actionId"],
                        s["journalDigest"],
                        s["signature"]
                    ])
                })
                .collect()
        })
        .unwrap_or_default();
    json!([
        "minarbot-recovery-envelope-v1",
        generation,
        request,
        envelope["sourceAuthority"],
        envelope["sourceDeviceId"],
        envelope["sourceDeviceGeneration"],
        envelope["watermark"],
        entries,
        stops
    ])
}

/// Re-sign every entry and the envelope of a recovery `request` with `key`.
fn resign(f: &TaskFixture, request: &mut Value, key: &minarbot_testkit::task_bridge::SigningKey) {
    let authority = json!(f.principal.authority_generation);
    if let Some(entries) = request["envelope"]["entries"].as_array_mut() {
        for entry in entries {
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("signature");
            }
            let signature = key.sign_json(&journal_entry_body(&authority, &f.home, 1, entry));
            entry["signature"] = json!(signature);
        }
    }
    request["signature"] = json!(key.sign_json(&envelope_body(
        &request["recoveryGeneration"],
        &request["requestId"],
        &request["envelope"]
    )));
}

/// `recoveryEnvelope(f, requestId, generation, resultContent?)`.
fn recovery_request(
    f: &TaskFixture,
    p: &Prepared,
    generation: &Value,
    content: Option<&Value>,
) -> Result<Value> {
    let action = one(f, "SELECT * FROM task_actions WHERE id=?", [&p.action])?;
    let mut entry = json!({"taskId": p.task, "actionId": p.action, "sequence": action["sequence"], "executorGeneration": p.ownership["executorGeneration"],
        "actionKind": action["action_kind"], "payloadDigest": p.payload_digest, "intentDigest": action["intent_digest"], "grantRevision": action["grant_revision"],
        "state": if content.is_some() { "reported" } else { "uncertain" }, "effectStatus": if content.is_some() { "known" } else { "unknown" }, "journalSequence": 2});
    if let Some(content) = content {
        let (digest, reference) = result_ref(&p.task, &p.action, content);
        entry["resultDigest"] = json!(digest);
        entry["resultRef"] = reference;
    }
    let mut request = json!({"requestId": new_id(), "recoveryGeneration": generation, "envelope": {"v": 1, "sourceAuthority": f.principal.authority_generation,
        "sourceDeviceId": f.home, "sourceDeviceGeneration": 1, "watermark": 2, "entries": [entry], "stopEvidence": []}});
    resign(f, &mut request, &f.signing);
    if let Some(content) = content {
        request["resultContent"] = content.clone();
    }
    Ok(request)
}

fn without(mut value: Value, key: &str) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.remove(key);
    }
    value
}

/// Commit the prepared action, revoke the home device and open an owner
/// recovery session; returns `(proof, generation)`.
async fn revoked_session(f: &TaskFixture, p: &Prepared) -> Result<(String, Value)> {
    commit(f, p).await?;
    f.revoke_device(
        &f.owner,
        &f.home,
        json!({"requestId": new_id(), "expectedRevision": 1}),
    )
    .await?
    .expect_ok()?;
    let session = f
        .recovery_session(&f.owner, &p.task, session_command(f))
        .await?
        .expect_ok()?;
    Ok((
        session.data()["session"]
            .as_str()
            .ok_or("session")?
            .to_owned(),
        session.data()["recoveryGeneration"].clone(),
    ))
}

fn session_command(f: &TaskFixture) -> Value {
    json!({"requestId": new_id(), "expectedAuthorityGeneration": f.principal.authority_generation, "sourceDeviceId": f.home, "sourceDeviceGeneration": 1})
}

#[tokio::test]
async fn disaster_mixed_batches_reconcile_known_evidence_and_privately_quarantine_only_unknown_actions_atomically(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    f.db().execute_batch(
        "CREATE TABLE minarbot_backup_authority(generation TEXT,owner_account TEXT)",
    )?;
    f.db().execute(
        "INSERT INTO minarbot_backup_authority VALUES (?,?)",
        [&f.principal.authority_generation, &f.owner.account_id],
    )?;
    f.db().execute(
        "UPDATE authority_state SET generation=?,serving_state='read_only_recovery'",
        [new_id()],
    )?;
    let bootstrap = minarbot_testkit::task_bridge::random_token()?;
    f.db().execute(
        "UPDATE authority_state SET recovery_session_hash=?,recovery_expires_at=?,revision=revision+1 WHERE id=1",
        (sha256_hex(&bootstrap), now_millis()? + 900_000),
    )?;
    let restore = f
        .human(
            minarbot_testkit::http::Method::POST,
            "/api/restore/reconcile",
            Some(json!({"requestId": new_id(), "bootstrap": bootstrap})),
            &f.owner,
        )
        .await?
        .expect_ok()?;
    let proof = restore.data()["session"]
        .as_str()
        .ok_or("restore session")?
        .to_owned();
    let generation = restore.data()["recoveryGeneration"].clone();
    let mut request = recovery_request(&f, &p, &generation, None)?;
    let mut unknown = request["envelope"]["entries"][0].clone();
    unknown["actionId"] = json!(new_id());
    unknown["sequence"] = json!(1);
    unknown["journalSequence"] = json!(3);
    let unknown_id = unknown["actionId"].clone();
    let entries = request["envelope"]["entries"]
        .as_array_mut()
        .ok_or("entries")?;
    entries.push(unknown);
    entries.sort_by(|a, b| a["actionId"].as_str().cmp(&b["actionId"].as_str()));
    request["envelope"]["watermark"] = json!(3);
    let known_index = request["envelope"]["entries"]
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .position(|entry| entry["actionId"] == p.action.as_str())
        })
        .ok_or("known entry")?;
    request["envelope"]["entries"][known_index]["intentDigest"] =
        json!(sha256_hex("wrong known intent"));
    resign(&f, &mut request, &f.signing);
    f.recovery_import(&f.owner, &p.task, request.clone(), &proof)
        .await?
        .expect_code("recovery_provenance_invalid")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM recovery_quarantine", [], "n")? == 0,
        "quarantine kept a rejected batch"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM recovery_imports", [], "n")? == 0,
        "import kept a rejected batch"
    );
    request["envelope"]["entries"][known_index]["intentDigest"] = p.commit["intentDigest"].clone();
    resign(&f, &mut request, &f.signing);
    let result = f
        .recovery_import(&f.owner, &p.task, request.clone(), &proof)
        .await?
        .expect_ok()?;
    ensure!(
        result.data()["importedActionIds"] == json!([p.action]),
        "imported: {}",
        result.body
    );
    ensure!(
        result.data()["quarantinedActionIds"] == json!([unknown_id]),
        "quarantined: {}",
        result.body
    );
    ensure!(
        result.receipt().get("projectId").is_none(),
        "receipt names the project: {}",
        result.body
    );
    ensure!(
        f.recovery_import(&f.owner, &p.task, request.clone(), &proof)
            .await?
            .body
            == result.body,
        "import replay"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM task_actions", [], "n")? == 1,
        "quarantined action published"
    );
    let saved = one(&f, "SELECT * FROM recovery_quarantine", [])?;
    ensure!(
        saved["owner_account"] == f.owner.account_id.as_str(),
        "quarantine owner: {saved}"
    );
    let envelope: Value =
        serde_json::from_str(saved["envelope_json"].as_str().ok_or("envelope_json")?)?;
    ensure!(envelope == request, "quarantined envelope: {envelope}");
    let previous = result.receipt()["requestId"].clone();
    request["requestId"] = json!(new_id());
    resign(&f, &mut request, &f.signing);
    f.recovery_import(&f.owner, &p.task, request, &proof)
        .await?
        .expect_code("recovery_conflict")?;
    ensure!(
        field(&f, "SELECT receipt_id FROM task_reports", [], "receipt_id")? == previous,
        "report receipt replaced"
    );
    Ok(())
}

#[tokio::test]
async fn owner_recovery_session_is_scoped_nonsecret_on_retry_rotates_and_requires_revoked_original_source(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let command = session_command(&f);
    f.recovery_session(&f.owner, &p.task, command.clone())
        .await?
        .expect_code("recovery_source_current")?;
    f.revoke_device(
        &f.owner,
        &f.home,
        json!({"requestId": new_id(), "expectedRevision": 1}),
    )
    .await?
    .expect_ok()?;
    f.recovery_session(&f.member, &p.task, command.clone())
        .await?
        .expect_code("owner_required")?;
    let first = f
        .recovery_session(&f.owner, &p.task, command.clone())
        .await?
        .expect_ok()?;
    let session = first.data()["session"]
        .as_str()
        .ok_or("session")?
        .to_owned();
    ensure!(
        session.len() == 43
            && session
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        "session format"
    );
    let retry = f
        .recovery_session(&f.owner, &p.task, command.clone())
        .await?
        .expect_ok()?;
    ensure!(
        retry.data().get("session").is_none_or(Value::is_null),
        "retry repeated the session"
    );
    ensure!(
        retry.data()["recoveryGeneration"] == first.data()["recoveryGeneration"],
        "retry generation"
    );
    ensure!(
        !f.db()
            .rows("SELECT * FROM receipts", [])?
            .iter()
            .any(|row| row.to_string().contains(&session)),
        "session saved in a receipt"
    );
    let next = f
        .recovery_session(
            &f.owner,
            &p.task,
            with(command, json!({"requestId": new_id()})),
        )
        .await?
        .expect_ok()?;
    ensure!(
        next.data()["recoveryGeneration"] != first.data()["recoveryGeneration"],
        "session not rotated"
    );
    ensure!(
        field(
            &f,
            "SELECT revoked FROM recovery_evidence_sessions WHERE id_hash=?",
            [sha256_hex(&session)],
            "revoked"
        )? == 1,
        "old session open"
    );
    ensure!(
        field(
            &f,
            "SELECT serving_state FROM authority_state",
            [],
            "serving_state"
        )? == "active",
        "serving state"
    );
    Ok(())
}

#[tokio::test]
async fn revoked_source_recovery_retains_signed_evidence_then_publishes_exact_content_without_granting_execution(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let (proof, generation) = revoked_session(&f, &p).await?;
    let content = json!({"text": "Recovered original result"});
    let metadata = without(
        recovery_request(&f, &p, &generation, Some(&content))?,
        "resultContent",
    );
    let imported = f
        .recovery_import(&f.owner, &p.task, metadata.clone(), &proof)
        .await?
        .expect_ok()?;
    ensure!(
        imported.data()["state"] == "result_missing",
        "state: {}",
        imported.body
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM task_results", [], "n")? == 0,
        "result without content"
    );
    ensure!(
        f.recovery_import(&f.owner, &p.task, metadata.clone(), &proof)
            .await?
            .body
            == imported.body,
        "import replay"
    );
    let zero = minarbot_testkit::base64::Engine::encode(
        &minarbot_testkit::base64::engine::general_purpose::URL_SAFE_NO_PAD,
        [0_u8; 64],
    );
    f.recovery_import(
        &f.owner,
        &p.task,
        with(metadata.clone(), json!({"signature": zero})),
        &proof,
    )
    .await?
    .expect_code("recovery_signature_invalid")?;
    let result_request = recovery_request(&f, &p, &generation, Some(&content))?;
    let published = f
        .recovery_results(&f.owner, &p.task, result_request.clone(), &proof)
        .await?
        .expect_ok()?;
    ensure!(
        f.recovery_results(&f.owner, &p.task, result_request, &proof)
            .await?
            .body
            == published.body,
        "publish replay"
    );
    ensure!(
        lookup_data(&f, &f.owner, &p.task).await?["results"][0]["content"] == content,
        "published content"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM task_results", [], "n")? == 1,
        "result count"
    );
    ensure!(
        field(
            &f,
            "SELECT status FROM devices WHERE id=?",
            [&f.home],
            "status"
        )? == "revoked",
        "device status"
    );
    ensure!(
        field(
            &f,
            "SELECT executor_generation FROM execution_owners WHERE task=?",
            [&p.task],
            "executor_generation"
        )? == 1,
        "executor generation"
    );
    ensure!(
        !f.acquire(json!({"requestId": new_id()}), &p.token)
            .await?
            .ok(),
        "revoked source acquired"
    );
    f.recovery_import(
        &f.owner,
        &p.task,
        with(metadata, json!({"requestId": new_id()})),
        &proof,
    )
    .await?
    .expect_code("recovery_signature_invalid")?;
    Ok(())
}

#[tokio::test]
async fn recovery_rejects_replacement_keys_expired_proof_changed_content_and_non_advancing_watermarks_atomically(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let (proof, generation) = revoked_session(&f, &p).await?;
    let content = json!({"text": "Signed result"});
    let request = recovery_request(&f, &p, &generation, Some(&content))?;
    let other = minarbot_testkit::task_bridge::SigningKey::generate()?;
    f.db().execute(
        "UPDATE devices SET signing_public_key=? WHERE id=?",
        [other.public(), f.home.clone()],
    )?;
    let mut substituted = request.clone();
    resign(&f, &mut substituted, &other);
    f.recovery_results(&f.owner, &p.task, substituted, &proof)
        .await?
        .expect_code("recovery_signature_invalid")?;
    f.recovery_results(
        &f.owner,
        &p.task,
        with(
            request.clone(),
            json!({"resultContent": {"text": "Altered"}}),
        ),
        &proof,
    )
    .await?
    .expect_code("result_digest_mismatch")?;
    let mut unknown = request.clone();
    let action = json!(new_id());
    unknown["envelope"]["entries"][0]["actionId"] = action.clone();
    unknown["envelope"]["entries"][0]["resultRef"]["actionId"] = action;
    resign(&f, &mut unknown, &f.signing);
    f.recovery_results(&f.owner, &p.task, unknown, &proof)
        .await?
        .expect_code("recovery_provenance_invalid")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM recovery_imports", [], "n")? == 0,
        "rejected import saved"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM task_results", [], "n")? == 0,
        "rejected result saved"
    );
    let result = f
        .recovery_results(&f.owner, &p.task, request.clone(), &proof)
        .await?
        .expect_ok()?;
    let repeat = without(
        recovery_request(&f, &p, &generation, Some(&content))?,
        "resultContent",
    );
    f.recovery_import(&f.owner, &p.task, repeat, &proof)
        .await?
        .expect_code("recovery_conflict")?;
    let mut changed = recovery_request(
        &f,
        &p,
        &generation,
        Some(&json!({"text": "Different signed result"})),
    )?;
    changed["envelope"]["watermark"] = json!(3);
    changed["envelope"]["entries"][0]["journalSequence"] = json!(3);
    resign(&f, &mut changed, &f.signing);
    f.recovery_results(&f.owner, &p.task, changed, &proof)
        .await?
        .expect_code("recovery_conflict")?;
    f.db().execute(
        "UPDATE recovery_evidence_sessions SET expires_at=0 WHERE id_hash=?",
        [sha256_hex(&proof)],
    )?;
    f.recovery_results(&f.owner, &p.task, request.clone(), &proof)
        .await?
        .expect_code("recovery_session_invalid")?;
    f.db().execute(
        "UPDATE recovery_evidence_sessions SET expires_at=? WHERE id_hash=?",
        (now_millis()? + 60_000, sha256_hex(&proof)),
    )?;
    f.db()
        .execute("UPDATE authority_state SET generation=?", [new_id()])?;
    f.recovery_results(&f.owner, &p.task, request, &proof)
        .await?
        .expect_code("recovery_session_invalid")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM recovery_imports", [], "n")? == 1,
        "import count"
    );
    ensure!(
        field(&f, "SELECT receipt_id FROM task_reports", [], "receipt_id")?
            == result.receipt()["requestId"],
        "report receipt"
    );
    Ok(())
}

#[tokio::test]
async fn recovery_stop_proof_preserves_original_journal_signature_and_rejects_altered_runner_evidence(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let (proof, generation) = revoked_session(&f, &p).await?;
    let authority = json!(f.principal.authority_generation);
    let entry = json!({"taskId": p.task, "actionId": p.action, "sequence": 0, "executorGeneration": 1, "actionKind": "read", "payloadDigest": p.payload_digest,
        "intentDigest": p.commit["intentDigest"], "grantRevision": 1, "state": "not_sent", "effectStatus": "none", "journalSequence": 2});
    let body = journal_entry_body(&authority, &f.home, 1, &entry);
    let signed = with(entry, json!({"signature": f.signing.sign_json(&body)}));
    let mut stop = json!({"v": 1, "sourceAuthority": authority, "taskId": p.task, "actionId": p.action, "sourceDeviceId": f.home, "sourceDeviceGeneration": 1,
        "executorGeneration": 1, "bootId": p.lock_proof["bootId"], "processId": p.lock_proof["processId"], "processStart": p.lock_proof["processStart"],
        "lockId": p.lock_proof["lockId"], "observationBootId": p.lock_proof["bootId"], "observation": "process_exited", "children": [],
        "observedAt": now_millis()?, "journalDigest": sha256_hex(body.to_string())});
    stop["signature"] = json!(f.signing.sign_json(&stop_evidence_body(&stop)));
    let envelope = json!({"v": 1, "sourceAuthority": authority, "sourceDeviceId": f.home, "sourceDeviceGeneration": 1, "watermark": 2,
        "entries": [signed], "stopEvidence": [stop]});
    let request_id = json!(new_id());
    let request = json!({"requestId": request_id, "recoveryGeneration": generation, "envelope": envelope,
        "signature": f.signing.sign_json(&envelope_body(&generation, &request_id, &envelope))});
    let mut altered = request.clone();
    altered["envelope"]["stopEvidence"][0]["processStart"] = json!("1000");
    f.recovery_import(&f.owner, &p.task, altered, &proof)
        .await?
        .expect_code("recovery_signature_invalid")?;
    let result = f
        .recovery_import(&f.owner, &p.task, request.clone(), &proof)
        .await?
        .expect_ok()?;
    ensure!(
        field(
            &f,
            "SELECT state FROM task_actions WHERE id=?",
            [&p.action],
            "state"
        )? == "not_sent",
        "action state"
    );
    let saved: Value = serde_json::from_str(
        field(
            &f,
            "SELECT envelope_json FROM recovery_imports",
            [],
            "envelope_json",
        )?
        .as_str()
        .ok_or("envelope_json")?,
    )?;
    ensure!(
        saved["entries"][0]["signature"] == signed["signature"],
        "journal signature replaced"
    );
    ensure!(
        f.recovery_import(&f.owner, &p.task, request, &proof)
            .await?
            .body
            == result.body,
        "import replay"
    );
    Ok(())
}

#[tokio::test]
async fn late_content_completes_a_saved_recovery_batch_without_lowering_newer_evidence_watermark(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let (proof, generation) = revoked_session(&f, &p).await?;
    let content = json!({"text": "Late content"});
    let old = without(
        recovery_request(&f, &p, &generation, Some(&content))?,
        "resultContent",
    );
    f.recovery_import(&f.owner, &p.task, old, &proof)
        .await?
        .expect_ok()?;
    let mut newer = without(
        recovery_request(&f, &p, &generation, Some(&content))?,
        "resultContent",
    );
    newer["envelope"]["watermark"] = json!(3);
    newer["envelope"]["entries"][0]["journalSequence"] = json!(3);
    resign(&f, &mut newer, &f.signing);
    f.recovery_import(&f.owner, &p.task, newer, &proof)
        .await?
        .expect_ok()?;
    let late = recovery_request(&f, &p, &generation, Some(&content))?;
    let published = f
        .recovery_results(&f.owner, &p.task, late, &proof)
        .await?
        .expect_ok()?;
    ensure!(
        published.receipt()["recordId"] == p.action.as_str(),
        "receipt record: {}",
        published.body
    );
    ensure!(
        field(
            &f,
            "SELECT journal_sequence FROM task_reports",
            [],
            "journal_sequence"
        )? == 3,
        "report journal sequence"
    );
    let payload: Value = serde_json::from_str(
        field(
            &f,
            "SELECT payload_json FROM task_reports",
            [],
            "payload_json",
        )?
        .as_str()
        .ok_or("payload_json")?,
    )?;
    ensure!(payload["journalSequence"] == 3, "report payload: {payload}");
    ensure!(
        field(&f, "SELECT max(watermark) n FROM recovery_imports", [], "n")? == 3,
        "watermark lowered"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM recovery_imports", [], "n")? == 2,
        "import count"
    );
    ensure!(
        lookup_data(&f, &f.owner, &p.task).await?["results"][0]["content"] == content,
        "published content"
    );
    Ok(())
}
