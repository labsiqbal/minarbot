//! Context snapshots: channel members, memory, skills and result bytes.

use super::support::{
    agent_body, commit, read_intent, reconcile, remember, report, result_ref, save_skill,
    scope_row, with,
};
use crate::sb_task_support::{field, prepared};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::{canonical_json, sha256_hex};
use minarbot_testkit::task_bridge::{random_token, TaskFixture};

#[tokio::test]
async fn canonical_channel_context_names_current_visible_members_and_lead_across_edits(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let peer = new_id();
    let channel = new_id();
    let mut body = agent_body(&peer, "Right Hand", &f);
    body["role"] = json!("Personal agent");
    body["instructions"] = json!("Help.");
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(body),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    f.db().execute(
        "INSERT INTO channels(id,name,instructions,lead) VALUES (?,'Owner team','Discuss channel work.',?)",
        [&channel, &peer],
    )?;
    for agent in [&f.agent, &peer] {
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
    let snapshot = |routing: &'static str| {
        let f = &f;
        let peer = peer.clone();
        let channel = channel.clone();
        async move {
            let agent = if routing == "automatic" {
                peer
            } else {
                f.agent.clone()
            };
            let revision = field(
                f,
                "SELECT revision FROM channels WHERE id=?",
                [&channel],
                "revision",
            )?;
            let command = f.command(json!({"agentId": agent,
                "payload": {"v": 1, "kind": "channel", "channelId": channel, "routing": routing,
                    "message": {"text": "Describe this channel.", "files": []}},
                "expectedRevisions": {"project": 1, "agent": 1, "homeBinding": 1, "membership": 1, "assignment": 1,
                    "capability": 1, "channel": revision}}));
            f.admit(&f.owner, &command).await?.expect_ok()?;
            let task = command["requestId"].as_str().ok_or("task")?.to_owned();
            let (token, ownership, revision) = f.acquire_task(&task).await?;
            let context = f
                .task_op("context", &task, json!({"requestId": new_id(), "ownership": ownership, "expectedTaskRevision": revision}), &token)
                .await?
                .expect_ok()?;
            Ok::<_, minarbot_testkit::Error>(
                context.data()["snapshot"]["conversation"]["channel"].clone(),
            )
        }
    };
    let expected = json!({"name": "Owner team", "instructions": "Discuss channel work.",
        "members": ["Agent", "Right Hand - Personal agent"], "lead": "Right Hand - Personal agent"});
    ensure!(
        snapshot("automatic").await? == expected,
        "automatic routing context"
    );
    ensure!(snapshot("assigned").await? == expected, "assigned context");
    f.db().execute(
        "UPDATE channels SET lead=?,revision=revision+1 WHERE id=?",
        [&f.agent, &channel],
    )?;
    let mut lead = expected.clone();
    lead["lead"] = json!("Agent");
    ensure!(snapshot("assigned").await? == lead, "lead change");
    f.db().execute(
        "UPDATE channels SET lead=?,revision=revision+1 WHERE id=?",
        [&peer, &channel],
    )?;
    f.db().execute_batch("CREATE TABLE IF NOT EXISTS agent_visibility(agent TEXT PRIMARY KEY,hidden INTEGER,revision INTEGER)")?;
    f.db()
        .execute("INSERT INTO agent_visibility VALUES (?,1,1)", [&peer])?;
    let mut hidden = expected.clone();
    hidden["members"] = json!(["Agent"]);
    hidden["lead"] = json!("No lead");
    ensure!(snapshot("assigned").await? == hidden, "hidden lead");
    f.db().execute(
        "DELETE FROM channel_members WHERE channel=? AND agent=?",
        [&channel, &peer],
    )?;
    f.db().execute(
        "UPDATE channels SET lead=NULL,revision=revision+1 WHERE id=?",
        [&channel],
    )?;
    ensure!(snapshot("assigned").await? == hidden, "removed member");
    Ok(())
}

