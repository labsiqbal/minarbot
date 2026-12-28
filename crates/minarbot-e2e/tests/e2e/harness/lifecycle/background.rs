//! A reply that leaves a command running: the turn goes on until the command
//! ends and its outcome is reported, and says so when it cannot.

use super::super::*;

per_runtime!(
    a_turn_outlasts_its_background_work_and_reports_the_result,
    failed_background_work_is_reported_too,
    endless_background_work_ends_the_turn_as_interrupted,
    stop_ends_a_turn_that_waits_for_background_work,
);

/// Like [`Harness::new`], with the turn's idle limit instead of a fixed one.
async fn start(runtime: &'static str, idle_ms: u64) -> Result<Harness> {
    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?;
    let bin = root.dir("bin")?;
    let agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .option("turnIdleTimeoutMs", idle_ms)
                .workspace(&agent, &workspace, true)
                .executable("codex", fakes::install(Fake::Codex, &bin, "fake-codex")?)
                .executable("claude", fakes::install(Fake::Claude, &bin, "fake-claude")?),
        )
        .await?;
    app.post(
        "/api/agents",
        with(json!({"id": agent, "providerInstance": runtime}), profile()),
    )
    .await?;
    Ok(Harness {
        runtime,
        root,
        app,
        workspace,
        path: format!("/api/agents/{agent}"),
        agent,
        issuer: None,
    })
}

/// Sends `text` and waits for the reply that leaves the command running.
async fn waiting(f: &Harness, text: &str) -> Result<String> {
    let id = f.send(text).await?;
    let settled = |row: &Value| ["done", "failed"].contains(&status(row));
    f.until(&id, |row| {
        settled(row)
            || row["partial"]["text"]
                .to_string()
                .contains("Waiting for the build.")
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let row = f.row(&id).await?;
    ensure!(
        status(&row) == "running",
        "turn ended while its command ran: {row}"
    );
    Ok(id)
}

/// The outcome the turn reported: Claude Code's own second reply, or what
/// Minarbot told Codex in the prompt it then answered.
async fn outcome(f: &Harness, id: &str) -> Result<String> {
    f.release()?;
    let done = f.settled(id).await?;
    ensure!(status(&done) == "done", "turn: {done}");
    let reply = done["reply"].as_str().unwrap_or_default().to_owned();
    if f.runtime == "claude" {
        return Ok(reply);
    }
    ensure!(reply.contains("finished"), "reply: {reply}");
    let turns = fakes::turns(&f.log()?);
    ensure!(turns.len() == 2, "native turns: {turns:?}");
    Ok(turns[1]["prompt"].as_str().unwrap_or_default().to_owned())
}

async fn a_turn_outlasts_its_background_work_and_reports_the_result(
    runtime: &'static str,
) -> Result<()> {
    let f = start(runtime, 20_000).await?;
    let message = if runtime == "codex" {
        "BACKGROUND_TASK EARLY_START"
    } else {
        "BACKGROUND_TASK"
    };
    let id = waiting(&f, message).await?;
    if runtime == "claude" {
        // A message sent meanwhile joins the turn and does not end it.
        let steer = json!({"id": new_id(), "text": "Also check the docs",
            "dispatchMode": "steer", "targetTurn": id});
        f.app.post(&f.turns(), steer.clone()).await?;
        let steer = steer["id"].as_str().ok_or("steer id")?;
        f.until(steer, |row| status(row) == "done").await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        ensure!(status(&f.row(&id).await?) == "running", "steer ended it");
    }
    let said = outcome(&f, &id).await?;
    ensure!(said.contains("Build passed."), "outcome: {said}");
    Ok(())
}

async fn failed_background_work_is_reported_too(runtime: &'static str) -> Result<()> {
    let f = start(runtime, 20_000).await?;
    let id = waiting(&f, "BACKGROUND_TASK FAILS").await?;
    let said = outcome(&f, &id).await?;
    ensure!(said.contains("Build failed."), "outcome: {said}");
    Ok(())
}

async fn endless_background_work_ends_the_turn_as_interrupted(runtime: &'static str) -> Result<()> {
    let f = start(runtime, 2000).await?;
    let id = waiting(&f, "BACKGROUND_TASK ENDLESS").await?;
    let row = f.settled(&id).await?;
    let error = row["error"].as_str().unwrap_or_default();
    ensure!(
        status(&row) == "failed"
            && error.starts_with("Interrupted: a background task was still running")
            && error.contains("No activity for 2 s."),
        "turn: {row}"
    );
    ensure!(
        row["activity"]["notices"]
            .to_string()
            .contains("make build"),
        "notices: {}",
        row["activity"]["notices"]
    );
    gone(&f).await
}

async fn stop_ends_a_turn_that_waits_for_background_work(runtime: &'static str) -> Result<()> {
    let f = start(runtime, 60_000).await?;
    let id = waiting(&f, "BACKGROUND_TASK ENDLESS").await?;
    f.app
        .post(
            &format!("{}/{id}/cancel", f.turns()),
            json!({"id": new_id()}),
        )
        .await?;
    f.until(&id, |row| status(row) == "cancelled").await?;
    gone(&f).await?;
    let id = waiting(&f, "BACKGROUND_TASK ENDLESS").await?;
    f.app
        .post(
            &format!("{}/{id}/pause", f.turns()),
            json!({"id": new_id(), "revision": f.row(&id).await?["revision"]}),
        )
        .await?;
    f.until(&id, |row| status(row) == "interrupted").await?;
    gone(&f).await
}

/// The commands the turns left running are gone.
async fn gone(f: &Harness) -> Result<()> {
    let pids = fakes::descendants(&f.workspace)?;
    ensure!(!pids.is_empty(), "no command was started");
    until("the background commands exit", || async {
        Ok(pids
            .iter()
            .all(|pid| {
                let state =
                    std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                state.is_empty() || state.contains(") Z ")
            })
            .then_some(()))
    })
    .await
}
