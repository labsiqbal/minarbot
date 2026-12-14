//! A native engine that goes away mid-turn: the turn ends with it instead of
//! waiting out its time limit, a session the engine lost starts over in the
//! open, and a long task runs to its end.

use super::*;

per_runtime!(
    crash_fails_once_preserves_unfinished_text_and_never_replays,
    engine_exit_during_approval_fails_the_turn_and_expires_the_card,
    a_long_task_runs_to_its_end_and_keeps_every_step,
);

/// The most stream segments one engine call keeps; older ones are folded.
const SEGMENTS: usize = 512;
/// How long a long task may take on a slow host.
const LONG: Duration = Duration::from_secs(120);

async fn a_long_task_runs_to_its_end_and_keeps_every_step(runtime: &'static str) -> Result<()> {
    // Codex runs commands back to back; Claude Code says a line before each
    // call, so each of its steps is two segments.
    let steps = if runtime == "codex" { 600 } else { 300 };
    let f = Harness::new(runtime, Options::default()).await?;
    let id = f.send(&format!("LONG_TASK {steps}")).await?;
    // The test proves the turn ends, not how fast: a slow host gets time.
    let done = minarbot_testkit::wait::until_within("the long task", LONG, || async {
        let row = f.row(&id).await?;
        Ok(["done", "failed"].contains(&status(&row)).then_some(row))
    })
    .await?;
    ensure!(
        status(&done) == "done"
            && done["reply"]
                .as_str()
                .is_some_and(|reply| reply.ends_with("finished")),
        "turn: {}",
        done["error"]
    );
    let harness = done["activity"]["harness"].as_array().ok_or("no steps")?;
    let long = harness
        .iter()
        .filter(|step| {
            step["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("long-"))
        })
        .count();
    ensure!(long == steps, "{long} of {steps} steps recorded");
    let stream = done["activity"]["stream"].as_array().ok_or("no stream")?;
    ensure!(
        stream.len() <= SEGMENTS,
        "{} stream segments kept",
        stream.len()
    );
    // The folded steps' commentary is kept, oldest first.
    if runtime == "claude" {
        let text = stream
            .iter()
            .filter(|segment| segment["kind"] == "text")
            .map(|segment| segment["text"].as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        let first = text.find("Step 0.").ok_or("first step's text lost")?;
        let last = text
            .find(&format!("Step {}.", steps - 1))
            .ok_or("last step's text lost")?;
        ensure!(first < last, "commentary out of order");
    }
    Ok(())
}

/// How long a turn may take to notice its engine is gone. The turn's own
/// limits are minutes long, so finishing inside this proves the wait ended.
const NOTICED: Duration = Duration::from_secs(10);

async fn engine_exit_during_approval_fails_the_turn_and_expires_the_card(
    runtime: &'static str,
) -> Result<()> {
    let f = Harness::new(runtime, Options::default()).await?;
    let id = f.send("EXIT_DURING_APPROVAL").await?;
    let waiting = f
        .until(&id, |row| approvals(row) > 0 || status(row) != "running")
        .await?;
    ensure!(
        status(&waiting) == "running" && approvals(&waiting) == 1,
        "no approval card: {waiting}"
    );
    let failed = tokio::time::timeout(NOTICED, f.settled(&id))
        .await
        .map_err(|_| format!("turn still waiting on a gone engine after {NOTICED:?}"))??;
    ensure!(status(&failed) == "failed", "turn: {failed}");
    let reason = failed["error"].to_string();
    ensure!(reason.contains("Agent engine stopped"), "reason: {reason}");
    let card = &failed["harnessApprovals"][0];
    let expired = f
        .until(&id, |row| row["harnessApprovals"][0]["state"] == "expired")
        .await?;
    ensure!(
        expired["harnessApprovals"][0]["state"] == "expired",
        "card: {card}"
    );
    f.decide(&id, &expired["harnessApprovals"][0], "allow", 409)
        .await?;
    let next = f.send("hello").await?;
    let done = f.settled(&next).await?;
    ensure!(status(&done) == "done", "next turn: {done}");
    Ok(())
}

async fn crash_fails_once_preserves_unfinished_text_and_never_replays(
    runtime: &'static str,
) -> Result<()> {
    let mut f = Harness::new(runtime, Options::default()).await?;
    let id = f.send("CRASH").await?;
    let row = f.until(&id, |row| status(row) == "failed").await?;
    ensure!(
        row["error"]
            .as_str()
            .is_some_and(|error| error.contains("stopped before completion")
                || error.contains("could not start")),
        "crash error: {}",
        row["error"]
    );
    ensure!(
        row["partial"]["text"] == "Harness ",
        "partial: {}",
        row["partial"]
    );
    f.app.restart().await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.wait_revoked(1).await?;
    ensure!(
        f.minted() == 1 && f.revoked() == 1,
        "sessions: {} minted, {} revoked",
        f.minted(),
        f.revoked()
    );
    Ok(())
}

/// The fake's turns as it received them, oldest first.
fn prompts(f: &Harness) -> Result<Vec<String>> {
    Ok(f.log()?
        .iter()
        .filter(|row| row["type"] == "turn")
        .map(|row| row["prompt"].to_string())
        .collect())
}

/// Every folder under `root` where fake Codex keeps its thread records.
fn thread_records(root: &std::path::Path) -> Result<Vec<std::path::PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if entry.file_name() == "fake-threads" {
                found.push(entry.path());
            } else {
                pending.push(entry.path());
            }
        }
    }
    Ok(found)
}