#[tokio::test]
async fn context_snapshot_is_immutable_exact_project_scoped_and_requires_current_executor_token(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let c = f.command(json!({}));
    f.admit(&f.owner, &c).await?.expect_ok()?;
    let task = c["requestId"].as_str().ok_or("task")?.to_owned();
    let (token, ownership, revision) = f.acquire_task(&task).await?;
    let command =
        json!({"requestId": new_id(), "ownership": ownership, "expectedTaskRevision": revision});
    let context = f
        .task_op("context", &task, command.clone(), &token)
        .await?
        .expect_ok()?;
    ensure!(
        f.task_op("context", &task, command.clone(), &token)
            .await?
            .expect_ok()?
            .data()
            == context.data(),
        "context receipt"
    );
    let snapshot = &context.data()["snapshot"];
    ensure!(
        snapshot["projectId"] == f.project.as_str(),
        "project: {snapshot}"
    );
    ensure!(
        snapshot["profile"]["instructions"] == "Research",
        "instructions: {snapshot}"
    );
    ensure!(
        context.data()["snapshotRef"]["digest"] == sha256_hex(canonical_json(snapshot)).as_str(),
        "snapshot digest"
    );
    f.task_op(
        "context",
        &task,
        with(command, json!({"requestId": new_id()})),
        &random_token()?,
    )
    .await?
    .expect_code("executor_invalid")?;
    let mutated = f
        .db()
        .execute("UPDATE task_context_snapshots SET snapshot_json='{}'", []);
    ensure!(
        mutated.is_err_and(|error| error.to_string().contains("immutable task context")),
        "snapshot mutable"
    );
    Ok(())
}

