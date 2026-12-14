//! Git workspace HTTP reads, tools and checkpoints.

use crate::sa_support::{id, lock, offers, turn_tool_results, Shared};
use minarbot_testkit::{
    db::Inspector,
    model::{Reply, ScriptedModel},
    prelude::*,
    wait, Server,
};
use std::{path::Path, process::Command};

/// Run git in `root` with a hermetic configuration; returns trimmed stdout.
fn git(root: &Path, args: &[&str]) -> Result<String> {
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
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

/// Repository with one commit of `note.txt` ("before\n").
fn repository(root: &Path) -> Result<()> {
    git(root, &["init", "-q", "--initial-branch=main"])?;
    git(root, &["config", "user.name", "Workspace Tester"])?;
    git(root, &["config", "user.email", "workspace@example.test"])?;
    std::fs::write(root.join("note.txt"), "before\n")?;
    git(root, &["add", "--", "note.txt"])?;
    git(root, &["commit", "-q", "-m", "Initial"])?;
    Ok(())
}

#[tokio::test]
async fn git_log_returns_last_50_commits_and_no_more() -> Result<()> {
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    repository(&repo)?;
    let agent = new_id();
    let app = root
        .start(ServerConfig::new().workspace(&agent, &repo, false))
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Reader", "model": "fixture",
            "instructions": "Help"}),
        201,
    )
    .await?;
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"])?;
    let mut head = git(&repo, &["rev-parse", "HEAD"])?;
    for n in 0..55 {
        head = git(
            &repo,
            &[
                "commit-tree",
                &tree,
                "-p",
                &head,
                "-m",
                &format!("History {n}"),
            ],
        )?;
    }
    git(&repo, &["update-ref", "HEAD", &head])?;
    let log = app
        .get_expect(&format!("/api/agents/{agent}/git/log"), 200)
        .await?;
    ensure!(
        log["commits"].as_array().map(Vec::len) == Some(50),
        "commits: {}",
        log["commits"].as_array().map_or(0, Vec::len)
    );
    ensure!(
        log["commits"][0]["subject"] == "History 54",
        "first: {}",
        log["commits"][0]
    );
    Ok(())
}

async fn send(app: &Server, path: &str) -> Result<Value> {
    let turn = new_id();
    app.post_expect(path, json!({"id": turn, "text": "Git task"}), 202)
        .await?;
    app.wait_row(path, &turn, |row| {
        row["status"] == "done" || row["status"] == "failed"
    })
    .await
}

/// The turn finished and its only tool call was refused by MCP authorization.
fn refused(row: &Value) -> bool {
    row["status"] == "done"
        && serde_json::from_str::<Value>(row["reply"].as_str().unwrap_or("null")).ok()
            == Some(json!({"error": "MCP authorization failed.", "status": 403}))
}