fn new_session_notes(turn: &Value) -> Vec<String> {
    turn["activity"]["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| name.contains("new one started"))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn codex_thread_lost_starts_a_new_one_with_the_conversation_and_says_so() -> Result<()> {
    let f = Harness::new("codex", Options::default()).await?;
    let first = f.send("Remember the word cobalt").await?;
    ensure!(status(&f.settled(&first).await?) == "done", "first turn");
    let records = thread_records(f.root.path())?;
    ensure!(!records.is_empty(), "fake Codex kept no thread record");
    for folder in records {
        std::fs::remove_dir_all(folder)?;
    }
    let second = f.send("Which word?").await?;
    let done = f.settled(&second).await?;
    ensure!(status(&done) == "done", "second turn: {done}");
    let notes = new_session_notes(&done);
    ensure!(
        notes.len() == 1 && notes[0].starts_with("Codex no longer had"),
        "notes: {notes:?}"
    );
    let log = f.log()?;
    ensure!(
        log.iter()
            .filter(|row| row["method"] == "thread/start")
            .count()
            == 2,
        "log: {log:?}"
    );
    let prompts = prompts(&f)?;
    ensure!(
        prompts.last().is_some_and(|p| p.contains("cobalt")),
        "the new session did not get the conversation: {prompts:?}"
    );
    let third = f.send("And now?").await?;
    let third = f.settled(&third).await?;
    ensure!(
        status(&third) == "done" && new_session_notes(&third).is_empty(),
        "third turn: {third}"
    );
    ensure!(f.resumes()? >= 2, "the new thread was not kept");
    Ok(())
}

#[tokio::test]
async fn codex_thread_archived_starts_a_new_one_with_the_conversation() -> Result<()> {
    let f = Harness::new("codex", Options::default()).await?;
    let first = f.send("Remember the word cobalt").await?;
    ensure!(status(&f.settled(&first).await?) == "done", "first turn");
    let mut archived = 0;
    // Records sit in one folder per Codex home.
    for folder in thread_records(f.root.path())? {
        for home in std::fs::read_dir(folder)? {
            for record in std::fs::read_dir(home?.path())? {
                std::fs::write(record?.path(), "archived")?;
                archived += 1;
            }
        }
    }
    ensure!(archived > 0, "fake Codex kept no thread record");
    let second = f.send("Which word?").await?;
    let done = f.settled(&second).await?;
    ensure!(status(&done) == "done", "second turn: {}", done["error"]);
    ensure!(new_session_notes(&done).len() == 1, "notes: {done}");
    let prompts = prompts(&f)?;
    ensure!(
        prompts.last().is_some_and(|p| p.contains("cobalt")),
        "the new session did not get the conversation: {prompts:?}"
    );
    Ok(())
}

#[tokio::test]
async fn editing_an_instance_launch_starts_its_agents_on_new_sessions() -> Result<()> {
    let f = Harness::new("codex", Options::default()).await?;
    let first = f.send("hello").await?;
    ensure!(status(&f.settled(&first).await?) == "done", "first turn");
    let agents = f.app.get("/api/agents").await?;
    let agent = agents["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == f.agent))
        .ok_or_else(|| format!("agent missing: {agents}"))?;
    let list = f.app.get("/api/provider-instances").await?;
    let codex = list["providers"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["id"] == agent["providerInstance"])
        })
        .ok_or_else(|| format!("agent {agent} has no instance in {list}"))?
        .clone();
    let instance = codex["id"].as_str().ok_or("instance id")?;
    f.app
        .post(
            &format!("/api/provider-instances/{instance}/edit"),
            json!({"id": new_id(), "instanceId": instance, "revision": codex["revision"],
                "environment": {"MINARBOT_FIXTURE": "1"}}),
        )
        .await?;
    let second = f.send("hello again").await?;
    let done = f.settled(&second).await?;
    ensure!(status(&done) == "done", "second turn: {done}");
    ensure!(f.resumes()? == 0, "resumed a session from before the edit");
    ensure!(new_session_notes(&done).is_empty(), "no session was lost");
    Ok(())
}

