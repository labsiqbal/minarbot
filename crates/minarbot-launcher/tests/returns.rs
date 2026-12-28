//! What a return does to the owner's data when it fails, is repeated, or is cut short.
mod support;

use minarbot_launcher::{files, Result, DATABASE_NAME};
use nix::{
    sys::signal::{kill, killpg, Signal},
    unistd::Pid,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use support::*;
use tokio::process::Child;
use uuid::Uuid;

/// Rows holding `value` in the fixture's `data` table.
fn rows(database: &Path, value: &str) -> Result<i64> {
    Ok(Connection::open(database)?.query_row(
        "SELECT count(*) FROM data WHERE value=?",
        [value],
        |row| row.get(0),
    )?)
}

/// Copies of newer data a return left in `.updates`.
fn set_aside_files(f: &Fixture) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(f.data.join(".updates"))? {
        let path = entry?.path();
        if path.to_string_lossy().ends_with("-newer.sqlite") {
            found.push(path);
        }
    }
    Ok(found)
}

async fn go_back(f: &Fixture) -> Result<()> {
    let request = json!({"type":"return","id":Uuid::new_v4().to_string()});
    control(&f.socket(), &request).await?;
    Ok(())
}

/// Checks that the finished return in `status` names the data actually in place: the
/// newer data (schema 2, written by 1.0.1) is live after a failure, and only in the
/// recorded copy after a restore.
fn assert_truthful(f: &Fixture, status: &Value, context: &str) -> Result<()> {
    let back = &status["lastReturn"];
    let live = f.data.join(DATABASE_NAME);
    let copies = set_aside_files(f)?;
    let newer = |database: &Path| -> Result<bool> {
        Ok(user_version(database)? == 2 && marks(database, "1.0.1")? >= 1)
    };
    match (back["status"].as_str(), back["data"].as_str()) {
        (Some("done"), Some("restored")) => {
            let aside = PathBuf::from(back["setAside"].as_str().ok_or("missing set-aside")?);
            assert_eq!(copies, vec![aside.clone()], "{context}: {back}");
            assert!(newer(&aside)?, "{context}: the copy lacks the newer data");
            assert_eq!(
                (user_version(&live)?, marks(&live, "1.0.1")?),
                (1, 0),
                "{context}: reported restored, but the live data is not the snapshot: {back}"
            );
        }
        (Some("done"), _) | (Some("failed"), _) => {
            assert!(
                newer(&live)?,
                "{context}: reported {}/{}, but the newer data is not live: {back}",
                back["status"],
                back["data"]
            );
            assert!(back.get("setAside").is_none(), "{context}: {back}");
            assert!(copies.is_empty(), "{context}: copies left: {copies:?}");
        }
        _ => return Err(format!("{context}: unfinished return {back}").into()),
    }
    Ok(())
}

/// The scenario's two releases, compiled once: 1.0.0 opens schema 1 and listens 800 ms
/// after it opened its data, so a kill can land while it starts; 1.0.1 migrates to
/// schema 2 and marks each start.
struct Builds {
    _dir: Scratch,
    old: PathBuf,
    new: PathBuf,
}

impl Builds {
    fn new() -> Result<Self> {
        let dir = Scratch::new()?;
        let old = dir.0.join("old");
        let new = dir.0.join("new");
        compile("contract.rs", &old, "1.0.0", "healthy+schema1+wait800")?;
        compile("contract.rs", &new, "1.0.1", "healthy+schema2+mark")?;
        Ok(Self {
            _dir: dir,
            old,
            new,
        })
    }

    fn release(&self, f: &Fixture, version: &str) -> Result<Release> {
        let release = f.release(version)?;
        let binary = if version == "1.0.0" {
            &self.old
        } else {
            &self.new
        };
        fs::copy(binary, release.path.join("bin/minarbot-server"))?;
        release.seal()?;
        Ok(release)
    }
}