fn used(row: &Value, tool: &str) -> bool {
    row["activity"]["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|item| item["name"] == tool))
}

#[tokio::test]
async fn http_git_reads_tools_checkpoints_use_workspace_gating_and_reject_foreign_requests_restart_and_restore_through_api(
) -> Result<()> {
    let model = ScriptedModel::start().await?;
    let chosen: Shared<String> = std::sync::Arc::new(std::sync::Mutex::new("git_status".into()));
    let tool = chosen.clone();
    model.respond(move |request| {
        if let Some(result) = turn_tool_results(request).last() {
            return Reply::text(result["content"].as_str().unwrap_or_default());
        }
        let name = tool.lock().map(|name| name.clone()).unwrap_or_default();
        let arguments = if name == "git_commit" {
            json!({"message": "Tool commit"})
        } else {
            json!({})
        };
        Reply::tool_call("git-call", &name, arguments)
    });
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    repository(&repo)?;
    let (agent, readonly) = (new_id(), new_id());
    let config = ServerConfig::new()
        .model(&model)
        .workspace(&agent, &repo, true)
        .workspace(&readonly, &repo, false);
    let mut app = root.start(config).await?;
    let managed = new_id();
    for id in [&agent, &readonly, &managed] {
        app.post_expect(
            "/api/agents",
            json!({"runtime": "api", "id": id, "name": "Git fixture", "model": "fixture",
                "instructions": "Help"}),
            201,
        )
        .await?;
    }
    let path = format!("/api/agents/{agent}/git");
    let turns = format!("/api/agents/{agent}/turns");
    ensure!(
        app.get(&path).await?["isRepo"] == true,
        "workspace is not a repo"
    );
    ensure!(
        app.get(&format!("/api/agents/{managed}/git")).await? == json!({"isRepo": false}),
        "managed workspace"
    );
    let foreign = app
        .client()?
        .get(app.url(&path))
        .header("origin", "https://foreign.invalid")
        .send()
        .await?;
    ensure!(
        foreign.status() == 403,
        "foreign origin: {}",
        foreign.status()
    );
    for query in [
        "/diff?path=../private",
        "/diff?path=note.txt&path=note.txt",
        "/log?limit=51",
        "?fetch=1",
    ] {
        app.get_expect(&format!("{path}{query}"), 400).await?;
    }
    let row = send(&app, &turns).await?;
    ensure!(row["status"] == "done", "git turn: {row}");
    ensure!(
        used(&row, "git_status"),
        "git_status not used: {}",
        row["activity"]
    );
    ensure!(
        row["checkpoint"]["restorable"] == true,
        "checkpoint: {}",
        row["checkpoint"]
    );
    let first = model
        .requests()
        .first()
        .cloned()
        .ok_or("no model request")?;
    for name in [
        "git_status",
        "git_diff",
        "git_log",
        "git_commit",
        "git_create_branch",
        "git_create_worktree",
    ] {
        ensure!(
            offers(&first, name),
            "{name} not offered: {:?}",
            first.tool_names()
        );
    }
    std::fs::write(repo.join("note.txt"), "restore this")?;
    let turn = id(&row)?;
    let preview = app.get(&format!("{path}/checkpoints/{turn}")).await?;
    let command = json!({"id": new_id(), "checkpointId": turn, "digest": preview["digest"]});
    let restore = format!("{path}/checkpoints/{turn}/restore");
    let restored = app.post(&restore, command.clone()).await?;
    ensure!(restored["restored"] == true, "restore: {restored}");
    ensure!(
        std::fs::read_to_string(repo.join("note.txt"))? == "before\n",
        "checkpoint not restored"
    );
    app.restart().await?;
    std::fs::write(repo.join("note.txt"), "later")?;
    ensure!(
        app.post(&restore, command).await? == restored,
        "restore receipt"
    );
    ensure!(
        std::fs::read_to_string(repo.join("note.txt"))? == "later",
        "restore replayed after restart"
    );
    let side = app
        .post(
            &format!("/api/agents/{agent}/threads"),
            json!({"id": new_id(), "name": "Side"}),
        )
        .await?;
    ensure!(
        send(&app, &format!("/api/threads/{}/turns", id(&side)?)).await?["status"] == "done",
        "side thread turn"
    );
    *lock(&chosen)? = "git_commit".into();
    let denied = send(&app, &format!("/api/agents/{readonly}/turns")).await?;
    // #87: a harness gets an unoffered tool call back as an MCP error instead
    // of the server failing the turn; the call must not run.
    ensure!(refused(&denied), "read-only commit: {denied}");
    ensure!(
        !git(&repo, &["log", "--format=%s"])?.contains("Tool commit"),
        "read-only agent committed"
    );
    let last = model.requests().last().cloned().ok_or("no request")?;
    ensure!(!offers(&last, "git_commit"), "git_commit offered read-only");
    *lock(&chosen)? = "git_status".into();
    let managed_turn = send(&app, &format!("/api/agents/{managed}/turns")).await?;
    ensure!(
        managed_turn["status"] == "done",
        "managed turn: {managed_turn}"
    );
    ensure!(used(&managed_turn, "git_status"), "managed git_status");
    let reply: Value = serde_json::from_str(managed_turn["reply"].as_str().unwrap_or("null"))?;
    ensure!(reply == json!({"isRepo": false}), "managed reply: {reply}");
    // The gateway peer keeps its own session and log files in its working
    // directory; the turn itself must not create anything.
    let entries = app
        .get(&format!("/api/agents/{managed}/workspace/entries"))
        .await?["entries"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    ensure!(
        entries
            .iter()
            .all(|entry| entry["name"].as_str().is_some_and(|name| name
                == "fake-gateway-log.jsonl"
                || name.starts_with(".fake-gateway-"))),
        "managed entries: {}",
        app.get(&format!("/api/agents/{managed}/workspace/entries"))
            .await?
    );
    let room = app
        .post_expect(
            "/api/channels",
            json!({"id": new_id(), "name": "Team", "instructions": "Help", "members": [agent],
                "lead": agent}),
            201,
        )
        .await?;
    let room_turn = send(&app, &format!("/api/channels/{}/turns", id(&room)?)).await?;
    // 7098b86 (#87): a channel without a project uses the lead's workspace,
    // so the channel turn may read Git status (it was refused before).
    ensure!(
        room_turn["status"] == "done",
        "channel git turn: {room_turn}"
    );
    ensure!(
        used(&room_turn, "git_status"),
        "channel git_status: {room_turn}"
    );
    let last = model.requests().last().cloned().ok_or("no request")?;
    ensure!(
        offers(&last, "git_status"),
        "git_status not offered in a channel"
    );
    Ok(())
}

/// A real project is larger than a toy repository: more than a thousand
/// files and tens of megabytes, tracked and not. A turn still checkpoints it,
/// and restoring that checkpoint returns exactly the files the turn changed.
#[tokio::test]
async fn a_large_workspace_is_checkpointed_and_restored() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done"));
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    repository(&repo)?;
    for group in 0..30 {
        let folder = repo.join(format!("src/part{group}"));
        std::fs::create_dir_all(&folder)?;
        for file in 0..50 {
            std::fs::write(
                folder.join(format!("file{file}.rs")),
                format!("// part {group} file {file}\n"),
            )?;
        }
    }
    std::fs::write(
        repo.join("data.bin"),
        (0..34 * 1024 * 1024)
            .map(|byte| (byte % 251) as u8)
            .collect::<Vec<_>>(),
    )?;
    git(&repo, &["add", "--", "."])?;
    git(&repo, &["commit", "-q", "-m", "Large"])?;
    std::fs::write(repo.join("draft.txt"), "untracked before\n")?;
    let agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .workspace(&agent, &repo, true),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Large", "model": "fixture",
            "instructions": "Help"}),
        201,
    )
    .await?;
    let row = send(&app, &format!("/api/agents/{agent}/turns")).await?;
    ensure!(row["status"] == "done", "large workspace turn: {row}");
    ensure!(
        row["checkpoint"]["restorable"] == true,
        "checkpoint: {}",
        row["checkpoint"]
    );

    // The turn's changes: one edit, one new file, one removal.
    std::fs::write(repo.join("src/part3/file7.rs"), "changed\n")?;
    std::fs::write(repo.join("new.txt"), "new\n")?;
    std::fs::remove_file(repo.join("draft.txt"))?;
    let path = format!("/api/agents/{agent}/git");
    let turn = id(&row)?;
    let preview = app.get(&format!("{path}/checkpoints/{turn}")).await?;
    // The fixture gateway keeps its own files in the working directory.
    let mut files = preview["files"]
        .as_array()
        .ok_or("preview files")?
        .iter()
        .filter(|file| !file["path"].as_str().unwrap_or("").contains("fake-gateway"))
        .map(|file| {
            format!(
                "{} {}",
                file["action"].as_str().unwrap_or(""),
                file["path"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>();
    files.sort();
    ensure!(
        files
            == [
                "remove new.txt",
                "replace src/part3/file7.rs",
                "restore draft.txt"
            ],
        "preview: {preview}"
    );
    let restored = app
        .post(
            &format!("{path}/checkpoints/{turn}/restore"),
            json!({"id": new_id(), "checkpointId": turn, "digest": preview["digest"]}),
        )
        .await?;
    ensure!(restored["restored"] == true, "restore: {restored}");
    ensure!(
        std::fs::read_to_string(repo.join("src/part3/file7.rs"))? == "// part 3 file 7\n"
            && std::fs::read_to_string(repo.join("draft.txt"))? == "untracked before\n"
            && !repo.join("new.txt").exists()
            && std::fs::metadata(repo.join("data.bin"))?.len() == 34 * 1024 * 1024,
        "workspace after restore"
    );
    Ok(())
}

/// The server is killed while a queued turn's checkpoint is being saved.
/// The turn had not acted yet, so after the restart it saves its checkpoint
/// again and runs, and that checkpoint restores the folder.
#[tokio::test]
async fn a_turn_whose_checkpoint_was_cut_short_runs_after_a_restart() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done"));
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    repository(&repo)?;
    // Enough new files that saving them takes the server a few seconds.
    for group in 0..100 {
        let folder = repo.join(format!("drafts/part{group}"));
        std::fs::create_dir_all(&folder)?;
        for file in 0..200 {
            std::fs::write(
                folder.join(format!("draft{file}.txt")),
                format!("draft {group}/{file}\n"),
            )?;
        }
    }
    let agent = new_id();
    let config = ServerConfig::new()
        .model(&model)
        .workspace(&agent, &repo, true);
    let mut app = root.start(config.clone()).await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Restart", "model": "fixture",
            "instructions": "Help"}),
        201,
    )
    .await?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "Edit the drafts"}), 202)
        .await?;
    let db = Inspector::open(root.database())?;
    wait::until("the checkpoint being saved", || async {
        let saving: i64 = db.scalar(
            "SELECT count(*) FROM workspace_checkpoints WHERE turn=? AND state='prepared'",
            [&turn],
        )?;
        Ok((saving == 1).then_some(()))
    })
    .await?;
    app.crash().await?;
    ensure!(
        model.calls() == 0,
        "the turn reached the model before the kill"
    );
    app.start_stopped(config).await?;
    let row = app
        .wait_row(&turns, &turn, |row| {
            row["status"] == "done" || row["status"] == "failed"
        })
        .await?;
    ensure!(row["status"] == "done", "turn after restart: {row}");
    ensure!(
        row["checkpoint"]["restorable"] == true,
        "checkpoint: {}",
        row["checkpoint"]
    );
    ensure!(row["activity"]["notices"] == json!([]), "notices: {row}");
    std::fs::write(repo.join("drafts/part7/draft7.txt"), "changed\n")?;
    let path = format!("/api/agents/{agent}/git");
    let preview = app.get(&format!("{path}/checkpoints/{turn}")).await?;
    let restored = app
        .post(
            &format!("{path}/checkpoints/{turn}/restore"),
            json!({"id": new_id(), "checkpointId": turn, "digest": preview["digest"]}),
        )
        .await?;
    ensure!(restored["restored"] == true, "restore: {restored}");
    ensure!(
        std::fs::read_to_string(repo.join("drafts/part7/draft7.txt"))? == "draft 7/7\n",
        "draft after restore"
    );
    Ok(())
}

