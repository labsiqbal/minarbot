//! A turn's checkpoint in folders as the owner keeps them: nested
//! repositories, odd names, rewritten refs, interrupted checkpoints, files
//! that keep changing and large files. Each turn runs, and a restore never
//! touches a file its checkpoint does not hold.

use super::super::writes::tests::{init_repository, state_at};
use super::super::writes::{command, io, Temporary};
use super::*;
use std::{fs, path::PathBuf};

struct Fixture {
    _dir: Temporary,
    workspace: PathBuf,
    data: PathBuf,
    state: AppState,
    binding: WorkspaceConfig,
}

async fn fixture() -> Result<Fixture> {
    let dir = Temporary(
        std::env::temp_dir().join(format!("minarbot-checkpoints-{}", uuid::Uuid::new_v4())),
    );
    io(fs::create_dir(&dir.0))?;
    let workspace = dir.0.join("repo");
    let data = dir.0.join("data");
    io(fs::create_dir(&data))?;
    init_repository(&workspace).await?;
    let state = state_at(&data)?;
    let agent = uuid::Uuid::new_v4().to_string();
    db(&state, |db| {
        crate::turns::notices::initialize(db)?;
        db.execute(
            "INSERT INTO agents(id,name,model,instructions) VALUES(?,'Fixture','','')",
            [&agent],
        )?;
        Ok(())
    })?;
    let binding = WorkspaceConfig {
        agent,
        directory: workspace.clone(),
        write: true,
        managed: false,
    };
    Ok(Fixture {
        _dir: dir,
        workspace,
        data,
        state,
        binding,
    })
}

impl Fixture {
    /// A queued turn of the fixture's agent.
    fn turn(&self) -> Result<String> {
        let turn = uuid::Uuid::new_v4().to_string();
        db(&self.state, |db| {
            db.execute(
                "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,'','queued','')",
                [&turn, &self.binding.agent],
            )?;
            Ok(())
        })?;
        Ok(turn)
    }

    fn notices(&self, turn: &str) -> Result<Vec<String>> {
        db(&self.state, |db| {
            Ok(rows(
                db,
                "SELECT text FROM turn_notices WHERE turn=? ORDER BY rowid",
                [turn],
            )?
            .iter()
            .map(|row| text(row, "text").to_owned())
            .collect())
        })
    }

    fn checkpoint(&self, turn: &str) -> Result<Value> {
        db(&self.state, |db| {
            one(
                db,
                "SELECT * FROM workspace_checkpoints WHERE turn=?",
                [turn],
            )
        })?
        .ok_or_else(|| error(404, "no checkpoint row"))
    }

    async fn restore(&self, turn: &str) -> Result<Value> {
        let preview = preview(&self.state, &self.binding, turn).await?;
        let request = json!({"checkpointId":turn,"digest":preview["digest"]});
        restore(
            &self.state,
            &self.binding,
            &uuid::Uuid::new_v4().to_string(),
            &request,
        )
        .await
    }
}

fn read(path: PathBuf) -> Result<Vec<u8>> {
    io(fs::read(path))
}

