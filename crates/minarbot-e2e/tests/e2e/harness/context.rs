//! What a resumed native session receives: the conversation it has not seen
//! yet, never a replay of the transcript it already holds.

use super::*;

/// The prompts the fake harnesses working in `dir` received, in order.
fn prompts(dir: &std::path::Path) -> Result<Vec<String>> {
    Ok(fakes::native_log(dir)?
        .iter()
        .filter(|row| row["type"] == "turn")
        .filter_map(|row| row["prompt"].as_str().map(str::to_owned))
        .collect())
}

async fn resumed_session_receives_only_new_messages(runtime: &'static str) -> Result<()> {
    let f = Harness::new(runtime, Options::default()).await?;
    let padding = "x".repeat(2000);
    for n in 1..=6 {
        let id = f.send(&format!("TURN_{n:02} {padding}")).await?;
        let row = f.settled(&id).await?;
        ensure!(status(&row) == "done", "turn {n}: {}", row["error"]);
    }
    let prompts = prompts(&f.workspace)?;
    let sizes: Vec<usize> = prompts.iter().map(String::len).collect();
    eprintln!("{runtime} prompt bytes per turn: {sizes:?}");
    ensure!(prompts.len() == 6, "prompts: {sizes:?}");
    for (index, prompt) in prompts.iter().enumerate() {
        let n = index + 1;
        ensure!(prompt.contains(&format!("TURN_{n:02}")), "turn {n} prompt");
        // The harness gets the base instructions natively, not in the prompt.
        ensure!(
            !prompt.contains("<runtime_info>"),
            "turn {n} repeats instructions"
        );
        for seen in 1..n {
            ensure!(
                !prompt.contains(&format!("TURN_{seen:02}")),
                "turn {n} replayed turn {seen}"
            );
        }
    }
    ensure!(f.resumes()? == 5, "resumes: {}", f.resumes()?);
    Ok(())
}

/// A room member's session has not seen what other members replied, so its
/// next prompt still carries those replies.
async fn room_member_receives_replies_it_has_not_seen(runtime: &'static str) -> Result<()> {
    let f = Harness::new(runtime, Options::default()).await?;
    let peer = f
        .app
        .post(
            "/api/agents",
            with(
                json!({"id": new_id(), "providerInstance": runtime}),
                profile(),
            ),
        )
        .await?;
    let peer_id = peer["id"].as_str().ok_or("peer id")?.to_owned();
    let folder = f.root.dir("home/room")?;
    let project = f
        .app
        .post(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": "Context room",
                "folders": [{"mode": "existing", "path": folder}],
                "members": [{"agent": f.agent, "write": true}, {"agent": peer_id, "write": true}],
                "confirmWrite": true
            }),
        )
        .await?;
    let channel = project["sections"][0]["id"].as_str().ok_or("section")?;
    let path = format!("/api/channels/{channel}/turns");
    for text in ["ROOM_ONE", "ROOM_TWO"] {
        f.app
            .post(&path, json!({"id": new_id(), "text": text}))
            .await?;
        f.app
            .wait_get(&path, |rows| {
                rows.as_array().is_some_and(|rows| {
                    rows.iter().filter(|row| status(row) == "done").count()
                        == if text == "ROOM_ONE" { 2 } else { 4 }
                })
            })
            .await?;
    }
    let prompts = prompts(&folder)?;
    let sizes: Vec<usize> = prompts.iter().map(String::len).collect();
    eprintln!("{runtime} room prompt bytes per turn: {sizes:?}");
    ensure!(prompts.len() == 4, "room prompts: {sizes:?}");
    // Both members answer ROOM_ONE side by side. Each ROOM_TWO prompt carries
    // the other member's ROOM_ONE exchange, but not its own.
    for (index, prompt) in prompts.iter().enumerate().skip(2) {
        ensure!(
            prompt.contains("Other participant") && prompt.matches("ROOM_ONE").count() == 1,
            "room prompt {index} should carry only the other member's ROOM_ONE exchange"
        );
    }
    Ok(())
}

per_runtime!(
    resumed_session_receives_only_new_messages,
    room_member_receives_replies_it_has_not_seen,
);