/// Starts the launcher in its own process group, as a service manager does, so killing
/// the group also stops its server and any backup worker.
fn start_group(f: &Fixture) -> Result<Child> {
    Ok(f.launcher(f.releases.join("current/bin/minarbot-launcher"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?)
}

async fn kill_group(mut child: Child) -> Result<()> {
    let id = child.id().ok_or("launcher already exited")?;
    killpg(Pid::from_raw(i32::try_from(id)?), Signal::SIGKILL)?;
    child.wait().await?;
    Ok(())
}

/// Where in a return the launcher is killed.
#[derive(Debug, Clone, Copy)]
enum Kill {
    /// This long after the return was requested.
    After(u64),
    /// This long after the state file first names the copy of the newer data.
    AfterSetAside(u64),
}

#[tokio::test]
async fn a_killed_return_that_restores_reports_the_data_in_place() -> Result<()> {
    let builds = Builds::new()?;
    let points = [
        Kill::After(0),
        Kill::After(40),
        Kill::After(120),
        Kill::After(300),
        Kill::After(600),
        Kill::After(1_000),
        Kill::After(1_600),
        Kill::AfterSetAside(0),
        Kill::AfterSetAside(150),
        Kill::AfterSetAside(500),
    ];
    for point in points {
        let mut f = Fixture::new(false)?;
        f.settings["trialTimeoutMs"] = json!(10_000);
        f.save()?;
        let first = builds.release(&f, "1.0.0")?;
        files::select(&f.releases, "current", &first.id)?;
        let running = start_group(&f)?;
        f.ready("1.0.0").await?;
        let next = builds.release(&f, "1.0.1")?;
        control(&f.socket(), &apply(&next)).await?;
        f.outcome("done").await?;
        f.ready("1.0.1").await?;
        go_back(&f).await?;
        match point {
            Kill::After(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            Kill::AfterSetAside(ms) => {
                until(async || {
                    Ok(state(&f)?["lastReturn"]["setAside"]
                        .is_string()
                        .then_some(()))
                })
                .await?;
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
        }
        let at_kill = state(&f)?["lastReturn"].clone();
        kill_group(running).await?;
        let restarted = start_group(&f)?;
        let status = until(async || {
            let Ok(status) = f.status().await else {
                return Ok(None);
            };
            Ok((status["lastReturn"]["status"] != "returning").then_some(status))
        })
        .await?;
        let context = format!("killed {point:?} at {at_kill}");
        assert_truthful(&f, &status, &context)?;
        let version = if status["lastReturn"]["status"] == "done" {
            "1.0.0"
        } else {
            "1.0.1"
        };
        f.ready(version).await?;
        assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_return_leaves_no_copy_and_a_later_return_keeps_newer_work() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy+schema1").await?;
    let next = update(&f, "1.0.1", "healthy+schema2+mark").await?;
    let attempt = state(&f)?["lastCommit"]["id"]
        .as_str()
        .ok_or("missing commit")?
        .to_owned();
    // The snapshot cannot be read, so restoring it fails and the newer data goes back.
    let snapshot = f.data.join(".updates").join(&attempt).join(DATABASE_NAME);
    chmod(&snapshot, 0)?;
    go_back(&f).await?;
    let failed = returned(&f, "failed").await?;
    assert_truthful(&f, &failed, "first return")?;
    f.ready(&next.version).await?;
    // The owner keeps working on 1.0.1, then goes back again.
    let live = f.data.join(DATABASE_NAME);
    Connection::open(&live)?.execute("INSERT INTO data VALUES('work between returns')", [])?;
    chmod(&snapshot, 0o600)?;
    go_back(&f).await?;
    let done = returned(&f, "done").await?;
    assert_truthful(&f, &done, "second return")?;
    let aside = PathBuf::from(done["lastReturn"]["setAside"].as_str().ok_or("no copy")?);
    assert_eq!(
        (
            rows(&live, "work between returns")?,
            rows(&aside, "work between returns")?
        ),
        (0, 1)
    );
    assert_eq!(
        aside,
        f.data.join(".updates").join(format!(
            "{}-newer.sqlite",
            done["lastReturn"]["id"].as_str().unwrap_or_default()
        )),
        "the copy is named after the return that made it"
    );
    f.ready(&first.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

/// A launcher stopped after each saved step resumes the return from it. Each case sets
/// up the data as the step leaves it: the copy holds the newer data, and the live
/// database is the newer data or the snapshot (a restore may have finished unsaved).
/// An install updated to 1.0.1 and stopped while going back, its state file saying the
/// return reached `step`: the newer data is in the return's copy, whose path is the
/// second value, and the snapshot is live when `snapshot_live`.
async fn stopped_at(
    builds: &Builds,
    step: &str,
    snapshot_live: bool,
) -> Result<(Fixture, PathBuf)> {
    let mut f = Fixture::new(false)?;
    f.settings["trialTimeoutMs"] = json!(10_000);
    f.save()?;
    let first = builds.release(&f, "1.0.0")?;
    files::select(&f.releases, "current", &first.id)?;
    let running = start_group(&f)?;
    f.ready("1.0.0").await?;
    let next = builds.release(&f, "1.0.1")?;
    control(&f.socket(), &apply(&next)).await?;
    f.outcome("done").await?;
    f.ready("1.0.1").await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());

    let mut saved = state(&f)?;
    let commit = saved["lastCommit"]["id"]
        .as_str()
        .ok_or("no commit")?
        .to_owned();
    let id = Uuid::new_v4().to_string();
    let live = f.data.join(DATABASE_NAME);
    let aside = f.data.join(".updates").join(format!("{id}-newer.sqlite"));
    fs::copy(&live, &aside)?;
    if snapshot_live {
        let snapshot = f.data.join(".updates").join(&commit).join(DATABASE_NAME);
        fs::copy(snapshot, &live)?;
    }
    saved["lastReturn"] = json!({"id": id, "commit": commit, "from": next.id,
        "to": first.id, "version": "1.0.0", "status": "returning", "automatic": false,
        "started": "2026-12-14T00:00:00.000Z", "setAside": aside, "step": step,
        "failure": "Minarbot 1.0.0 did not start: fixture"});
    files::durable(
        &f.data.join("update-state.json"),
        &serde_json::to_vec(&saved)?,
    )?;
    Ok((f, aside))
}

#[tokio::test]
async fn a_return_resumes_after_each_saved_step() -> Result<()> {
    let builds = Builds::new()?;
    let cases = [
        ("set-aside", false, "done"),
        ("set-aside", true, "done"),
        ("restored", true, "done"),
        ("reinstating", true, "failed"),
        ("reinstating", false, "failed"),
        ("reinstated", false, "failed"),
    ];
    for (step, snapshot_live, expected) in cases {
        let (f, _) = stopped_at(&builds, step, snapshot_live).await?;
        let restarted = start_group(&f)?;
        let status = returned(&f, expected).await?;
        assert_truthful(&f, &status, &format!("resumed after {step}"))?;
        if expected == "failed" {
            assert_eq!(
                status["lastReturn"]["failure"],
                "Minarbot 1.0.0 did not start: fixture"
            );
            f.ready("1.0.1").await?;
        } else {
            f.ready("1.0.0").await?;
        }
        assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    }
    Ok(())
}

/// When the newer data cannot be put back, no release starts on the snapshot, where it
/// would carry on from the data before the update. The launcher stops with the return
/// unfinished, and the next start puts the newer data back.
#[tokio::test]
async fn a_return_that_cannot_put_the_newer_data_back_starts_no_release() -> Result<()> {
    let builds = Builds::new()?;
    let (f, aside) = stopped_at(&builds, "reinstating", true).await?;
    let live = f.data.join(DATABASE_NAME);
    let spare = f.root.0.join("spare.sqlite");
    fs::rename(&aside, &spare)?;
    fs::write(&aside, b"not a database")?;

    let mut stopped = start_group(&f)?;
    let exit = tokio::time::timeout(Duration::from_secs(30), stopped.wait())
        .await
        .map_err(|_| "the launcher kept running without the newer data")??;
    assert!(!exit.success());
    let back = state(&f)?["lastReturn"].clone();
    assert_eq!(
        (back["status"].as_str(), back["step"].as_str()),
        (Some("returning"), Some("reinstating")),
        "{back}"
    );
    assert_eq!(
        (user_version(&live)?, marks(&live, "1.0.1")?),
        (1, 0),
        "a release started on the snapshot"
    );

    fs::rename(&spare, &aside)?;
    let restarted = start_group(&f)?;
    let status = returned(&f, "failed").await?;
    assert_truthful(&f, &status, "newer data put back on the next start")?;
    f.ready("1.0.1").await?;
    assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn backup_worker_exits_when_the_launcher_closes_both_pipes() -> Result<()> {
    let f = Fixture::new(false)?;
    let database = f.data.join(DATABASE_NAME);
    // Keep the worker waiting for the lease so it cannot finish on its own.
    let lock = files::sidecar(&database, ".server-lock.sqlite");
    let _lease = files::lease(&lock, "test database is busy")?;
    let mut worker = tokio::process::Command::new(BIN)
        .args(["--backup", "restore"])
        .arg(&database)
        .arg(f.data.join("snapshot.sqlite"))
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    // A killed launcher can close the diagnostic reader before the worker sees EOF.
    drop(worker.stderr.take().ok_or("missing stderr reader")?);
    drop(worker.stdin.take().ok_or("missing stdin writer")?);
    let exit = tokio::time::timeout(Duration::from_secs(3), worker.wait())
        .await
        .map_err(|_| "the worker outlived its launcher with a closed diagnostic pipe")??;
    assert_eq!(exit.code(), Some(1));
    Ok(())
}

/// Killing the launcher alone, as the desktop app does when it stops, also ends the
/// worker that is replacing the data. The next launcher then finds the database free
/// and finishes the return, instead of failing it against a worker still at work.
#[tokio::test]
async fn a_return_is_finished_after_its_launcher_alone_is_killed() -> Result<()> {
    let builds = Builds::new()?;
    let mut f = Fixture::new(false)?;
    f.settings["trialTimeoutMs"] = json!(20_000);
    f.save()?;
    // Large enough that the restore is still copying when the launcher is killed.
    Connection::open(f.data.join(DATABASE_NAME))?.execute_batch(
        "BEGIN; CREATE TABLE bulk(b BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<160)
         INSERT INTO bulk SELECT randomblob(1048576) FROM n; COMMIT;",
    )?;
    let first = builds.release(&f, "1.0.0")?;
    files::select(&f.releases, "current", &first.id)?;
    let mut running = start_group(&f)?;
    f.ready("1.0.0").await?;
    let next = builds.release(&f, "1.0.1")?;
    control(&f.socket(), &apply(&next)).await?;
    f.outcome("done").await?;
    f.ready("1.0.1").await?;
    go_back(&f).await?;
    until(async || Ok((state(&f)?["lastReturn"]["step"] == "set-aside").then_some(()))).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let group = Pid::from_raw(i32::try_from(
        running.id().ok_or("launcher already exited")?,
    )?);
    kill(group, Signal::SIGKILL)?;
    running.wait().await?;

    let restarted = start_group(&f)?;
    let status = until(async || {
        let Ok(status) = f.status().await else {
            return Ok(None);
        };
        Ok((status["lastReturn"]["status"] != "returning").then_some(status))
    })
    .await;
    // Whatever the first launcher left running goes before the outcome is judged.
    let _ = killpg(group, Signal::SIGKILL);
    let status = status?;
    assert_eq!(status["lastReturn"]["status"], "done", "{status}");
    assert_truthful(&f, &status, "launcher killed alone during the restore")?;
    f.ready("1.0.0").await?;
    assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    Ok(())
}

/// The launcher decides that data is newer than the previous release can open by the
/// schema version, so a release that fails on it with a plain SQLite error still gets
/// its snapshot back; a failure on data of the same version restores nothing.
#[tokio::test]
async fn newer_data_is_recognised_by_its_schema_version() -> Result<()> {
    let (f, first, running) = install(60_000, "healthy+schema1+opaque").await?;
    update(&f, "1.0.1", "healthy+schema2+mark").await?;
    go_back(&f).await?;
    let status = returned(&f, "done").await?;
    assert_eq!(status["lastReturn"]["data"], "restored");
    assert_truthful(&f, &status, "plain SQLite error")?;
    f.ready(&first.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());

    let (f, _first, running) = install(60_000, "healthy+schema1+refuse-marks").await?;
    let next = update(&f, "1.0.1", "healthy+schema1+mark").await?;
    go_back(&f).await?;
    let status = returned(&f, "failed").await?;
    assert_eq!(
        status["lastReturn"]["failure"],
        "Minarbot 1.0.0 did not start: Fixture cannot open marked data"
    );
    let live = f.data.join(DATABASE_NAME);
    assert_eq!(
        (user_version(&live)?, set_aside_files(&f)?.len()),
        (1, 0),
        "data of the same version is not replaced"
    );
    assert!(marks(&live, "1.0.1")? >= 1);
    f.ready(&next.version).await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    Ok(())
}

/// The launcher goes back by itself at most once per update: when that return fails and
/// the new server stops again inside the window, the launcher stops instead of trying
/// again.
#[tokio::test]
async fn an_automatic_return_that_fails_is_not_tried_again() -> Result<()> {
    let (f, _first, mut running) = install(60_000, "healthy+schema1").await?;
    update(&f, "1.0.1", "healthy+schema2+mark+crash4000").await?;
    // Without the snapshot, the previous release cannot get data it opens.
    let commit = state(&f)?["lastCommit"]["id"]
        .as_str()
        .ok_or("missing commit")?
        .to_owned();
    fs::remove_dir_all(f.data.join(".updates").join(&commit))?;
    let exit = tokio::time::timeout(WAIT, running.wait()).await??;
    assert!(!exit.success());
    let mut log = String::new();
    if let Some(mut stderr) = running.stderr.take() {
        tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut log).await?;
    }
    assert!(
        log.trim_end()
            .ends_with("[minarbot-launcher] Managed server exited."),
        "{log}"
    );
    let saved = state(&f)?;
    let back = &saved["lastReturn"];
    assert_eq!(
        (&back["status"], &back["automatic"]),
        (&json!("failed"), &json!(true))
    );
    assert_eq!(saved["current"], saved["lastCommit"]["target"]);
    // The new release ran twice: its update, then again after the return failed.
    assert_eq!(marks(&f.data.join(DATABASE_NAME), "1.0.1")?, 2);
    Ok(())
}

/// `--return` while the service's launcher is still going back at start-up says so,
/// instead of calling that launcher unresponsive.
#[tokio::test]
async fn command_line_reports_a_launcher_busy_going_back() -> Result<()> {
    // 1.0.0 takes 8 s to listen, so the resumed return below keeps the launcher busy.
    let (f, first, running) = install(60_000, "healthy+wait8000").await?;
    let next = update(&f, "1.0.1", "healthy").await?;
    assert!(terminate(running, Signal::SIGTERM).await?.success());
    let mut saved = state(&f)?;
    saved["lastReturn"] = json!({"id": Uuid::new_v4().to_string(),
        "commit": saved["lastCommit"]["id"], "from": next.id, "to": first.id,
        "version": "1.0.0", "status": "returning", "automatic": false,
        "started": "2026-12-14T00:00:00.000Z"});
    files::durable(
        &f.data.join("update-state.json"),
        &serde_json::to_vec(&saved)?,
    )?;
    let restarted = f.start(BIN)?;
    until(async || Ok(f.data.join("launcher-socket").exists().then_some(()))).await?;
    let started = std::time::Instant::now();
    let output = cli(&f, Path::new(BIN), &["--return"])?;
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "[minarbot-launcher] Minarbot is already going back to the previous version. Check Settings > Updates when it opens.\n"
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    returned(&f, "done").await?;
    f.ready(&first.version).await?;
    assert!(terminate(restarted, Signal::SIGTERM).await?.success());
    Ok(())
}