/// Case 1: `git clone`, `git init` or `git worktree add` inside the folder,
/// and names Minarbot cannot write back.
#[tokio::test]
async fn a_nested_repository_and_unusual_names_never_stop_a_turn() -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let f = fixture().await?;
    let inner = f.workspace.join("inner");
    io(fs::create_dir(&inner))?;
    command(&inner, &args(&["init", "-q", "--template="]), &[], &[]).await?;
    io(fs::write(
        inner.join("file"),
        "inside the nested repository\n",
    ))?;
    io(fs::write(f.workspace.join("back\\slash"), "x"))?;
    io(fs::write(f.workspace.join("control\u{1}"), "x"))?;
    io(fs::write(
        f.workspace
            .join(std::ffi::OsStr::from_bytes(b"latin1-\xe9")),
        "x",
    ))?;
    io(fs::write(f.workspace.join("draft"), "draft before\n"))?;
    let turn = f.turn()?;
    let saved = capture(&f.state, &f.binding, &turn)
        .await?
        .ok_or_else(|| error(500, "no checkpoint"))?;
    assert_eq!(saved["state"], "done");
    let (left, count) = left_out(&saved);
    assert_eq!(count, 3, "{left:?}");
    assert!(left.iter().all(|file| file.reason == Reason::Name));
    assert!(left.iter().all(|file| !file.path.starts_with("inner")));
    let notices = f.notices(&turn)?;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].starts_with("Checkpoint left out 3 files: ")
            && notices[0].contains("unsupported name"),
        "{notices:?}"
    );
    // The Git panel and the agent's git_status still work and list them.
    let status = super::super::status(Some(&f.binding)).await?;
    assert!(status["changedFiles"]
        .as_array()
        .is_some_and(|files| files.iter().any(|file| file["path"] == "inner/")));
    super::super::diff(&f.binding, None).await?;
    // A restore brings back what the checkpoint holds and leaves the rest.
    io(fs::write(f.workspace.join("draft"), "draft after\n"))?;
    io(fs::write(
        inner.join("file"),
        "changed in the nested repository\n",
    ))?;
    let restored = f.restore(&turn).await?;
    assert_eq!(restored["restored"], true, "{restored}");
    assert_eq!(read(f.workspace.join("draft"))?, b"draft before\n");
    assert_eq!(
        read(inner.join("file"))?,
        b"changed in the nested repository\n"
    );
    assert!(f.workspace.join("back\\slash").exists());
    assert!(f.workspace.join("control\u{1}").exists());
    Ok(())
}

/// Case 2: once a folder has more than 50 checkpoints, the oldest are pruned;
/// a ref the owner removed or moved (a fresh clone, rewritten refs) does not
/// fail the turn, and its row is never tried again.
#[tokio::test]
async fn a_missing_or_moved_old_checkpoint_ref_is_pruned_without_failing() -> Result<()> {
    let f = fixture().await?;
    let head = output(&f.workspace, &["rev-parse", "HEAD"], &[]).await?;
    let old: Vec<String> = (0..KEPT)
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    for (index, id) in old.iter().enumerate() {
        let reference = format!("refs/minarbot/checkpoints/{id}");
        db(&f.state, |db| {
            db.execute(
                "INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES(?,?,?,?,?,'done',?)",
                rusqlite::params![id, f.binding.agent, f.workspace.to_str(), reference, head, index as i64 - 100],
            )?;
            Ok(())
        })?;
    }
    // The oldest ref is gone; the next one names another commit.
    command(
        &f.workspace,
        &args(&["commit", "-q", "--allow-empty", "-m", "Moved"]),
        &[],
        &[],
    )
    .await?;
    let moved = output(&f.workspace, &["rev-parse", "HEAD"], &[]).await?;
    command(
        &f.workspace,
        &args(&[
            "update-ref",
            &format!("refs/minarbot/checkpoints/{}", old[1]),
            &moved,
        ]),
        &[],
        &[],
    )
    .await?;
    for id in &old[2..] {
        command(
            &f.workspace,
            &args(&[
                "update-ref",
                &format!("refs/minarbot/checkpoints/{id}"),
                &head,
            ]),
            &[],
            &[],
        )
        .await?;
    }
    for round in 0..2 {
        let turn = f.turn()?;
        let saved = capture(&f.state, &f.binding, &turn).await?;
        assert!(
            saved.is_some_and(|row| row["state"] == "done"),
            "round {round}"
        );
        assert!(f.notices(&turn)?.is_empty());
    }
    for id in &old[..2] {
        assert_eq!(f.checkpoint(id)?["state"], "pruned");
    }
    // A moved ref is the owner's now: pruning leaves it alone.
    assert_eq!(
        output(
            &f.workspace,
            &[
                "rev-parse",
                &format!("refs/minarbot/checkpoints/{}", old[1])
            ],
            &[]
        )
        .await?,
        moved
    );
    let done: i64 = db(&f.state, |db| {
        Ok(db.query_row(
            "SELECT count(*) FROM workspace_checkpoints WHERE state='done'",
            [],
            |row| row.get(0),
        )?)
    })?;
    assert_eq!(done, KEPT as i64);
    Ok(())
}

