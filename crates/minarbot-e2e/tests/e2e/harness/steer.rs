//! Steering a running native turn: Codex and Claude Code take the message
//! into the turn instead of restarting it. A message the turn no longer
//! takes runs next.

use super::*;

per_runtime!(
    steer_joins_the_running_native_turn_without_a_restart,
    steer_the_native_turn_misses_runs_after_it,
    addressed_room_steer_joins_only_the_selected_member_and_room_stop_fences_steer,
);

/// The fake peers' log entries in `directory` for steers with `text`.
fn steers(directory: &std::path::Path, text: &str) -> Result<Vec<Value>> {
    Ok(fakes::native_log(directory)?
        .into_iter()
        .filter(|row| row["steer"] == text)
        .collect())
}

async fn steer_joins_the_running_native_turn_without_a_restart(
    runtime: &'static str,
) -> Result<()> {
    let mut f = Harness::new(runtime, Options::default()).await?;
    let first = f.send("FIRST_PARTIAL_GATE").await?;
    f.until(&first, |row| row["partial"]["text"] == "Harness ")
        .await?;
    let active = f.app.get(&format!("{}/dispatch", f.path)).await?;
    ensure!(
        active[0]["capabilities"]["steer"] == true,
        "dispatch: {active}"
    );
    let command = json!({
        "id": new_id(),
        "text": "Also cover the edge case",
        "dispatchMode": "steer",
        "targetTurn": first
    });
    let receipt = f.app.post(&f.turns(), command.clone()).await?;
    ensure!(
        receipt["dispatch_mode"] == "steer" && receipt["dispatch_target"] == json!(first),
        "steer receipt: {receipt}"
    );
    let command_id = command["id"].as_str().ok_or("command id")?;
    let delivered = f.until(command_id, |row| status(row) == "done").await?;
    ensure!(
        delivered["dispatch_label"] == "Delivered while turn was running"
            && delivered["reply"].is_null(),
        "steer row: {delivered}"
    );
    let taken = steers(&f.workspace, "Also cover the edge case")?;
    ensure!(
        taken.len() == 1 && taken[0]["taken"] == true,
        "steers: {taken:?}"
    );
    ensure!(status(&f.row(&first).await?) == "running", "source stopped");
    f.release()?;
    let done = f.settled(&first).await?;
    ensure!(status(&done) == "done", "source turn: {done}");
    let log = f.log()?;
    ensure!(
        fakes::turns(&log).len() == 1 && !log.iter().any(|row| row["interrupted"] == true),
        "the steer restarted the native turn"
    );
    let minted = f.minted();
    f.app.restart().await?;
    ensure!(
        f.app.post(&f.turns(), command).await? == receipt,
        "receipt replay"
    );
    ensure!(f.minted() == minted, "receipt replay minted a session");
    ensure!(
        steers(&f.workspace, "Also cover the edge case")?.len() == 1,
        "replay steered again"
    );
    Ok(())
}