#[tokio::test]
async fn context_projects_authorized_memory_pinned_skills_and_byte_free_asset_refs_invalidating_changed_sources(
) -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    let scope = format!(
        "project:{}/agents:{}/human:{}",
        f.project, f.agent, f.owner.account_id
    );
    let memory = remember(&f, &scope, "Project A decision")?;
    f.db().execute(
        "UPDATE memories SET essential=1 WHERE scope=? AND id=?",
        [&scope, &memory],
    )?;
    scope_row(
        &f,
        "memories",
        json!([scope, memory]),
        &f.owner.account_id,
        &f.project,
        "owner",
        &f.agent,
    )?;
    let private_scope = format!("private:{}", f.member.account_id);
    let private_memory = remember(&f, &private_scope, "PRIVATE_OTHER_HUMAN")?;
    f.db().execute(
        "UPDATE memories SET essential=1 WHERE scope=? AND id=?",
        [&private_scope, &private_memory],
    )?;
    scope_row(
        &f,
        "memories",
        json!([private_scope, private_memory]),
        &f.member.account_id,
        &f.project,
        "owner",
        &f.agent,
    )?;
    remember(
        &f,
        &format!("agents:{}", f.agent),
        "UNMAPPED_LEGACY_PRIVATE",
    )?;
    let skill = new_id();
    save_skill(
        &f,
        &skill,
        0,
        "Pinned skill",
        "Reference configuration",
        "Use project rules",
    )?;
    save_skill(
        &f,
        &skill,
        1,
        "Latest skill",
        "Must not substitute",
        "UNINSTALLED_LATEST_VERSION",
    )?;
    f.db().execute("INSERT INTO agent_skills(agent,skill,version,enabled,revision,removed) VALUES (?,?,1,1,7,0)", [&f.agent, &skill])?;
    let raw = b"PRIVATE_ASSET_BYTES";
    let encoded_raw = minarbot_testkit::base64::Engine::encode(
        &minarbot_testkit::base64::engine::general_purpose::STANDARD,
        raw,
    );
    f.db().execute(
        "INSERT INTO skill_files VALUES (?,1,?)",
        [
            skill.clone(),
            json!([{"path": "asset.bin", "content": encoded_raw, "encoding": "base64"}])
                .to_string(),
        ],
    )?;
    for (table, key) in [
        ("skills", json!([skill])),
        ("skill_versions", json!([skill, 1])),
        ("agent_skills", json!([f.agent, skill])),
        ("skill_files", json!([skill, 1])),
    ] {
        scope_row(
            &f,
            table,
            key,
            &f.owner.account_id,
            &f.project,
            "owner",
            &f.agent,
        )?;
    }
    f.db().execute(
        "UPDATE task_actions SET state='not_sent',effect_status='none' WHERE id=?",
        [&p.action],
    )?;
    let context = f
        .task_op(
            "context",
            &p.task,
            json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": 2}),
            &p.token,
        )
        .await?
        .expect_ok()?;
    let snapshot = context.data()["snapshot"].clone();
    ensure!(
        snapshot["memories"][0]["text"] == "Project A decision",
        "memories: {}",
        snapshot["memories"]
    );
    ensure!(
        snapshot["memories"].as_array().map(Vec::len) == Some(1),
        "memory count: {}",
        snapshot["memories"]
    );
    ensure!(
        snapshot["skills"][0]["id"] == skill.as_str(),
        "skill: {}",
        snapshot["skills"]
    );
    ensure!(
        snapshot["skills"][0]["revision"] == 1,
        "pinned revision: {}",
        snapshot["skills"]
    );
    ensure!(
        snapshot["skills"][0]["installationRevision"] == 7,
        "installation revision: {}",
        snapshot["skills"]
    );
    ensure!(
        snapshot["skillAssets"]
            == json!([{"skillId": skill, "skillRevision": 1, "installationRevision": 7, "source": "asset.bin",
            "digest": sha256_hex(raw), "size": raw.len()}]),
        "assets: {}",
        snapshot["skillAssets"]
    );
    ensure!(
        snapshot["tools"] == json!([]),
        "tools: {}",
        snapshot["tools"]
    );
    let encoded = canonical_json(&snapshot);
    for secret in [
        "PRIVATE_OTHER_HUMAN",
        "UNMAPPED_LEGACY_PRIVATE",
        "UNINSTALLED_LATEST_VERSION",
        "PRIVATE_ASSET_BYTES",
        encoded_raw.as_str(),
    ] {
        ensure!(!encoded.contains(secret), "snapshot contains {secret}");
    }
    ensure!(
        context.data()["snapshotRef"]["digest"] == sha256_hex(&encoded).as_str(),
        "snapshot digest"
    );
    f.db().execute(
        "UPDATE memories SET text=?,revision=revision+1 WHERE scope=? AND id=?",
        ["Changed decision", &scope, &memory],
    )?;
    let action = new_id();
    let digest = sha256_hex("next");
    let reference = context.data()["snapshotRef"].clone();
    let prepare = json!({"requestId": new_id(), "sequence": 1, "ownership": p.ownership, "payloadDigest": digest, "actionKind": "read",
        "contextSnapshotId": reference["snapshotId"], "contextDigest": reference["digest"], "grantRevision": 1, "expectedTaskRevision": 2,
        "journalSequence": 2, "intentDigest": read_intent(&p.task, &action, 1, &p.ownership, &digest, &reference)});
    f.prepare(&p.task, &action, prepare.clone(), &p.token)
        .await?
        .expect_code("context_stale")?;
    let next = f
        .task_op(
            "context",
            &p.task,
            json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": 2}),
            &p.token,
        )
        .await?
        .expect_ok()?;
    let next_ref = next.data()["snapshotRef"].clone();
    f.db().execute(
        "UPDATE agent_skills SET enabled=0,revision=revision+1 WHERE agent=? AND skill=?",
        [&f.agent, &skill],
    )?;
    f.prepare(
        &p.task,
        &action,
        with(
            prepare,
            json!({"contextSnapshotId": next_ref["snapshotId"], "contextDigest": next_ref["digest"],
        "intentDigest": read_intent(&p.task, &action, 1, &p.ownership, &digest, &next_ref)}),
        ),
        &p.token,
    )
    .await?
    .expect_code("context_stale")?;
    Ok(())
}

#[tokio::test]
async fn context_counts_projected_result_bytes_once_including_escaped_json_content() -> Result<()> {
    let f = TaskFixture::new(&["transfer_task"], None).await?;
    let p = prepared(&f).await?;
    commit(&f, &p).await?;
    let content = json!({"text": "\\".repeat(2 * 1024 * 1024 + 100_000)});
    let (digest, reference) = result_ref(&p.task, &p.action, &content);
    let reported = reconcile(
        &f,
        &p,
        with(
            report(&p, "acknowledged", "known", 2),
            json!({"resultContent": content, "resultDigest": digest, "resultRef": reference}),
        ),
    )
    .await?
    .expect_ok()?;
    let context = f
        .task_op("context", &p.task, json!({"requestId": new_id(), "ownership": p.ownership, "expectedTaskRevision": reported.receipt()["recordRevision"]}), &p.token)
        .await?
        .expect_ok()?;
    ensure!(
        context.data()["snapshot"]["toolJournal"][0]["result"] == content,
        "journal result"
    );
    ensure!(
        canonical_json(context.data()).len() < 8 * 1024 * 1024,
        "context counted the result twice"
    );
    Ok(())
}
