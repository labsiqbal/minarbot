//! Going back after an update: the candidate's health and launcher checks, probation,
//! returns by hand and from the command line, and what stays on disk.
mod support;

use minarbot_launcher::{config::PROBATION_ENV, files, Result, DATABASE_NAME};
use nix::{
    sys::signal::{kill, Signal},
    unistd::Pid,
};
use serde_json::json;
use std::{fs, path::Path};
use support::*;
use uuid::Uuid;

#[tokio::test]
async fn candidate_that_answers_but_cannot_write_rolls_back() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    let broken = f.publish("1.0.1", "healthy+no-write")?;
    control(&f.socket(), &apply(&broken)).await?;
    let state = f.outcome("rolled-back").await?;
    assert_eq!(
        state["lastAttempt"]["reason"],
        "Candidate could not use its database: attempt to write a readonly database"
    );
    f.ready(&first.version).await?;
    assert_eq!(data_value(&f)?, "preserved");
    // A release from before the health endpoint still proves itself by answering.
    let legacy = f.publish("1.0.2", "healthy+legacy")?;
    control(&f.socket(), &apply(&legacy)).await?;
    f.outcome("done").await?;
    f.ready(&legacy.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn candidate_whose_launcher_fails_its_check_rolls_back() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    let next = f.release("1.0.1")?;
    compile(
        "contract.rs",
        &next.path.join("bin/minarbot-server"),
        "1.0.1",
        "healthy",
    )?;
    ship_launcher(
        &next.path,
        Some("#!/bin/sh\necho '[minarbot-launcher] Invalid launcher configuration.' >&2\nexit 1\n"),
    )?;
    next.seal()?;
    control(&f.socket(), &apply(&next)).await?;
    let state = f.outcome("rolled-back").await?;
    assert_eq!(
        state["lastAttempt"]["reason"],
        "The new launcher failed its start-up check: Invalid launcher configuration."
    );
    assert_eq!(state["current"], first.id);
    assert_eq!(f.selection("current")?.as_deref(), Some(first.id.as_str()));
    f.ready(&first.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn restart_during_a_trial_runs_the_old_release_which_rolls_back() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    let next = f.publish("1.0.1", "wrong")?;
    control(&f.socket(), &apply(&next)).await?;
    until(async || {
        let status = f.status().await?;
        Ok((status["lastAttempt"]["status"] == "verifying").then_some(()))
    })
    .await?;
    assert_eq!(f.selection("current")?.as_deref(), Some(first.id.as_str()));
    assert!(!terminate(running, Signal::SIGKILL).await?.success());
    until(async || Ok(f.read().await.is_err().then_some(()))).await?;
    // The service starts whatever `current` names.
    let restarted = f.start(f.releases.join("current/bin/minarbot-launcher"))?;
    f.outcome("rolled-back").await?;
    f.ready(&first.version).await?;
    assert_eq!(data_value(&f)?, "preserved");
    assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn server_stopping_during_probation_returns_and_keeps_accepted_data() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    let next = update(&f, "1.0.1", "healthy+mark+crash1500").await?;
    let status = returned(&f, "done").await?;
    let back = &status["lastReturn"];
    assert_eq!(back["automatic"], true);
    assert_eq!(back["data"], "kept");
    assert_eq!(back["from"], next.id);
    assert_eq!(back["to"], first.id);
    let reason = back["reason"].as_str().ok_or("missing reason")?;
    let seconds = reason
        .strip_prefix("Minarbot 1.0.1 stopped ")
        .and_then(|rest| rest.strip_suffix(" s after the update: Fixture server stopped."));
    assert!(
        seconds.is_some_and(|n| n.parse::<u64>().is_ok()),
        "{reason}"
    );
    assert_eq!(status["current"], first.id);
    assert!(status.get("previous").is_none());
    assert_eq!(status["canReturn"], false);
    let ready = f.ready(&first.version).await?;
    assert!(
        ready["env"].get(PROBATION_ENV).is_none(),
        "the server does not see the launcher's probation"
    );
    assert_eq!(f.selection("current")?.as_deref(), Some(first.id.as_str()));
    assert_eq!(f.selection("previous")?, None);
    // Data the new release saved stays, because the old release opened it.
    assert_eq!(marks(&f.data.join(DATABASE_NAME), "1.0.1")?, 1);
    assert!(!next.path.exists(), "the release left behind is removed");
    // No second automatic action: the old release stopping now ends the launcher.
    let pid = f.read().await?["pid"].as_i64().ok_or("missing pid")?;
    kill(Pid::from_raw(i32::try_from(pid)?), Signal::SIGKILL)?;
    let mut running = running;
    let exit = tokio::time::timeout(WAIT, running.wait()).await??;
    assert!(!exit.success());
    let saved = state(&f)?;
    assert_eq!(saved["current"], first.id);
    assert_eq!(saved["lastReturn"]["id"], back["id"]);
    Ok(())
}

#[tokio::test]
async fn refused_data_restores_the_snapshot_and_keeps_the_newer_database() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy+schema1").await?;
    update(&f, "1.0.1", "healthy+schema2+mark+crash1500").await?;
    let status = returned(&f, "done").await?;
    let back = &status["lastReturn"];
    assert_eq!(back["data"], "restored");
    let aside = Path::new(back["setAside"].as_str().ok_or("missing set-aside path")?);
    assert_eq!(
        aside,
        f.data.join(".updates").join(format!(
            "{}-newer.sqlite",
            back["id"].as_str().unwrap_or_default()
        ))
    );
    f.ready(&first.version).await?;
    let database = f.data.join(DATABASE_NAME);
    assert_eq!(
        (user_version(&database)?, marks(&database, "1.0.1")?),
        (1, 0)
    );
    assert_eq!((user_version(aside)?, marks(aside, "1.0.1")?), (2, 1));
    assert_eq!(data_value(&f)?, "preserved");
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn refused_data_without_its_snapshot_keeps_the_new_release() -> Result<()> {
    let (f, _first, running) = install(60_000, "healthy+schema1").await?;
    let next = update(&f, "1.0.1", "healthy+schema2+mark").await?;
    let attempt = f.status().await?["lastAttempt"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    fs::remove_dir_all(f.data.join(".updates").join(&attempt))?;
    let id = Uuid::new_v4().to_string();
    control(&f.socket(), &json!({"type":"return","id":id})).await?;
    let status = returned(&f, "failed").await?;
    assert_eq!(
        status["lastReturn"]["failure"],
        "Minarbot 1.0.0 cannot open data from the newer version, and the snapshot taken before the update is gone."
    );
    assert_eq!(status["current"], next.id);
    f.ready(&next.version).await?;
    // The new release runs on its own data again: one mark from each of its starts.
    assert_eq!(marks(&f.data.join(DATABASE_NAME), "1.0.1")?, 2);
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn probation_holds_across_a_launcher_restart_and_ends_after_its_window() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    update(&f, "1.0.1", "healthy+crash4000").await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    let restarted = f.start(f.releases.join("current/bin/minarbot-launcher"))?;
    returned(&f, "done").await?;
    f.ready(&first.version).await?;
    assert!(terminate(restarted, Signal::SIGTERM).await?.success());

    // Outside the window, a stopped server ends the launcher as before.
    let (f, _first, mut running) = install(1_000, "healthy").await?;
    let next = update(&f, "1.0.1", "healthy+crash3000").await?;
    assert!(!tokio::time::timeout(WAIT, running.wait()).await??.success());
    let saved = state(&f)?;
    assert_eq!(saved["current"], next.id);
    assert!(saved.get("lastReturn").is_none());
    Ok(())
}

#[tokio::test]
async fn owner_returns_over_the_socket_and_not_during_an_update() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy").await?;
    let stale = f.publish("0.9.0", "healthy")?;
    let next = update(&f, "1.0.1", "healthy+mark").await?;
    assert!(
        !stale.path.exists(),
        "a release neither current nor previous is removed"
    );
    assert!(first.path.is_dir() && next.path.is_dir());
    assert_eq!(f.status().await?["canReturn"], true);

    let slow = f.publish("1.0.2", "wrong")?;
    control(&f.socket(), &apply(&slow)).await?;
    until(async || Ok((f.status().await?["lastAttempt"]["status"] == "verifying").then_some(())))
        .await?;
    assert_eq!(f.status().await?["canReturn"], false);
    let refused = reject_control(
        &f.socket(),
        &json!({"type":"return","id":Uuid::new_v4().to_string()}),
        "return accepted during an update",
    )
    .await?;
    assert_eq!(refused, "An update is running. Go back after it finishes.");
    f.outcome("rolled-back").await?;
    f.ready(&next.version).await?;
    until(async || Ok((f.status().await?["canReturn"] == true).then_some(()))).await?;

    let request = json!({"type":"return","id":Uuid::new_v4().to_string()});
    assert_eq!(control(&f.socket(), &request).await?["accepted"], true);
    let status = returned(&f, "done").await?;
    assert_eq!(status["lastReturn"]["automatic"], false);
    assert_eq!(status["lastReturn"]["data"], "kept");
    assert_eq!(control(&f.socket(), &request).await?["accepted"], true);
    f.ready(&first.version).await?;
    // 1.0.1 started twice (its update, then after 1.0.2 rolled back); both rows stay.
    assert_eq!(marks(&f.data.join(DATABASE_NAME), "1.0.1")?, 2);
    let error = reject_control(
        &f.socket(),
        &json!({"type":"return","id":Uuid::new_v4().to_string()}),
        "second return accepted",
    )
    .await?;
    assert_eq!(error, "There is no previous version to go back to.");
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn command_line_returns_with_or_without_a_running_launcher() -> Result<()> {
    // With the launcher running, the command asks it.
    let (f, first, running) = install(60_000, "healthy").await?;
    update(&f, "1.0.1", "healthy").await?;
    let output = cli(&f, Path::new(BIN), &["--return"])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Minarbot is back on 1.0.0. Its data was kept as it was.\n"
    );
    f.ready(&first.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());

    // With no launcher running, from the new release's launcher and from the old one.
    for launcher in ["current", "previous"] {
        let (f, first, running) = install(60_000, "healthy+schema1").await?;
        update(&f, "1.0.1", "healthy+schema2").await?;
        assert!(terminate(running, Signal::SIGTERM).await?.success());
        let binary = f.releases.join(launcher).join("bin/minarbot-launcher");
        let output = cli(&f, &binary, &["--return"])?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.starts_with("Minarbot is back on 1.0.0. It could not open data from the newer version, so the data from before the update was restored. The newer data is kept in "),
            "{stdout}"
        );
        assert!(f.read().await.is_err(), "the command stops what it started");
        let saved = state(&f)?;
        assert_eq!(
            (
                saved["current"].clone(),
                saved["lastReturn"]["status"].clone()
            ),
            (json!(first.id), json!("done"))
        );
        let again = cli(
            &f,
            &f.releases.join("current/bin/minarbot-launcher"),
            &["--return"],
        )?;
        assert_eq!(
            String::from_utf8_lossy(&again.stderr),
            "[minarbot-launcher] There is no previous version to go back to.\n"
        );
        let restarted = f.start(f.releases.join("current/bin/minarbot-launcher"))?;
        f.ready(&first.version).await?;
        assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    }
    Ok(())
}

