//! A backup restores to a working Minarbot: stored secrets keep working (or
//! are cleared for re-entry), agent files and their checkpoints come along to
//! the new folder, older backups still restore, and a missing key file is
//! reported instead of replaced. The server keeps answering while a backup is
//! taken.

use minarbot_testkit::{
    backup,
    http_stub::{HttpStub, StubResponse},
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const PROVIDER_KEY: &str = "sk-backup-provider-key";

async fn models_stub() -> Result<HttpStub> {
    HttpStub::start(|request| {
        if request.header("authorization") == Some(&format!("Bearer {PROVIDER_KEY}")) {
            StubResponse::json(&json!({"object": "list", "data": [{"id": "fixture-model"}]}))
        } else {
            StubResponse::status(401)
        }
    })
    .await
}

async fn provider_instance(app: &Server, stub: &HttpStub, instance: &str) -> Result<Value> {
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": instance, "kind": "openai-compatible",
        "displayName": instance, "enabled": true,
        "environment": [
            {"name": "OPENAI_BASE_URL", "value": format!("{}/v1", stub.origin()), "secret": false},
            {"name": "OPENAI_API_KEY", "value": PROVIDER_KEY, "secret": true}
        ]}),
        201,
    )
    .await
}

async fn test_instance(app: &Server, instance: &str) -> Result<minarbot_testkit::http::Reply> {
    app.call(
        minarbot_testkit::http::Method::POST,
        &format!("/api/provider-instances/{instance}/test"),
        Some(json!({"id": new_id(), "instanceId": instance})),
    )
    .await
}

#[tokio::test]
async fn restored_backup_uses_its_provider_key_and_agent_files() -> Result<()> {
    let stub = models_stub().await?;
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    provider_instance(&app, &stub, "keyed").await?;
    let agent = new_id();
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Keeper", "model": "fixture", "instructions": "Help."}),
        201,
    )
    .await?;
    let managed = root.path().join("data/agent-workspaces").join(&agent);
    std::fs::create_dir_all(&managed)?;
    std::fs::write(managed.join("notes.txt"), "kept across machines")?;

    let restored = backup::restore_into_new_root(&app).await?;
    let copy = restored.start(ServerConfig::new()).await?;
    let mut problems = Vec::new();
    let tested = test_instance(&copy, "keyed").await?;
    if !(tested.status == 200 && tested.body["ok"] == true) {
        problems.push(format!("provider key: {} {}", tested.status, tested.body));
    }
    let file = copy
        .call(
            minarbot_testkit::http::Method::GET,
            &format!("/api/agents/{agent}/workspace/file?path=notes.txt"),
            None,
        )
        .await?;
    if file.body["text"] != "kept across machines" {
        problems.push(format!("agent file: {} {}", file.status, file.body));
    }
    ensure!(problems.is_empty(), "after restore: {problems:?}");
    Ok(())
}

#[tokio::test]
async fn a_missing_provider_key_file_is_reported_not_replaced() -> Result<()> {
    let stub = models_stub().await?;
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    provider_instance(&app, &stub, "first").await?;
    app.shutdown().await?;
    let key = root.path().join("data/state.sqlite.provider-key");
    std::fs::remove_file(&key)?;
    app.restart().await?;
    let second = app
        .call(
            minarbot_testkit::http::Method::POST,
            "/api/provider-instances",
            Some(json!({"id": new_id(), "instanceId": "second", "kind": "openai-compatible",
                "displayName": "second", "enabled": true,
                "environment": [
                    {"name": "OPENAI_BASE_URL", "value": format!("{}/v1", stub.origin()), "secret": false},
                    {"name": "OPENAI_API_KEY", "value": PROVIDER_KEY, "secret": true}
                ]})),
        )
        .await?;
    ensure!(
        second.status == 409
            && second.body["error"]
                .as_str()
                .is_some_and(|message| message.contains("state.sqlite.provider-key")),
        "save without the key file: {} {}",
        second.status,
        second.body
    );
    ensure!(!key.exists(), "a new provider key file was created");
    let first = test_instance(&app, "first").await?;
    ensure!(
        first.status == 409
            && first.body["error"]
                .as_str()
                .is_some_and(|message| message.contains("state.sqlite.provider-key")),
        "use without the key file: {} {}",
        first.status,
        first.body
    );
    Ok(())
}