/// A project with thousands of files, a large file, a link and a script
/// still shows its changes, and an agent can branch it into a worktree.
#[tokio::test]
async fn a_large_project_shows_its_changes_and_gets_a_worktree() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        if let Some(result) = turn_tool_results(request).last() {
            return Reply::text(result["content"].as_str().unwrap_or_default());
        }
        Reply::tool_call(
            "worktree-call",
            "git_create_worktree",
            json!({"name": "feature/large"}),
        )
    });
    let root = TestRoot::new()?;
    let repo = root.dir("repo")?;
    repository(&repo)?;
    for group in 0..30 {
        let folder = repo.join(format!("src/part{group}"));
        std::fs::create_dir_all(&folder)?;
        for file in 0..50 {
            std::fs::write(
                folder.join(format!("file{file}.rs")),
                format!("// part {group} file {file}\n"),
            )?;
        }
    }
    let large = (0..34 * 1024 * 1024)
        .map(|byte| (byte % 251) as u8)
        .collect::<Vec<_>>();
    std::fs::write(repo.join("data.bin"), &large)?;
    std::os::unix::fs::symlink("src/part0/file0.rs", repo.join("first.rs"))?;
    std::fs::write(repo.join("run.sh"), "#!/bin/sh\necho run\n")?;
    std::fs::set_permissions(
        repo.join("run.sh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )?;
    git(&repo, &["add", "--", "."])?;
    git(&repo, &["commit", "-q", "-m", "Large"])?;
    // A build left 1,200 untracked files, and one source file changed.
    let scratch = repo.join("scratch");
    std::fs::create_dir_all(&scratch)?;
    for file in 0..1200 {
        std::fs::write(scratch.join(format!("out{file}.txt")), "built\n")?;
    }
    std::fs::write(repo.join("src/part3/file7.rs"), "changed\n")?;
    let agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .workspace(&agent, &repo, true),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Large", "model": "fixture",
            "instructions": "Help"}),
        201,
    )
    .await?;
    let path = format!("/api/agents/{agent}/git");
    let status = app.get(&path).await?;
    let listed = status["changedFiles"].as_array().map_or(0, Vec::len);
    ensure!(
        status["dirtyCount"] == 1201
            && status["untrackedCount"] == 1200
            && listed == 1000
            && status["changedFilesTruncated"] == true,
        "status: {} with {listed} files listed",
        json!({"dirty": status["dirtyCount"], "untracked": status["untrackedCount"],
            "truncated": status["changedFilesTruncated"]})
    );
    let diff = app.get(&format!("{path}/diff")).await?;
    ensure!(
        diff["text"]
            .as_str()
            .is_some_and(|text| text.contains("+changed")),
        "diff: {}",
        diff["text"]
    );

    let row = send(&app, &format!("/api/agents/{agent}/turns")).await?;
    let created: Value = serde_json::from_str(row["reply"].as_str().unwrap_or("null"))?;
    ensure!(created["created"] == true, "worktree: {row}");
    let tree = std::path::PathBuf::from(created["path"].as_str().ok_or("worktree path")?);
    ensure!(
        git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"])? == "feature/large",
        "worktree branch"
    );
    ensure!(
        std::fs::read(tree.join("data.bin"))? == large
            && std::fs::read_to_string(tree.join("src/part29/file49.rs"))?
                == "// part 29 file 49\n"
            && std::fs::read_link(tree.join("first.rs"))? == Path::new("src/part0/file0.rs")
            && std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(tree.join("run.sh"))?.permissions()
            ) & 0o100
                != 0,
        "worktree files"
    );
    // The worktree holds the commit, without the main checkout's changes.
    ensure!(
        git(&tree, &["status", "--porcelain"])?.is_empty()
            && !tree.join("scratch").exists()
            && std::fs::read_to_string(tree.join("src/part3/file7.rs"))? == "// part 3 file 7\n",
        "worktree is not a clean checkout"
    );
    Ok(())
}