#[tokio::test]
async fn an_engine_that_cannot_be_run_says_it_could_not_start() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = Harness::new("codex", Options::default()).await?;
    let agents = f.app.get("/api/agents").await?;
    let agent = agents["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == f.agent))
        .ok_or_else(|| format!("agent missing: {agents}"))?;
    let list = f.app.get("/api/provider-instances").await?;
    let codex = list["providers"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["id"] == agent["providerInstance"])
        })
        .ok_or_else(|| format!("agent {agent} has no instance in {list}"))?
        .clone();
    // The file is there and executable, but the program it names is not.
    let binary = f.root.dir("unrunnable")?.join("codex");
    std::fs::write(&binary, "#!/nonexistent/interpreter\n")?;
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))?;
    let instance = codex["id"].as_str().ok_or("instance id")?;
    f.app
        .post(
            &format!("/api/provider-instances/{instance}/edit"),
            json!({"id": new_id(), "instanceId": instance, "revision": codex["revision"],
                "binaryPath": binary}),
        )
        .await?;
    let id = f.send("hello").await?;
    let row = f.until(&id, |row| status(row) == "failed").await?;
    ensure!(
        row["error"]
            .as_str()
            .is_some_and(|error| error.contains("could not start")),
        "error: {}",
        row["error"]
    );
    Ok(())
}

/// A server whose turns may idle for 2 s, so they show the stalled note
/// after 1 s, with one Codex agent per name.
async fn stalling(names: &[&str]) -> Result<(TestRoot, Server, Vec<String>)> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    let codex = fakes::install(Fake::Codex, &bin, "fake-codex")?;
    let agents = names.iter().map(|_| new_id()).collect::<Vec<_>>();
    let mut config = ServerConfig::new()
        .option("turnIdleTimeoutMs", 2000)
        .executable("codex", &codex);
    for (name, agent) in names.iter().zip(&agents) {
        config = config.workspace(agent, root.dir(name)?, true);
    }
    let app = root.start(config).await?;
    for (name, agent) in names.iter().zip(&agents) {
        let profile =
            json!({"name": name, "model": PROFILE_MODEL, "instructions": PROFILE_INSTRUCTIONS});
        app.post(
            "/api/agents",
            with(json!({"id": agent, "runtime": "api"}), profile.clone()),
        )
        .await?;
        app.post(
            &format!("/api/agents/{agent}/edit"),
            with(
                json!({"id": new_id(), "revision": 1, "runtime": "codex", "confirmRuntime": true}),
                profile,
            ),
        )
        .await?;
    }
    Ok((root, app, agents))
}

