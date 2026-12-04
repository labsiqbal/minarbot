//! Provider settings, setup restrictions and profile edits.

use super::support::{
    agent_body, begin, channel_payload, forced, insert_channel, insert_thread, lead_channel,
    offered_tools, result_content, run_tool, side_payload, status_of, with,
};
use crate::sb_task_support::{expected_revisions, field, stage, start};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::{canonical_json, digest_command, sha256_hex};
use minarbot_testkit::task_bridge::TaskFixture;

async fn provider_settings(side: bool) -> Result<()> {
    let f = TaskFixture::new(&["read_provider_settings"], None).await?;
    let actor = if side {
        f.member.clone()
    } else {
        f.owner.clone()
    };
    let payload = if side {
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&f.project, &actor.account_id, &f.agent],
        )?;
        side_payload(&insert_thread(&f, &actor.account_id)?, "Read settings")
    } else {
        json!({"v": 1, "kind": "direct", "message": {"text": "Read settings", "files": []}})
    };
    let mut task = start(&f, &actor, Some(payload)).await?;
    let read = run_tool(&f, &mut task, "read_provider_settings", json!({})).await?;
    ensure!(
        read == json!({"revision": 1, "providerAccount": "", "model": "fixture", "backupModel": "", "configured": false}),
        "unbound: {read}"
    );
    let binding = new_id();
    f.db().execute(
        "INSERT INTO provider_bindings VALUES (?,?,?,'openai-compatible','Owner account','PRIVATE_LABEL','ready',1)",
        [&binding, &f.home, &f.owner.account_id],
    )?;
    f.db().execute(
        "UPDATE agent_authority SET provider_binding=? WHERE agent=?",
        [&binding, &f.agent],
    )?;
    let other_home = new_id();
    f.db().execute(
        "INSERT INTO devices SELECT ?,installation,account,signing_public_key,encryption_public_key,signing_thumbprint,encryption_thumbprint,descriptor_json,generation,connection_generation,status,zone,zone_revision,last_seen,capabilities_json,revision FROM devices WHERE id=?",
        [&other_home, &f.home],
    )?;
    let unavailable = json!({"error": "Provider binding is unavailable.", "status": 409});
    f.db().execute(
        "UPDATE provider_bindings SET device=? WHERE id=?",
        [&other_home, &binding],
    )?;
    let read = run_tool(&f, &mut task, "read_provider_settings", json!({})).await?;
    ensure!(read == unavailable, "binding on another home: {read}");
    f.db().execute(
        "UPDATE provider_bindings SET device=? WHERE id=?",
        [&f.home, &binding],
    )?;
    // #87 removed fallback models, so `backupModel` stays empty.
    let expected = json!({"revision": 1, "providerAccount": "Owner account", "model": "fixture", "backupModel": "", "configured": true});
    let read = run_tool(&f, &mut task, "read_provider_settings", json!({})).await?;
    ensure!(read == expected, "bound: {read}");
    for readiness in ["missing", "unreadable", "unavailable", "revoked"] {
        f.db().execute(
            "UPDATE provider_bindings SET readiness=?,revision=revision+1 WHERE id=?",
            [readiness, binding.as_str()],
        )?;
        let mut unready = expected.clone();
        unready["configured"] = json!(false);
        let read = run_tool(&f, &mut task, "read_provider_settings", json!({})).await?;
        ensure!(read == unready, "{readiness}: {read}");
    }
    f.db().execute(
        "UPDATE provider_bindings SET owner_account=? WHERE id=?",
        [&f.foreign.account_id, &binding],
    )?;
    let read = run_tool(&f, &mut task, "read_provider_settings", json!({})).await?;
    ensure!(read == unavailable, "foreign owner binding: {read}");
    f.db().execute(
        "UPDATE provider_bindings SET owner_account=? WHERE id=?",
        [&f.owner.account_id, &binding],
    )?;
    forced(
        &f,
        &task,
        "read_provider_settings",
        &json!({"agentId": new_id()}).to_string(),
    )
    .await?
    .expect_code("unknown_field")?;
    let channel = insert_channel(&f)?;
    let room = start(&f, &f.owner, Some(channel_payload(&channel, "Forced read"))).await?;
    ensure!(
        offered_tools(&f, &room).await? == json!([]),
        "channel tools offered"
    );
    forced(&f, &room, "read_provider_settings", "{}")
        .await?
        .expect_code("execution_denied")?;
    Ok(())
}

