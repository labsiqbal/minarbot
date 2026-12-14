//! A native engine that goes away mid-turn: the turn ends with it instead of
//! waiting out its time limit, and a session the engine lost starts over in
//! the open.

use super::*;

per_runtime!(engine_exit_during_approval_fails_the_turn_and_expires_the_card);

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
    turn["activity"]["harness"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step["name"].as_str())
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