/// A side thread of `agent`, as the path its turns go to.
async fn side(app: &Server, agent: &str) -> Result<String> {
    let thread = app
        .post(
            &format!("/api/agents/{agent}/threads"),
            json!({"id": new_id(), "name": "Side"}),
        )
        .await?;
    Ok(format!(
        "/api/threads/{}/turns",
        thread["id"].as_str().ok_or("thread id")?
    ))
}

fn stalled_notes(turn: &Value) -> Vec<String> {
    turn["activity"]["harness"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step["name"].as_str())
        .filter(|name| name.starts_with("No progress"))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn stuck_turns_leave_a_place_for_another_agent_and_say_they_are_stuck() -> Result<()> {
    let (_root, app, agents) = stalling(&["first", "second", "third"]).await?;
    let mut turns = Vec::new();
    for agent in &agents[..2] {
        for path in [
            format!("/api/agents/{agent}/turns"),
            side(&app, agent).await?,
        ] {
            turns.push((path, new_id()));
        }
    }
    // Three places fill one after another; the fourth turn and the third
    // agent's turn then queue together, the fourth ahead.
    for (path, id) in &turns[..3] {
        app.post(path, json!({"id": id, "text": "CHATTER"})).await?;
        let row = app
            .wait_row(path, id, |row| status(row) != "queued")
            .await?;
        ensure!(status(&row) == "running", "turn: {row}");
    }
    let (fourth_path, fourth) = &turns[3];
    app.post(fourth_path, json!({"id": fourth, "text": "CHATTER"}))
        .await?;
    let third = format!("/api/agents/{}/turns", agents[2]);
    let id = new_id();
    app.post(&third, json!({"id": id, "text": "hello"})).await?;
    let done = tokio::time::timeout(
        Duration::from_secs(30),
        app.wait_row(&third, &id, |row| ["done", "failed"].contains(&status(row))),
    )
    .await
    .map_err(|_| "the third agent waited behind the others' stuck turns")??;
    ensure!(status(&done) == "done", "third agent: {done}");
    let held = app
        .row(fourth_path, fourth)
        .await?
        .ok_or("fourth turn missing")?;
    ensure!(status(&held) == "queued", "fourth turn: {held}");
    let (path, first) = &turns[0];
    let stuck = app
        .wait_row(path, first, |row| !stalled_notes(row).is_empty())
        .await?;
    ensure!(
        status(&stuck) == "running" && stalled_notes(&stuck) == ["No progress for 1 s"],
        "stuck turn: {stuck}"
    );
    for (path, id) in &turns {
        app.post(&format!("{path}/{id}/cancel"), json!({"id": new_id()}))
            .await?;
        app.wait_row(path, id, |row| status(row) == "cancelled")
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_killed_server_leaves_no_engine_or_descendant_running() -> Result<()> {
    let mut f = Harness::new("codex", Options::default()).await?;
    let id = f.send("HOLD_DETACHED").await?;
    let descendants = until_value(
        "the engine's descendants",
        || async { fakes::descendants(&f.workspace) },
        |pids| pids.len() == 2,
    )
    .await?;
    ensure!(
        descendants.iter().all(|pid| *pid > 0),
        "descendants: {descendants:?}"
    );
    ensure!(status(&f.row(&id).await?) == "running", "turn ended early");
    f.app.crash().await?;
    minarbot_testkit::reap::none_left_under(f.root.path(), Duration::from_secs(5)).await
}