#[tokio::test]
async fn canonical_provider_settings_read_binding_metadata_only_in_direct_and_stays_private(
) -> Result<()> {
    provider_settings(false).await
}

#[tokio::test]
async fn canonical_provider_settings_read_binding_metadata_only_in_side_and_stays_private(
) -> Result<()> {
    provider_settings(true).await
}

#[tokio::test]
async fn canonical_setup_restricts_host_actions_and_forced_tools_and_requires_a_complete_profile_edit(
) -> Result<()> {
    let f = TaskFixture::new(&["edit_profile", "ask_user", "read_history"], None).await?;
    let binding = new_id();
    let agent = new_id();
    f.db().execute(
        "INSERT INTO provider_bindings VALUES (?,?,?,'openai-compatible','setup','Setup','ready',1)",
        [&binding, &f.home, &f.owner.account_id],
    )?;
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(with(agent_body(&agent, "Setup", &f), json!({"instructions": "Research", "providerBinding": {"bindingId": binding, "expectedRevision": 1}, "setup": true}))),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    let mut task = begin(&f, &agent, &f.owner).await?;
    let context = f
        .task_op(
            "context",
            &agent,
            json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": 2}),
            &task.token,
        )
        .await?
        .expect_ok()?;
    let reference = context.data()["snapshotRef"].clone();
    for kind in ["read", "compute", "local", "browser"] {
        let action = new_id();
        let digest = sha256_hex("forbidden");
        let intent = digest_command(&json!([
            agent,
            action,
            0,
            task.ownership,
            digest,
            kind,
            reference["snapshotId"],
            reference["digest"],
            null,
            null,
            1,
            null,
            null,
            null
        ]));
        f.prepare(&agent, &action, json!({"requestId": new_id(), "sequence": 0, "ownership": task.ownership, "payloadDigest": digest, "actionKind": kind,
            "contextSnapshotId": reference["snapshotId"], "contextDigest": reference["digest"], "grantRevision": 1, "expectedTaskRevision": 2,
            "journalSequence": 1, "intentDigest": intent}), &task.token)
            .await?
            .expect_code("execution_denied")?;
    }
    forced(&f, &task, "read_history", "{}")
        .await?
        .expect_code("execution_denied")?;
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"revision": 1, "name": "Incomplete"}),
            "edit_profile"
        )
        .await?
            == 400,
        "name-only edit"
    );
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"revision": 1, "instructions": "Incomplete"}),
            "edit_profile"
        )
        .await?
            == 400,
        "instructions-only edit"
    );
    let edited = run_tool(
        &f,
        &mut task,
        "edit_profile",
        json!({"revision": 1, "name": "Research partner", "instructions": "Cite evidence"}),
    )
    .await?;
    ensure!(
        edited
            == json!({"name": "Research partner", "role": "", "instructions": "Cite evidence", "revision": 2}),
        "edit: {edited}"
    );
    Ok(())
}