/// Case 3: the server stopped while a queued turn's checkpoint was saved.
/// The turn never acted, so its checkpoint is taken again; a turn that did
/// act runs on without one and says so.
#[tokio::test]
async fn a_checkpoint_cut_short_before_the_turn_acted_is_taken_again() -> Result<()> {
    let f = fixture().await?;
    let turn = f.turn()?;
    // A checkpoint cut short after its ref was written, before its row was.
    let head = output(&f.workspace, &["rev-parse", "HEAD"], &[]).await?;
    let reference = format!("refs/minarbot/checkpoints/{turn}");
    command(
        &f.workspace,
        &args(&["update-ref", &reference, &head]),
        &[],
        &[],
    )
    .await?;
    db(&f.state, |db| {
        db.execute(
            "INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES(?,?,?,?,NULL,'prepared',0)",
            rusqlite::params![turn, f.binding.agent, f.workspace.to_str(), reference],
        )?;
        Ok(())
    })?;
    drop(f.state);
    let f = Fixture {
        state: state_at(&f.data)?,
        ..f
    };
    assert_eq!(f.checkpoint(&turn)?["state"], "uncertain");
    io(fs::write(f.workspace.join("note"), "before the turn\n"))?;
    let saved = capture(&f.state, &f.binding, &turn)
        .await?
        .ok_or_else(|| error(500, "no checkpoint"))?;
    assert_eq!(saved["state"], "done");
    assert_ne!(text(&saved, "hash"), head);
    assert!(f.notices(&turn)?.is_empty());
    io(fs::write(f.workspace.join("note"), "after the turn\n"))?;
    assert_eq!(f.restore(&turn).await?["restored"], true);
    assert_eq!(read(f.workspace.join("note"))?, b"before the turn\n");

    // This turn acted before its checkpoint was lost: it runs without one.
    let acted = f.turn()?;
    db(&f.state, |db| {
        db.execute(
            "INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES(?,?,?,?,NULL,'uncertain',0)",
            rusqlite::params![acted, f.binding.agent, f.workspace.to_str(), format!("refs/minarbot/checkpoints/{acted}")],
        )?;
        db.execute(
            "INSERT INTO provider_calls(turn,agent,model,origin,purpose,phase,family,account,status,created) VALUES(?,?,'fixture','local-harness','completion','answer','codex','','interrupted','')",
            [&acted, &f.binding.agent],
        )?;
        Ok(())
    })?;
    for _ in 0..2 {
        assert!(capture(&f.state, &f.binding, &acted).await?.is_none());
    }
    assert_eq!(f.checkpoint(&acted)?["state"], "uncertain");
    assert_eq!(
        f.notices(&acted)?,
        ["No checkpoint for this turn: its checkpoint did not finish."]
    );
    Ok(())
}

