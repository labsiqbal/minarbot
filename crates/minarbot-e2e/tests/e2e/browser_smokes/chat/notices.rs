//! A turn that ran without part of its side steps says so beside its reply:
//! the files its checkpoint left out, and a folder AGENTS.md it did not use.

use super::*;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// The notices shown beside replies, read from the visible turn lines.
const SHOWN: &str = "[...document.querySelectorAll('.turn-meta .turn-status.is-attention')]\
    .filter(line => line.offsetParent !== null).map(line => line.textContent.trim())";

#[tokio::test]
async fn a_turn_shows_what_its_checkpoint_and_agents_md_left_out() -> Result<()> {
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    git(&repo, &["init", "-q", "--initial-branch=main"])?;
    git(&repo, &["config", "user.name", "Smoke"])?;
    git(&repo, &["config", "user.email", "smoke@example.test"])?;
    std::fs::write(repo.join("note.txt"), "before\n")?;
    git(&repo, &["add", "--", "note.txt"])?;
    git(&repo, &["commit", "-q", "-m", "Initial"])?;
    // A new file too large to keep in a checkpoint, and an AGENTS.md that
    // links outside the folder.
    std::fs::write(repo.join("dump.bin"), vec![b'x'; 17 * 1024 * 1024])?;
    let outside = root.dir("outside")?;
    std::fs::write(outside.join("AGENTS.md"), "Not this project's.\n")?;
    std::os::unix::fs::symlink(outside.join("AGENTS.md"), repo.join("AGENTS.md"))?;
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done with the notes."));
    let agent = new_id();
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .model(&model)
                .workspace(&agent, &repo, true),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Notes", "model": "fixture",
            "instructions": "Help."}),
        201,
    )
    .await?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "Tidy the notes"}), 202)
        .await?;
    let row = app
        .wait_row(&turns, &turn, |row| {
            matches!(row["status"].as_str(), Some("done" | "failed"))
        })
        .await?;
    ensure!(row["status"] == "done", "turn: {row}");
    let want = json!([
        "Checkpoint left out 1 file: dump.bin (too large)",
        "Folder AGENTS.md not used: its link points outside the folder."
    ]);
    browser::smoke("turn-notices", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.wait_text("Done with the notes.").await?;
        // Shown beside the reply, not only inside the collapsed work log.
        let shown = until("the turn's notices", || async {
            let shown = page.evaluate(SHOWN).await?;
            Ok((shown == want).then_some(shown))
        })
        .await;
        if let Err(error) = shown {
            let found = page.evaluate(SHOWN).await?;
            return Err(format!("{error}: want {want}, found {found}").into());
        }
        let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
            .map(std::path::PathBuf::from)
            .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
        capture_themes(page, &artifacts, "turn-notices").await?;
        Ok(())
    })
    .await
}
