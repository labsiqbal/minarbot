//! Turn waits, wait maintenance and their closing after restore.

use super::support::{count, now_millis};
use crate::sb_task_support::{
    canonical_snapshot, field, one, ready_result, stage, start, stored_provision,
};
use minarbot_testkit::prelude::*;
use minarbot_testkit::task_bridge::TaskFixture;

#[tokio::test]
async fn canonical_turn_wait_reserves_one_deadline_and_activates_only_after_matching_home_secret_result(
) -> Result<()> {
    let f = TaskFixture::new(&["wait_for_event"], None).await?;
    let mut task = start(&f, &f.owner, None).await?;
    let rpc = stage(
        &f,
        &mut task,
        &json!({"event": "ready", "timeoutSeconds": 60}),
        "wait_for_event",
    )
    .await?;
    rpc.run(&f).await?.expect_code("device_offline")?;
    let row = one(&f, "SELECT * FROM wait_provisions", [])?;
    ensure!(row["state"] == "pending", "provision: {row}");
    let provision = stored_provision(&row["request_json"])?;
    ensure!(
        provision["provisionId"] == rpc.request["requestId"],
        "provision id: {provision}"
    );
    ensure!(provision["target"]["kind"] == "turn", "target: {provision}");
    ensure!(
        count(&f, "SELECT count(*) n FROM turn_waits")? == 0,
        "wait activated early"
    );
    rpc.run(&f).await?.expect_code("device_offline")?;
    ensure!(
        field(&f, "SELECT deadline FROM wait_provisions", [], "deadline")? == row["deadline"],
        "deadline moved"
    );
    let result = ready_result(&provision);
    let mut mismatched = result.clone();
    mismatched["secretRef"] = json!("mismatched reference");
    f.wait_secret_result(mismatched)
        .await?
        .expect_code("wait_invalid")?;
    ensure!(
        count(&f, "SELECT count(*) n FROM turn_waits")? == 0,
        "mismatched result activated"
    );
    let ack = f.wait_secret_result(result.clone()).await?.expect_ok()?;
    ensure!(ack.data()["state"] == "activated", "ack: {}", ack.body);
    ensure!(
        count(&f, "SELECT count(*) n FROM turn_waits")? == 1,
        "wait not activated"
    );
    let original = rpc.run(&f).await?.expect_ok()?;
    ensure!(
        original.data()["resultContent"]["status"] == "waiting",
        "wait result: {}",
        original.body
    );
    ensure!(
        original.data()["resultContent"]["id"] == provision["waitKey"],
        "wait id: {}",
        original.body
    );
    ensure!(
        f.wait_secret_result(result.clone()).await?.body == ack.body,
        "ack receipt"
    );
    let mut failed = result.clone();
    failed["state"] = json!("failed");
    if let Some(fields) = failed.as_object_mut() {
        fields.remove("secretRef");
    }
    failed["errorCode"] = json!("wait_expired");
    f.wait_secret_result(failed)
        .await?
        .expect_code("payload_conflict")?;
    f.task_op(
        "context",
        &task.id,
        json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": original.receipt()["recordRevision"]}),
        &task.token,
    )
    .await?
    .expect_code("event_pending")?;
    let columns = f.db().rows("PRAGMA table_info(turn_waits)", [])?;
    ensure!(
        !columns.iter().any(|column| column["name"] == "secret"),
        "turn_waits stores the secret"
    );
    Ok(())
}