/// The turn takes no steer (`STEER_LATE`), as when the message arrives just
/// as it finishes. Codex refuses it, so it runs as the next turn. Claude Code
/// reads it after its reply and answers it in the same turn.
async fn steer_the_native_turn_misses_runs_after_it(runtime: &'static str) -> Result<()> {
    let f = Harness::new(runtime, Options::default()).await?;
    let first = f.send("FIRST_PARTIAL_GATE STEER_LATE").await?;
    f.until(&first, |row| row["partial"]["text"] == "Harness ")
        .await?;
    let command = json!({
        "id": new_id(),
        "text": "One more thing",
        "dispatchMode": "steer",
        "targetTurn": first
    });
    f.app.post(&f.turns(), command.clone()).await?;
    let command_id = command["id"].as_str().ok_or("command id")?;
    let wait = tokio::time::Instant::now();
    while steers(&f.workspace, "One more thing")?.is_empty() {
        ensure!(wait.elapsed() < Duration::from_secs(10), "steer never sent");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ensure!(
        status(&f.row(command_id).await?) == "queued",
        "missed steer left the queue"
    );
    f.release()?;
    ensure!(status(&f.settled(&first).await?) == "done", "source turn");
    let steer = f.settled(command_id).await?;
    ensure!(status(&steer) == "done", "steer row: {steer}");
    let turns = fakes::turns(&f.log()?);
    ensure!(
        turns.len() == 2
            && turns[1]["prompt"]
                .as_str()
                .is_some_and(|prompt| prompt.contains("One more thing")),
        "native turns: {turns:?}"
    );
    if runtime == "codex" {
        ensure!(
            steer["dispatch_label"] == "Queued after active turn" && steer["reply"].is_string(),
            "codex steer row: {steer}"
        );
    } else {
        ensure!(
            steer["dispatch_label"] == "Delivered while turn was running"
                && steer["reply"].is_null(),
            "claude steer row: {steer}"
        );
    }
    Ok(())
}

async fn addressed_room_steer_joins_only_the_selected_member_and_room_stop_fences_steer(
    runtime: &'static str,
) -> Result<()> {
    let mut f = Harness::new(runtime, Options::default()).await?;
    let peer = f
        .app
        .post(
            "/api/agents",
            with(
                json!({"id": new_id(), "providerInstance": runtime,
                       "modelOptions": {"permissionMode": "ask"}}),
                profile(),
            ),
        )
        .await?;
    let peer_id = peer["id"].as_str().ok_or("peer id")?.to_owned();
    let folder = f.root.dir("home/room")?;
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=Harness Test",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Fixture",
        ],
    ] {
        let output = std::process::Command::new("git")
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(&folder)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()?;
        ensure!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let project = f
        .app
        .post(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": "Harness room",
                "folders": [{"mode": "existing", "path": folder}],
                "members": [{"agent": f.agent, "write": true}, {"agent": peer_id, "write": true}],
                "confirmWrite": true
            }),
        )
        .await?;
    let channel_id = project["sections"][0]["id"].as_str().ok_or("section")?;
    let path = format!("/api/channels/{channel_id}/turns");
    // Each member stops before its approval until the gate opens, so the
    // steer reaches a turn that is not waiting for a card.
    let root = new_id();
    f.app
        .post(
            &path,
            json!({"id": root, "text": "FIRST_PARTIAL_GATE APPROVE"}),
        )
        .await?;
    let rows = f
        .app
        .wait_get(&path, |rows| {
            rows.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| status(row) == "running" && row["partial"]["text"] == "Harness ")
            })
        })
        .await?;
    let rows = rows.as_array().ok_or("room turns")?;
    let selected = rows
        .iter()
        .find(|row| status(row) == "running")
        .ok_or("selected room member")?;
    let selected_id = selected["id"].as_str().ok_or("selected turn id")?;
    let other_id = rows
        .iter()
        .find(|row| status(row) == "queued")
        .and_then(|row| row["id"].as_str())
        .ok_or("queued room member")?;
    let command = json!({
        "id": new_id(),
        "text": "Room guidance",
        "dispatchMode": "steer",
        "targetTurn": selected["id"],
        "recipient": selected["agent"]
    });
    let receipt = f.app.post(&path, command.clone()).await?;
    ensure!(receipt["dispatch_mode"] == "steer", "room steer: {receipt}");
    let command_id = command["id"].as_str().ok_or("command id")?;
    let delivered = f
        .app
        .wait_row(&path, command_id, |row| status(row) != "queued")
        .await?;
    ensure!(
        delivered["dispatch_label"] == "Delivered while turn was running",
        "room steer row: {delivered}"
    );
    ensure!(
        f.app
            .row(&path, other_id)
            .await?
            .is_some_and(|row| status(&row) == "queued"),
        "the steer reached another member"
    );
    std::fs::write(folder.join(minarbot_testkit::fake::native::RELEASE), "")?;
    let selected = f
        .app
        .wait_row(&path, selected_id, |row| approvals(row) > 0)
        .await?;
    let approval = &selected["harnessApprovals"][0];
    let approval_id = approval["id"].as_str().ok_or("approval id")?;
    f.app
        .post(
            &format!("{path}/{selected_id}/harness-approvals/{approval_id}"),
            json!({"id": new_id(), "revision": approval["revision"], "decision": "allow"}),
        )
        .await?;
    let completed = f.app.wait_status(&path, selected_id, "done").await?;
    ensure!(
        completed["checkpoint"]["restorable"] == true,
        "checkpoint: {}",
        completed["checkpoint"]
    );
    let other = f
        .app
        .wait_row(&path, other_id, |row| {
            status(row) == "running" && row["harnessApprovals"][0]["state"] == "approval"
        })
        .await?;
    let stop_path = format!("/api/channels/{channel_id}/discussions/{root}/stop");
    let stop_command = json!({"id": new_id(), "generation": root});
    let stopped = f.app.post(&stop_path, stop_command.clone()).await?;
    ensure!(
        stopped["cancelled"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == other_id)),
        "stop missed active member: {stopped}"
    );
    f.app
        .wait_row(&path, other_id, |row| {
            row["harnessApprovals"][0]["state"] == "expired"
        })
        .await?;
    f.app
        .post_expect(
            &path,
            json!({"id": new_id(), "text": "Steer stopped discussion", "recipient": other["agent"], "dispatchMode": "steer", "targetTurn": other_id}),
            409,
        )
        .await?;
    let minted = f.minted();
    f.app.restart().await?;
    ensure!(
        f.app.post(&stop_path, stop_command).await? == stopped,
        "stop replay"
    );
    ensure!(
        f.app.post(&path, command).await? == receipt,
        "room steer replay"
    );
    ensure!(f.minted() == minted, "room replay minted a session");
    ensure!(
        steers(&folder, "Room guidance")?.len() == 1,
        "room steer sent twice"
    );
    Ok(())
}

/// A queued message promoted to steer joins the running turn.
#[tokio::test]
async fn queued_steer_promotion_joins_the_running_turn() -> Result<()> {
    let f = Harness::new("codex", Options::default()).await?;
    let first = f.send("FIRST_PARTIAL_GATE").await?;
    f.until(&first, |row| row["partial"]["text"] == "Harness ")
        .await?;
    let queued = f.send("Promoted guidance").await?;
    let row = f.row(&queued).await?;
    ensure!(status(&row) == "queued", "queued turn: {row}");
    let path = format!("{}/{queued}/dispatch", f.turns());
    let command =
        json!({"id": new_id(), "revision": row["revision"], "mode": "steer", "targetTurn": first});
    let receipt = f.app.post(&path, command.clone()).await?;
    ensure!(receipt["dispatch_mode"] == "steer", "promotion: {receipt}");
    let delivered = f.until(&queued, |row| status(row) == "done").await?;
    ensure!(
        delivered["dispatch_label"] == "Delivered while turn was running",
        "promoted turn: {delivered}"
    );
    f.release()?;
    ensure!(status(&f.settled(&first).await?) == "done", "source turn");
    ensure!(
        f.app.post(&path, command).await? == receipt,
        "promotion replay"
    );
    ensure!(
        fakes::turns(&f.log()?).len() == 1,
        "promotion started another native turn"
    );
    Ok(())
}