fn git(folder: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Keeper",
            "-c",
            "user.email=keeper@example.test",
        ])
        .args(args)
        .current_dir(folder)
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
    Ok(())
}

/// A checkpoint taken in an agent's folder restores in the restored copy,
/// whose data folder is somewhere else.
#[tokio::test]
async fn agent_checkpoints_work_in_the_restored_folder() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done"));
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = new_id();
    app.post_expect(
        "/api/agents",
        json!({"runtime": "api", "id": agent, "name": "Keeper", "model": "fixture", "instructions": "Help."}),
        201,
    )
    .await?;
    let managed = root.path().join("data/agent-workspaces").join(&agent);
    std::fs::create_dir_all(&managed)?;
    git(&managed, &["init", "-q", "--initial-branch=main"])?;
    std::fs::write(managed.join("note.txt"), "before\n")?;
    git(&managed, &["add", "--", "note.txt"])?;
    git(&managed, &["commit", "-q", "-m", "Initial"])?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "Work"}), 202)
        .await?;
    let row = app
        .wait_row(&turns, &turn, |row| {
            row["status"] == "done" || row["status"] == "failed"
        })
        .await?;
    ensure!(row["checkpoint"]["restorable"] == true, "checkpoint: {row}");

    let restored = backup::restore_into_new_root(&app).await?;
    ensure!(restored.path() != root.path(), "the same folder");
    let mut copy = restored.start(ServerConfig::new().model(&model)).await?;
    let moved = restored.path().join("data/agent-workspaces").join(&agent);
    std::fs::write(moved.join("note.txt"), "changed\n")?;
    let checkpoint = format!("/api/agents/{agent}/git/checkpoints/{turn}");
    let preview = copy.get(&checkpoint).await?;
    let back = copy
        .post(
            &format!("{checkpoint}/restore"),
            json!({"id": new_id(), "checkpointId": turn, "digest": preview["digest"]}),
        )
        .await?;
    ensure!(back["restored"] == true, "restore checkpoint: {back}");
    ensure!(
        std::fs::read_to_string(moved.join("note.txt"))? == "before\n",
        "the checkpoint did not restore the file"
    );
    ensure!(
        std::fs::read_to_string(managed.join("note.txt"))? == "before\n",
        "the original folder changed"
    );
    copy.shutdown().await?;
    let stale = old_paths(&restored.database(), &root.path().to_string_lossy())?;
    ensure!(
        stale.is_empty(),
        "stored paths still in the old folder: {stale:?}"
    );
    Ok(())
}

/// Every `table.column` of the database at `database` holding text under `old`.
fn old_paths(database: &Path, old: &str) -> Result<Vec<String>> {
    let db = minarbot_testkit::db::Inspector::open(database)?;
    let mut found = Vec::new();
    for table in db.rows("SELECT name FROM sqlite_schema WHERE type='table'", [])? {
        let table = table["name"].as_str().unwrap_or_default().to_owned();
        for column in db.rows(
            &format!("SELECT name FROM pragma_table_info('{table}')"),
            [],
        )? {
            let column = column["name"].as_str().unwrap_or_default().to_owned();
            let hits: i64 = db.scalar(
                &format!("SELECT count(*) FROM \"{table}\" WHERE instr(CAST(\"{column}\" AS TEXT), ?1)>0"),
                [old],
            )?;
            if hits > 0 {
                found.push(format!("{table}.{column} ({hits})"));
            }
        }
    }
    Ok(found)
}