#[tokio::test]
async fn pending_turn_wait_closes_after_cancellation_stale_target_or_failed_keyring_result_and_rolls_back_failed_activation(
) -> Result<()> {
    for outcome in ["cancel", "pause", "capability", "keyring", "rollback"] {
        let f = TaskFixture::new(&["wait_for_event"], None).await?;
        let mut task = start(&f, &f.owner, None).await?;
        let rpc = stage(
            &f,
            &mut task,
            &json!({"event": "ready", "timeoutSeconds": 60}),
            "wait_for_event",
        )
        .await?;
        rpc.run(&f).await?.expect_code("device_offline")?;
        let provision = stored_provision(&field(
            &f,
            "SELECT request_json FROM wait_provisions",
            [],
            "request_json",
        )?)?;
        if outcome == "cancel" || outcome == "pause" {
            f.control(&f.owner, &task.id, json!({"requestId": new_id(), "expectedRevision": rpc.request["expectedRevision"], "operation": outcome}))
                .await?
                .expect_ok()?;
        }
        if outcome == "capability" {
            f.db()
                .execute("UPDATE agent_projects SET revision=revision+1", [])?;
        }
        let mut result = ready_result(&provision);
        if outcome == "keyring" {
            if let Some(fields) = result.as_object_mut() {
                fields.remove("secretRef");
            }
            result["state"] = json!("failed");
            result["errorCode"] = json!("keystore_unavailable");
        }
        if outcome == "rollback" {
            f.db().execute_batch("CREATE TRIGGER fail_wait_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'fixture wait result failure'); END")?;
            f.wait_secret_result(result.clone())
                .await?
                .expect_code("storage_failed")?;
            ensure!(
                count(&f, "SELECT count(*) n FROM turn_waits")? == 0,
                "rollback kept a wait"
            );
            ensure!(
                field(&f, "SELECT state FROM wait_provisions", [], "state")? == "pending",
                "rollback closed the provision"
            );
            f.db().execute_batch("DROP TRIGGER fail_wait_result")?;
        }
        let ack = f.wait_secret_result(result.clone()).await?.expect_ok()?;
        let expected = if outcome == "rollback" {
            "activated"
        } else {
            "closed"
        };
        ensure!(ack.data()["state"] == expected, "{outcome}: {}", ack.body);
        ensure!(
            count(&f, "SELECT count(*) n FROM turn_waits")?
                == if outcome == "rollback" { 1 } else { 0 },
            "{outcome}: waits"
        );
        ensure!(
            f.wait_secret_result(result).await?.body == ack.body,
            "{outcome}: ack receipt"
        );
        if outcome == "cancel" || outcome == "pause" {
            let state = if outcome == "cancel" {
                "cancelled"
            } else {
                "paused"
            };
            ensure!(
                field(
                    &f,
                    "SELECT state FROM tasks WHERE id=?",
                    [&task.id],
                    "state"
                )? == state,
                "{outcome}: task state"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn canonical_maintenance_expires_pending_and_activated_waits_once_without_reviving_closed_keys(
) -> Result<()> {
    for activated in [false, true] {
        let f = TaskFixture::new(&["wait_for_event"], None).await?;
        let mut task = start(&f, &f.owner, None).await?;
        let rpc = stage(
            &f,
            &mut task,
            &json!({"event": "ready", "timeoutSeconds": 2}),
            "wait_for_event",
        )
        .await?;
        rpc.run(&f).await?.expect_code("device_offline")?;
        let provision = stored_provision(&field(
            &f,
            "SELECT request_json FROM wait_provisions",
            [],
            "request_json",
        )?)?;
        let result = ready_result(&provision);
        if activated {
            f.wait_secret_result(result.clone()).await?.expect_ok()?;
        }
        let deadline = provision["deadline"].as_i64().ok_or("deadline")?;
        let until = deadline + 5000;
        while field(
            &f,
            "SELECT state FROM tasks WHERE id=?",
            [&task.id],
            "state",
        )? != "failed"
        {
            ensure!(
                now_millis()? < until,
                "Rust maintenance did not expire the wait"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        ensure!(now_millis()? >= deadline, "expired before the deadline");
        let revision = field(
            &f,
            "SELECT revision FROM tasks WHERE id=?",
            [&task.id],
            "revision",
        )?;
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        ensure!(
            field(
                &f,
                "SELECT revision FROM tasks WHERE id=?",
                [&task.id],
                "revision"
            )? == revision,
            "expired twice"
        );
        if activated {
            ensure!(
                field(&f, "SELECT status FROM turn_waits", [], "status")? == "expired",
                "wait status"
            );
            ensure!(
                f.wait_secret_result(result).await?.expect_ok()?.data()["state"] == "activated",
                "exact ACK changed after expiry"
            );
        } else {
            ensure!(
                f.wait_secret_result(result).await?.expect_ok()?.data()["state"] == "closed",
                "late result revived the key"
            );
            ensure!(
                count(&f, "SELECT count(*) n FROM turn_waits")? == 0,
                "late result activated"
            );
        }
        ensure!(
            count(&f, "SELECT count(*) n FROM task_results")? == 1,
            "task results"
        );
    }
    Ok(())
}

#[tokio::test]
async fn canonical_wait_maintenance_survives_sqlite_failure_and_retries_after_storage_recovers(
) -> Result<()> {
    let f = TaskFixture::new(&["wait_for_event"], None).await?;
    let mut task = start(&f, &f.owner, None).await?;
    let rpc = stage(
        &f,
        &mut task,
        &json!({"event": "ready", "timeoutSeconds": 60}),
        "wait_for_event",
    )
    .await?;
    rpc.run(&f).await?.expect_code("device_offline")?;
    let provision = stored_provision(&field(
        &f,
        "SELECT request_json FROM wait_provisions",
        [],
        "request_json",
    )?)?;
    f.wait_secret_result(ready_result(&provision))
        .await?
        .expect_ok()?;
    let other = TestRoot::new()?;
    let database = other.database();
    if let Some(parent) = database.parent() {
        std::fs::create_dir_all(parent)?;
    }
    canonical_snapshot(&f, &database, &f.owner.account_id)?;
    {
        let saved = minarbot_testkit::db::Fixture::open(&database)?;
        saved.execute_batch("UPDATE turn_waits SET deadline=0; CREATE TRIGGER fail_wait_maintenance BEFORE UPDATE ON turn_waits BEGIN SELECT RAISE(ABORT,'fixture wait maintenance failure'); END")?;
    }
    let publishable = {
        use minarbot_testkit::base64::Engine;
        format!(
            "pk_test_{}",
            minarbot_testkit::base64::engine::general_purpose::STANDARD
                .encode("fixture.clerk.accounts.dev$")
        )
    };
    let restarted = other
        .start(ServerConfig::new().real_clock().option(
            "auth",
            json!({"secretKey": "sk_test_fixture", "publishableKey": publishable,
                "issuer": "https://fixture.clerk.accounts.dev", "origin": "http://127.0.0.1", "development": true}),
        ))
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(1400)).await;
    let response = restarted
        .client()?
        .get(restarted.url("/api/session"))
        .header("X-Minarbot-Protocol", "1")
        .header("X-Minarbot-Request-Id", new_id())
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?;
    let status = response.status().as_u16();
    ensure!(
        (400..500).contains(&status),
        "server unhealthy after maintenance failure: {status}"
    );
    let probe = minarbot_testkit::db::Fixture::open(&database)?;
    let status: String = probe.scalar("SELECT status FROM turn_waits", [])?;
    ensure!(
        status == "waiting",
        "failed maintenance changed the wait: {status}"
    );
    probe.execute_batch("DROP TRIGGER fail_wait_maintenance")?;
    let deadline = now_millis()? + 5000;
    loop {
        let status: String = probe.scalar("SELECT status FROM turn_waits", [])?;
        if status == "expired" {
            break;
        }
        ensure!(
            now_millis()? < deadline,
            "maintenance did not retry after the failure"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Ok(())
}

#[tokio::test]
async fn disaster_restore_closes_pending_provisions_and_activated_wait_references_while_keeping_receipts(
) -> Result<()> {
    let f = TaskFixture::new(&["wait_for_event"], None).await?;
    for activated in [false, true] {
        let mut task = start(&f, &f.owner, None).await?;
        let rpc = stage(
            &f,
            &mut task,
            &json!({"event": "ready", "timeoutSeconds": 60}),
            "wait_for_event",
        )
        .await?;
        rpc.run(&f).await?.expect_code("device_offline")?;
        let raw = field(
            &f,
            "SELECT request_json FROM wait_provisions WHERE id=?",
            [rpc.request["requestId"].as_str().unwrap_or_default()],
            "request_json",
        )?;
        let provision = stored_provision(&raw)?;
        if activated {
            f.wait_secret_result(ready_result(&provision))
                .await?
                .expect_ok()?;
        }
    }
    let receipts = f
        .db()
        .rows("SELECT * FROM receipts ORDER BY request_id", [])?;
    let directory = TempWorkspace::new()?;
    let backup = directory.join("backup.sqlite");
    canonical_snapshot(&f, &backup, &f.owner.account_id)?;
    let path = directory.join("restored.sqlite");
    let output = std::process::Command::new(minarbot_testkit::server::server_binary(None)?)
        .arg("--restore-read-only")
        .arg(&backup)
        .arg(&path)
        .output()?;
    ensure!(
        output.status.success(),
        "restore: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let restored = minarbot_testkit::db::Inspector::open(&path)?;
    ensure!(
        restored.rows("SELECT * FROM receipts ORDER BY request_id", [])? == receipts,
        "receipts changed"
    );
    ensure!(
        restored.scalar::<i64>("SELECT count(*) FROM wait_provisions", [])? == 2,
        "provisions"
    );
    ensure!(
        restored.scalar::<i64>(
            "SELECT count(*) FROM wait_provisions WHERE state='closed'",
            []
        )? == 2,
        "open provisions"
    );
    ensure!(
        restored.scalar::<String>("SELECT status FROM turn_waits", [])? == "closed",
        "activated wait"
    );
    ensure!(
        restored.scalar::<String>("SELECT serving_state FROM authority_state", [])?
            == "read_only_recovery",
        "serving state"
    );
    Ok(())
}