#[tokio::test]
async fn state_from_an_older_launcher_loads_and_can_go_back() -> Result<()> {
    let f = Fixture::new(false)?;
    let old = f.publish("1.0.0", "healthy")?;
    let new = f.publish("1.0.1", "healthy")?;
    files::select(&f.releases, "current", &new.id)?;
    let id = Uuid::new_v4().to_string();
    fs::create_dir_all(f.data.join(".updates").join(&id))?;
    // Written by a launcher from before returns: no commit or return records.
    let written = json!({"protocol":1,"current":new.id,"previous":old.id,"receipts":{(id.clone()):"[]"},
        "lastAttempt":{"id":id,"from":old.id,"target":new.id,"version":"1.0.1","status":"done",
        "started":"2026-01-01T00:00:00.000Z","finished":"2026-01-01T00:00:05.000Z","snapshotReady":true}});
    files::durable(
        &f.data.join("update-state.json"),
        &serde_json::to_vec(&written)?,
    )?;
    let running = f.start(BIN)?;
    f.ready(&new.version).await?;
    let status = f.status().await?;
    assert_eq!(status["canReturn"], true);
    assert_eq!(status["lastCommit"]["id"], id);
    control(
        &f.socket(),
        &json!({"type":"return","id":Uuid::new_v4().to_string()}),
    )
    .await?;
    returned(&f, "done").await?;
    f.ready(&old.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}
