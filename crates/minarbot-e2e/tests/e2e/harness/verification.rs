use super::{status, Harness, Options};
use minarbot_testkit::{fakes, prelude::*};

pub(super) async fn done_check_nudges_once_and_preserves_native_session(
    runtime: &'static str,
) -> Result<()> {
    let f = Harness::new(runtime, Options::default()).await?;
    let id = f.send("Create a deliverable.").await?;
    let done = f.until(&id, |row| status(row) == "done").await?;
    let leaked_draft: Vec<&Value> = done["activity"]["stream"]
        .as_array()
        .ok_or("activity.stream")?
        .iter()
        .filter(|segment| {
            segment["kind"] == "text"
                && segment["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Draft answer before check."))
        })
        .collect();
    ensure!(
        leaked_draft.is_empty(),
        "pre-reminder draft leaked in {runtime} stream: {leaked_draft:?}"
    );
    ensure!(
        done["reply"] == "finished",
        "{runtime} final reply: {}",
        done["reply"]
    );
    let log = f.log()?;
    let turns = fakes::turns(&log);
    ensure!(turns.len() == 2, "native turns: {turns:?}");
    ensure!(
        turns[1]["prompt"]
            .as_str()
            .is_some_and(|prompt| prompt.contains("One verification reminder")),
        "reminder: {}",
        turns[1]["prompt"]
    );
    ensure!(
        turns[0]["session"] == turns[1]["session"],
        "reminder used a new session"
    );
    if runtime == "claude" {
        let hook = log
            .iter()
            .find(|row| row["type"] == "stop-hook")
            .ok_or("no stop hook")?;
        ensure!(hook["decision"] == "block", "stop hook: {hook}");
    } else {
        let usage = f.app.get("/api/usage").await?;
        ensure!(
            minarbot_testkit::fake::usage::reported(&usage, 2),
            "usage: {usage}"
        );
    }
    Ok(())
}