/// Case 4: a log, a database or an autosave that keeps changing while the
/// checkpoint reads it. The checkpoint leaves it out after a few reads, and
/// a restore never writes or deletes it.
#[tokio::test]
async fn a_file_that_keeps_changing_is_left_out_and_never_restored() -> Result<()> {
    use std::io::Write;
    let f = fixture().await?;
    let log = f.workspace.join("server.log");
    io(fs::write(&log, vec![b'.'; 4 * 1024 * 1024]))?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (log, stop) = (log.clone(), stop.clone());
        io(crate::supervisor::thread(
            "changing file",
            move || -> std::io::Result<()> {
                let mut file = fs::OpenOptions::new().append(true).open(log)?;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    file.write_all(b"request served\n")?;
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
                Ok(())
            },
        ))?
    };
    let turn = f.turn()?;
    let saved = capture(&f.state, &f.binding, &turn).await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let written = writer.join().map_err(|_| Failure::storage())?;
    io(written)?;
    let saved = saved?.ok_or_else(|| error(500, "no checkpoint"))?;
    assert_eq!(
        left_out(&saved).0,
        [Left {
            path: "server.log".into(),
            reason: Reason::Changing
        }]
    );
    assert_eq!(
        f.notices(&turn)?,
        ["Checkpoint left out 1 file: server.log (kept changing)"]
    );
    let held = tree(&repository(&f.binding, true).await?, text(&saved, "hash")).await?;
    assert!(held.iter().all(|entry| entry.path != "server.log"));
    // Neither restored nor deleted, and the preview says so.
    io(fs::write(&log, "rotated\n"))?;
    io(fs::write(f.workspace.join("note"), "changed\n"))?;
    let preview = preview(&f.state, &f.binding, &turn).await?;
    assert_eq!(
        preview["files"],
        json!([{"path":"note","action":"replace"}])
    );
    assert_eq!(preview["leftOutCount"], 1);
    assert_eq!(
        preview["leftOut"],
        json!([{"path":"server.log","reason":"kept changing"}])
    );
    assert_eq!(f.restore(&turn).await?["restored"], true);
    assert_eq!(read(f.workspace.join("note"))?, b"original\n");
    assert_eq!(read(log)?, b"rotated\n");
    Ok(())
}

/// Case 6: a file larger than a checkpoint stores is left out instead of
/// being copied into the repository on every change. A restore still saves
/// every file it overwrites first, whatever its size.
#[tokio::test]
async fn a_large_new_file_is_left_out_and_a_restore_still_saves_what_it_overwrites() -> Result<()> {
    let f = fixture().await?;
    let large = vec![
        b'x';
        usize::try_from(super::super::snapshot::FILE_LIMIT)
            .map_err(|_| Failure::storage())?
            + 1
    ];
    io(fs::write(f.workspace.join("dump.bin"), &large))?;
    let turn = f.turn()?;
    let saved = capture(&f.state, &f.binding, &turn)
        .await?
        .ok_or_else(|| error(500, "no checkpoint"))?;
    assert_eq!(
        left_out(&saved).0,
        [Left {
            path: "dump.bin".into(),
            reason: Reason::Large
        }]
    );
    assert_eq!(
        f.notices(&turn)?,
        ["Checkpoint left out 1 file: dump.bin (too large)"]
    );
    // The turn grows a tracked file past the limit; a restore saves it first.
    // The left-out file is neither restored nor deleted.
    io(fs::write(f.workspace.join("note"), &large))?;
    io(fs::write(f.workspace.join("dump.bin"), "replaced dump\n"))?;
    let preview = preview(&f.state, &f.binding, &turn).await?;
    assert_eq!(
        preview["files"],
        json!([{"path":"note","action":"replace"}])
    );
    assert_eq!(
        preview["leftOut"],
        json!([{"path":"dump.bin","reason":"too large"}])
    );
    let restored = f.restore(&turn).await?;
    assert_eq!(restored["restored"], true, "{restored}");
    assert_eq!(read(f.workspace.join("note"))?, b"original\n");
    assert_eq!(read(f.workspace.join("dump.bin"))?, b"replaced dump\n");
    let undo = text(&restored, "safetyCheckpoint").to_owned();
    assert_eq!(f.restore(&undo).await?["restored"], true);
    assert_eq!(read(f.workspace.join("note"))?, large);
    Ok(())
}