/// A backup stores links as links and leaves out what lies outside the agent
/// folders, such as the engines' sign-ins; the backup screen says so.
#[tokio::test]
async fn a_backup_keeps_links_and_leaves_out_engine_homes() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let agent = new_id();
    let outside = root.path().join("outside-secret.txt");
    std::fs::write(&outside, "outside the data folder 7f3a")?;
    let managed = root.path().join("data/agent-workspaces").join(&agent);
    std::fs::create_dir_all(&managed)?;
    std::fs::write(managed.join("kept.txt"), "kept")?;
    std::os::unix::fs::symlink(&outside, managed.join("link"))?;
    let home = root.path().join("data/state.sqlite.harness-homes/codex");
    std::fs::create_dir_all(&home)?;
    std::fs::write(home.join("auth.json"), "engine sign-in 9c1d")?;

    let summary = app.get("/api/backup").await?;
    ensure!(
        summary["agentFiles"]["files"] == 1
            && summary["databaseBytes"]
                .as_u64()
                .is_some_and(|bytes| bytes > 0)
            && summary["leavesOut"].as_array().is_some_and(|items| items
                .iter()
                .any(|item| item.as_str().is_some_and(|item| item.contains("sign-ins")))),
        "summary: {summary}"
    );
    let bytes = backup::download(&app).await?;
    let text = String::from_utf8_lossy(&bytes);
    ensure!(
        !text.contains("7f3a") && !text.contains("9c1d"),
        "the backup holds a file from outside the agent folders"
    );
    let restored = TestRoot::new()?;
    let file = restored.path().join("backup.tar");
    std::fs::write(&file, &bytes)?;
    backup::restore_workspace(&file, &restored.database()).await?;
    let moved = restored.path().join("data/agent-workspaces").join(&agent);
    ensure!(
        std::fs::read_to_string(moved.join("kept.txt"))? == "kept"
            && std::fs::read_link(moved.join("link"))? == outside
            && !restored
                .path()
                .join("data/state.sqlite.harness-homes")
                .exists(),
        "restored folders"
    );
    Ok(())
}

/// A database-only backup from an earlier Minarbot restores, and the secrets
/// whose keys it never held are listed for re-entry instead of failing.
#[tokio::test]
async fn an_older_database_backup_restores_and_asks_for_its_secrets() -> Result<()> {
    let stub = models_stub().await?;
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    provider_instance(&app, &stub, "keyed").await?;
    app.shutdown().await?;
    let file = root.path().join("older.sqlite");
    backup::workspace_snapshot(&root.database(), &file)?;
    let restored = TestRoot::new()?;
    let result = backup::restore_workspace(&file, &restored.database()).await?;
    ensure!(
        result["keys"] == "left out" && result["reenter"] == json!(["keyed: OPENAI_API_KEY"]),
        "restore: {result}"
    );
    let copy = restored.start(ServerConfig::new()).await?;
    let tested = test_instance(&copy, "keyed").await?;
    ensure!(
        tested.status == 409
            && tested.body["error"]
                .as_str()
                .is_some_and(|error| error.contains("Enter it again")),
        "older backup: {} {}",
        tested.status,
        tested.body
    );
    Ok(())
}

/// A backup from a newer Minarbot is refused with what to do about it.
#[tokio::test]
async fn a_backup_from_a_newer_minarbot_is_refused() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let mut bytes = backup::download(&app).await?;
    let current = br#""version":2"#;
    let at = bytes
        .windows(current.len() + 1)
        .position(|window| window.starts_with(current) && !window[current.len()].is_ascii_digit())
        .ok_or("no format version in the manifest")?;
    bytes[at + current.len() - 1] = b'9';
    let restored = TestRoot::new()?;
    let file = restored.path().join("newer.tar");
    std::fs::write(&file, &bytes)?;
    let (code, result) = backup::restore_attempt(
        &file,
        &restored.database(),
        backup::Passphrase::Given(backup::PASSPHRASE),
    )
    .await?;
    ensure!(
        code != 0
            && result["error"]
                == "This backup was made by a newer Minarbot (backup format 9). Update Minarbot, then restore it.",
        "newer backup: {result}"
    );
    Ok(())
}