async fn profile_edit(side: bool) -> Result<()> {
    let f = TaskFixture::new(&["edit_profile"], None).await?;
    let actor = if side {
        f.member.clone()
    } else {
        f.owner.clone()
    };
    let payload = if side {
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&f.project, &actor.account_id, &f.agent],
        )?;
        side_payload(&insert_thread(&f, &actor.account_id)?, "Edit profile")
    } else {
        json!({"v": 1, "kind": "direct", "message": {"text": "Edit profile", "files": []}})
    };
    let mut task = start(&f, &actor, Some(payload)).await?;
    let edit = "edit_profile";
    let first = run_tool(
        &f,
        &mut task,
        edit,
        json!({"revision": 1, "name": "Renamed", "role": " Orchestration agent "}),
    )
    .await?;
    ensure!(
        first
            == json!({"name": "Renamed", "role": "Orchestration agent", "instructions": "Research", "revision": 2}),
        "rename: {first}"
    );
    let stale = run_tool(
        &f,
        &mut task,
        edit,
        json!({"revision": 1, "instructions": "Stale"}),
    )
    .await?;
    ensure!(
        stale
            == json!({"error": "Profile changed. Ask the user for guidance before changing it again.", "status": 409}),
        "stale: {stale}"
    );
    let mut invalid = vec![
        json!({"revision": 2}),
        json!({"revision": 2, "name": ""}),
        json!({"revision": 2, "name": null}),
    ];
    for role in [
        Value::Null,
        json!(42),
        json!("x".repeat(61)),
        json!("bad\nrole"),
        json!("bad\u{85}role"),
        json!("bad\u{2028}role"),
    ] {
        invalid.push(json!({"revision": 2, "role": role}));
    }
    invalid.push(json!({"revision": 2, "name": "x".repeat(81)}));
    for instructions in ["\u{0}".to_owned(), " ".to_owned(), "x".repeat(8001)] {
        invalid.push(json!({"revision": 2, "instructions": instructions}));
    }
    for revision in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(9_007_199_254_740_991_i64),
    ] {
        invalid.push(json!({"revision": revision, "name": "No"}));
    }
    for args in invalid {
        ensure!(
            status_of(&f, &mut task, args.clone(), edit).await? == 400,
            "accepted {args}"
        );
    }
    let updated = run_tool(
        &f,
        &mut task,
        edit,
        json!({"revision": 2, "role": "", "instructions": "  Updated instructions  "}),
    )
    .await?;
    ensure!(
        updated
            == json!({"name": "Renamed", "role": "", "instructions": "Updated instructions", "revision": 3}),
        "update: {updated}"
    );
    f.db().execute_batch("CREATE TRIGGER fail_profile_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'fixture_result_fail'); END;")?;
    let pending = stage(
        &f,
        &mut task,
        &json!({"revision": 3, "name": "Rolled back"}),
        edit,
    )
    .await?;
    pending.run(&f).await?.expect_code("storage_failed")?;
    ensure!(
        field(
            &f,
            "SELECT revision FROM agents WHERE id=?",
            [&f.agent],
            "revision"
        )? == 3,
        "profile kept a failed edit"
    );
    f.db().execute_batch("DROP TRIGGER fail_profile_result")?;
    let recovered = pending.run(&f).await?.expect_ok()?;
    ensure!(
        result_content(&recovered)
            == json!({"name": "Rolled back", "role": "", "instructions": "Updated instructions", "revision": 4}),
        "recovered: {}",
        result_content(&recovered)
    );
    ensure!(
        canonical_json(&pending.run(&f).await?.expect_ok()?.body)
            == canonical_json(&recovered.body),
        "replay changed"
    );
    for name in [
        "agentId",
        "model",
        "providerAccount",
        "permissions",
        "homeDeviceId",
    ] {
        let mut args = json!({"revision": 4, "name": "No"});
        args[name] = json!(new_id());
        forced(&f, &task, edit, &args.to_string())
            .await?
            .expect_code("unknown_field")?;
    }
    let channel = lead_channel(&f, &[&f.agent])?;
    let payload = channel_payload(&channel, "Forced profile edit");
    let command = f.command(json!({"payload": payload, "expectedRevisions": with(expected_revisions(&payload), json!({"agent": 4}))}));
    f.admit(&f.owner, &command).await?.expect_ok()?;
    let room = begin(&f, command["requestId"].as_str().ok_or("task")?, &f.owner).await?;
    ensure!(
        offered_tools(&f, &room).await? == json!([]),
        "channel tools offered"
    );
    forced(
        &f,
        &room,
        edit,
        &json!({"revision": 2, "name": "No"}).to_string(),
    )
    .await?
    .expect_code("execution_denied")?;
    ensure!(
        field(
            &f,
            "SELECT instructions FROM agents WHERE id=?",
            [&f.agent],
            "instructions"
        )? == "Updated instructions",
        "instructions changed"
    );
    Ok(())
}

#[tokio::test]
async fn canonical_profile_edit_in_direct_keeps_atomic_cas_errors_and_channel_privacy() -> Result<()>
{
    profile_edit(false).await
}

#[tokio::test]
async fn canonical_profile_edit_in_side_keeps_atomic_cas_errors_and_channel_privacy() -> Result<()>
{
    profile_edit(true).await
}