/// Two turns side by side in one folder: whichever is restored, the preview
/// names the other's work, and a restore confirmed before more work started
/// is refused. A turn in another worktree is not named.
#[tokio::test]
async fn a_restore_names_the_other_turns_whose_work_it_undoes() -> Result<()> {
    let f = fixture().await?;
    let (first, second) = (f.turn()?, f.turn()?);
    db(&f.state, |db| {
        db.execute_batch(
            "INSERT INTO channels(id,name,instructions) VALUES('design','Design',''),('build','Build','')",
        )?;
        for (turn, channel) in [(&first, "design"), (&second, "build")] {
            db.execute(
                "UPDATE turns SET channel=?,status='running' WHERE id=?",
                [channel, turn],
            )?;
        }
        Ok(())
    })?;
    capture(&f.state, &f.binding, &first).await?;
    io(fs::write(f.workspace.join("note"), "first\n"))?;
    capture(&f.state, &f.binding, &second).await?;
    io(fs::write(f.workspace.join("other"), "second\n"))?;
    let finish = |turn: &str| {
        db(&f.state, |db| {
            let now = crate::data::iso(db, crate::config::now())?;
            db.execute("INSERT INTO provider_calls(turn,agent,model,origin,purpose,phase,family,account,status,created,finished) VALUES(?,?,'fixture','local-harness','completion','answer','codex','','received',?,?)", [turn, &f.binding.agent, &now, &now])?;
            db.execute("UPDATE turns SET status='done' WHERE id=?", [turn])?;
            Ok(())
        })
    };
    finish(&first)?;
    finish(&second)?;
    let named = |conversation: &str| json!([{"agent":"Fixture","conversation":conversation}]);
    let earlier = preview(&f.state, &f.binding, &first).await?;
    assert_eq!(earlier["others"], named("Build"));
    assert_eq!(earlier["files"].as_array().map(Vec::len), Some(2));
    // The first turn was still writing when the second one's was saved.
    let later = preview(&f.state, &f.binding, &second).await?;
    assert_eq!(later["others"], named("Design"));

    // Work that starts after the preview makes the confirmation stale, even
    // before it changes a file.
    // It is in a conversation the preview already names.
    let third = f.turn()?;
    db(&f.state, |db| {
        db.execute("UPDATE turns SET channel='build' WHERE id=?", [&third])?;
        Ok(())
    })?;
    capture(&f.state, &f.binding, &third).await?;
    let stale = restore(
        &f.state,
        &f.binding,
        &uuid::Uuid::new_v4().to_string(),
        &json!({"checkpointId":first,"digest":earlier["digest"]}),
    )
    .await?;
    assert!(
        text(&stale, "error").starts_with("Workspace changed after confirmation."),
        "{stale}"
    );
    assert_eq!(read(f.workspace.join("other"))?, b"second\n");

    // A worktree beside the folder keeps its files apart.
    let beside = f._dir.0.join("beside");
    let path = beside.to_str().ok_or_else(Failure::storage)?;
    command(
        &f.workspace,
        &args(&["worktree", "add", "-q", "--detach", path]),
        &[],
        &[],
    )
    .await?;
    let elsewhere = WorkspaceConfig {
        agent: f.binding.agent.clone(),
        directory: beside.clone(),
        write: true,
        managed: false,
    };
    let apart = f.turn()?;
    capture(&f.state, &elsewhere, &apart).await?;
    assert_eq!(
        preview(&f.state, &elsewhere, &apart).await?["others"],
        json!([])
    );
    Ok(())
}

/// A folder that is not usable as a repository still runs its turn, and the
/// conversation says there is no checkpoint.
#[tokio::test]
async fn a_folder_git_cannot_read_runs_without_a_checkpoint() -> Result<()> {
    let f = fixture().await?;
    let index = f.workspace.join(".git/index");
    io(fs::remove_file(&index))?;
    io(std::os::unix::fs::symlink("/dev/null", &index))?;
    let turn = f.turn()?;
    assert!(capture(&f.state, &f.binding, &turn).await?.is_none());
    assert_eq!(
        f.notices(&turn)?,
        ["No checkpoint for this turn: git index must be a regular file."]
    );
    Ok(())
}