/// Takes a backup and counts its bytes as they arrive, without keeping them.
async fn streamed_backup(app: &Server) -> Result<usize> {
    let prepared = app
        .post_expect(
            "/api/backup",
            json!({"id": new_id(), "confirmed": true, "passphrase": backup::PASSPHRASE}),
            200,
        )
        .await?;
    let link = prepared["download"].as_str().ok_or("download link")?;
    let mut response = app.client()?.get(app.url(link)).send().await?;
    ensure!(response.status() == 200, "download: {}", response.status());
    let mut size = 0;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len();
    }
    Ok(size)
}

/// Requests keep being answered while a backup copies a large database: the
/// longest wait is under a tenth of the backup's time, where a copy that held
/// the database for its whole length stalls them for most of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_answers_while_a_backup_is_taken() -> Result<()> {
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().real_clock()).await?;
    app.shutdown().await?;
    {
        let db = minarbot_testkit::db::Fixture::open(root.database())?;
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<48)
             INSERT INTO files(id,scope,name,digest,bytes,created)
             SELECT lower(hex(randomblob(16))),'backup','blob-'||i||'.bin',lower(hex(randomblob(32))),
                randomblob(8388608),'2026-12-14T00:00:00.000Z' FROM n;",
        )?;
    }
    app.start_stopped(ServerConfig::new().real_clock()).await?;
    let client = app.client()?;
    let url = app.url("/api/agents");
    let origin = app.origin().to_owned();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished = done.clone();
    let poller = tokio::spawn(async move {
        let mut longest = Duration::ZERO;
        let mut answered = 0u32;
        while !finished.load(std::sync::atomic::Ordering::Relaxed) {
            let started = Instant::now();
            let reply = client.get(&url).header("origin", &origin).send().await;
            if reply.is_ok_and(|reply| reply.status().is_success()) {
                answered += 1;
                longest = longest.max(started.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (longest, answered)
    });
    let started = Instant::now();
    let size = streamed_backup(&app).await?;
    let took = started.elapsed();
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let (longest, answered) = poller.await?;
    eprintln!(
        "backup of {size} bytes took {took:?}; the longest of {answered} requests took {longest:?}"
    );
    ensure!(size > 400_000_000, "backup of {size} bytes");
    ensure!(
        answered > 0 && longest * 10 < took,
        "the longest request took {longest:?} of a {took:?} backup ({answered} answered)"
    );
    Ok(())
}

/// The link a backup answers with works once, from Minarbot's own pages, and
/// no second backup starts while one waits for its download.
#[tokio::test]
async fn a_backup_link_works_once() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let take = json!({"id": new_id(), "confirmed": true, "passphrase": backup::PASSPHRASE});
    app.post_expect(
        "/api/backup",
        json!({"id": new_id(), "confirmed": true, "passphrase": "short"}),
        400,
    )
    .await?;
    let prepared = app.post_expect("/api/backup", take.clone(), 200).await?;
    let link = prepared["download"].as_str().ok_or("download link")?;
    ensure!(
        link.starts_with("/api/backup/file/") && link.len() == "/api/backup/file/".len() + 64,
        "link: {prepared}"
    );
    let mut again = take.clone();
    again["id"] = json!(new_id());
    app.post_expect("/api/backup", again, 409).await?;
    let client = app.client()?;
    let foreign = client
        .get(app.url(link))
        .header("origin", "https://example.com")
        .send()
        .await?;
    ensure!(
        foreign.status() == 403,
        "foreign page: {}",
        foreign.status()
    );
    let file = client.get(app.url(link)).send().await?;
    ensure!(
        file.status() == 200
            && file
                .headers()
                .get("content-disposition")
                .and_then(|value| value.to_str().ok())
                == Some("attachment; filename=\"minarbot-backup.tar\""),
        "download: {} {:?}",
        file.status(),
        file.headers()
    );
    let bytes = file.bytes().await?;
    ensure!(bytes.len() > 1024, "backup of {} bytes", bytes.len());
    let reused = client.get(app.url(link)).send().await?;
    ensure!(
        reused.status() == 404,
        "second download: {}",
        reused.status()
    );
    let mut next = take;
    next["id"] = json!(new_id());
    app.post_expect("/api/backup", next, 200).await?;
    Ok(())
}
