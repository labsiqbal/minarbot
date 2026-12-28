//! Checkpoints: a workspace's files saved before each turn, and restoring
//! them. A checkpoint holds the regular files Git lists, tracked or not,
//! except ignored ones; links, folders, submodules and nested repositories
//! stay out by design. Files it should hold but cannot (they keep changing,
//! are too large or unreadable, or have names Minarbot cannot write back) are
//! recorded on it, and a restore never writes or deletes them.
//!
//! A checkpoint is a side step of a turn: when one cannot be saved, the turn
//! runs without it and says so in the conversation.

use super::snapshot::{snapshot, snapshot_keeping, Entry, Left, Others, Reason};
use super::writes::{
    begin, command, db, finish, hash, index_info, io, publish, repository, sorted, string,
    temporary, tree, IDENTITY, WRITES,
};
use super::*;
use crate::data::exists;
use rustix::fs::{self as at, AtFlags};
use std::collections::{HashMap, HashSet};

/// Checkpoints kept per folder; older ones are pruned.
const KEPT: usize = 50;

/// Left-out files a checkpoint names; past this it keeps only their number.
const NAMED: usize = 1000;

/// Left-out files a restore preview names.
const PREVIEWED: usize = 20;

pub fn initialize(db: &Connection) -> crate::db::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS workspace_checkpoints(turn TEXT NOT NULL,agent TEXT NOT NULL,directory TEXT NOT NULL,ref TEXT NOT NULL,hash TEXT,state TEXT NOT NULL CHECK(state IN('prepared','done','uncertain','pruned')),created INTEGER NOT NULL,PRIMARY KEY(agent,turn)) STRICT;
    UPDATE workspace_checkpoints SET state='uncertain' WHERE state='prepared';")?;
    // The files a checkpoint left out, as `{"count":n,"files":[{path,reason}]}`.
    let columns = db
        .prepare("SELECT name FROM pragma_table_info('workspace_checkpoints')")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.iter().any(|column| column == "left_out") {
        db.execute_batch("ALTER TABLE workspace_checkpoints ADD COLUMN left_out TEXT")?;
    }
    Ok(())
}

/// The files Git lists in the workspace.
pub(super) struct Listed {
    /// Tracked files (in the index or HEAD) and, when asked for, the others
    /// Git does not ignore.
    pub(super) names: Vec<String>,
    /// The files among `names` that Git does not track.
    pub(super) untracked: HashSet<String>,
    /// Names Minarbot cannot write back.
    pub(super) left: Vec<Left>,
}

/// The files Git lists in the workspace, with `untracked` also the ones it
/// neither tracks nor ignores. With `strict`, a name Minarbot cannot write
/// back is an error; otherwise it is returned apart. A nested repository,
/// which Git lists as `inner/`, is out of a checkpoint's scope like a
/// submodule.
pub(super) async fn listed(repo: &Repo, untracked: bool, strict: bool) -> Result<Listed> {
    let mut a = args(&["ls-files", "-t", "--cached"]);
    if untracked {
        a.extend(args(&["--others", "--exclude-standard"]));
    }
    a.extend(args(&["-z", "--", "."]));
    let mut values = Vec::new();
    let mut fresh = Vec::new();
    let mut left = Vec::new();
    let bytes = command(&repo.directory, &a, &[], &[]).await?;
    // Each name follows a status tag such as `H ` (tracked) or `? ` (other).
    let (other, tracked): (Vec<&[u8]>, Vec<&[u8]>) = bytes
        .split(|byte| *byte == 0)
        .filter(|raw| !raw.is_empty())
        .partition(|raw| raw.starts_with(b"? "));
    let names = |rows: Vec<&[u8]>| {
        let mut joined = Vec::new();
        for row in rows {
            joined.extend_from_slice(row.get(2..).unwrap_or_default());
            joined.push(0);
        }
        joined
    };
    split(&names(tracked), None, strict, &mut values, &mut left)?;
    split(&names(other), None, strict, &mut fresh, &mut left)?;
    values.extend(fresh.iter().cloned());
    if let Some(head) = &repo.head {
        let a = args(&[
            "ls-tree",
            "-r",
            "-z",
            "--full-name",
            "--name-only",
            head,
            "--",
            ".",
        ]);
        let bytes = command(&repo.directory, &a, &[], &[]).await?;
        let prefix = (!repo.prefix.is_empty()).then(|| format!("{}/", repo.prefix));
        split(&bytes, prefix.as_deref(), strict, &mut values, &mut left)?;
    }
    left.sort_by(|a, b| a.path.cmp(&b.path));
    left.dedup();
    Ok(Listed {
        names: sorted(values),
        untracked: fresh.into_iter().collect(),
        left,
    })
}

fn split(
    bytes: &[u8],
    prefix: Option<&str>,
    strict: bool,
    values: &mut Vec<String>,
    left: &mut Vec<Left>,
) -> Result<()> {
    for raw in bytes.split(|byte| *byte == 0).filter(|raw| !raw.is_empty()) {
        let Ok(name) = std::str::from_utf8(raw) else {
            if strict {
                return Err(error(400, "Git output is not UTF-8."));
            }
            left.push(Left {
                path: String::from_utf8_lossy(raw).into_owned(),
                reason: Reason::Name,
            });
            continue;
        };
        let name = match prefix {
            Some(prefix) => name
                .strip_prefix(prefix)
                .ok_or_else(|| error(400, "Workspace is outside its repository."))?,
            None => name,
        };
        if !strict && name.ends_with('/') {
            continue;
        }
        match path(name) {
            Ok(name) => values.push(name.to_owned()),
            Err(failure) if strict => return Err(failure),
            Err(_) => left.push(Left {
                path: name.to_owned(),
                reason: Reason::Name,
            }),
        }
    }
    Ok(())
}

/// The files `checkpoint` left out, and how many there were in all.
fn left_out(checkpoint: &Value) -> (Vec<Left>, usize) {
    let Some(value) = checkpoint["left_out"]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    else {
        return (Vec::new(), 0);
    };
    let files: Vec<Left> = serde_json::from_value(value["files"].clone()).unwrap_or_default();
    let count = value["count"]
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .unwrap_or(files.len())
        .max(files.len());
    (files, count)
}

fn label(reason: Reason) -> &'static str {
    match reason {
        Reason::Changing => "kept changing",
        Reason::Large => "too large",
        Reason::Unreadable => "not readable",
        Reason::Name => "unsupported name",
        Reason::Time => "not saved in time",
    }
}

/// `text` as one line of at most `limit` characters.
fn shown(text: &str, limit: usize) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect();
    if line.chars().count() > limit {
        format!("{}…", line.chars().take(limit - 1).collect::<String>())
    } else {
        line
    }
}

/// What the conversation says about a checkpoint that left files out.
fn partial(checkpoint: &Value) -> Option<String> {
    let (files, count) = left_out(checkpoint);
    if count == 0 {
        return None;
    }
    let named: Vec<String> = files
        .iter()
        .take(3)
        .map(|file| format!("{} ({})", shown(&file.path, 80), label(file.reason)))
        .collect();
    let more = count - named.len();
    Some(format!(
        "Checkpoint left out {count} file{}: {}{}",
        if count == 1 { "" } else { "s" },
        named.join(", "),
        if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        }
    ))
}

fn notice(state: &AppState, turn: &str, text: &str) -> Result<()> {
    db(state, |db| {
        crate::turns::notices::record(db, turn, "checkpoint", text)
    })
}

fn saved(state: &AppState, agent: &str, turn: &str) -> Result<Option<Value>> {
    db(state, |db| {
        one(
            db,
            "SELECT * FROM workspace_checkpoints WHERE agent=? AND turn=?",
            [agent, turn],
        )
    })
}

/// Saves a checkpoint named `turn` holding the workspace's files and the
/// `include`d ones, storing `required` files whatever their size.
async fn capture_repo(
    state: &AppState,
    repo: &Repo,
    agent: &str,
    turn: &str,
    include: &[String],
    required: &HashSet<String>,
) -> Result<Value> {
    if !valid_id(turn) {
        return Err(error(400, "Invalid checkpoint ID."));
    }
    if let Some(old) = saved(state, agent, turn)? {
        if old["directory"] != repo.directory.to_string_lossy().as_ref() || old["state"] != "done" {
            return Err(error(409,"Checkpoint is unavailable or uncertain. Inspect the workspace before starting a new turn."));
        }
        return Ok(old);
    }
    let reference = format!("refs/minarbot/checkpoints/{turn}");
    db(state, |db| {
        db.execute(
            "INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES(?,?,?,?,NULL,'prepared',?)",
            rusqlite::params![
                turn,
                agent,
                repo.directory.to_str(),
                reference,
                state.config.now()
            ],
        )?;
        Ok(())
    })?;
    let result = async {
        let Listed {
            names,
            untracked,
            mut left,
        } = listed(repo, true, false).await?;
        let selected = sorted(names.into_iter().chain(include.iter().cloned()));
        let taken =
            snapshot_keeping(repo, &selected, Others::Skip, true, required, &untracked).await?;
        left.extend(taken.left);
        let temp = temporary(repo)?;
        let index = temp.0.join("index");
        let env = [(
            "GIT_INDEX_FILE",
            index.to_str().ok_or_else(Failure::storage)?,
        )];
        command(&repo.directory, &args(&["read-tree", "--empty"]), &env, &[]).await?;
        index_info(repo, &index, &taken.entries, &[]).await?;
        let tree = string(&repo.directory, &args(&["write-tree"]), &env, &[]).await?;
        let message = format!("Minarbot checkpoint {turn}");
        let commit = string(
            &repo.directory,
            &args(&["commit-tree", &tree, "-m", &message]),
            &IDENTITY,
            &[],
        )
        .await?;
        command(
            &repo.directory,
            &args(&["update-ref", &reference, &commit, &"0".repeat(commit.len())]),
            &[],
            &[],
        )
        .await?;
        let recorded = (!left.is_empty()).then(|| {
            json!({"count":left.len(),"files":&left[..left.len().min(NAMED)]}).to_string()
        });
        db(state, |db| {
            db.execute(
                "UPDATE workspace_checkpoints SET state='done',hash=?,left_out=? WHERE agent=? AND turn=?",
                rusqlite::params![commit, recorded, agent, turn],
            )?;
            Ok(())
        })?;
        prune(state, repo).await?;
        saved(state, agent, turn)?.ok_or_else(Failure::storage)
    }
    .await;
    if result.is_err() {
        db(state, |db| {
            db.execute("UPDATE workspace_checkpoints SET state='uncertain' WHERE agent=? AND turn=? AND state='prepared'",[agent,turn])?;
            Ok(())
        })?;
    }
    result
}

/// Keeps the newest `KEPT` checkpoints of the folder. A ref that is already
/// gone or that now names something else (the repository was cloned again or
/// its refs rewritten) is no longer the checkpoint, so its row is done with
/// either way and is never tried again.
async fn prune(state: &AppState, repo: &Repo) -> Result<()> {
    let stale = db(state, |db| {
        rows(
            db,
            &format!("SELECT * FROM workspace_checkpoints WHERE directory=? AND state='done' ORDER BY created DESC,rowid DESC LIMIT -1 OFFSET {KEPT}"),
            [repo.directory.to_str()],
        )
    })?;
    for row in stale {
        let deleted = command(
            &repo.directory,
            &args(&["update-ref", "-d", text(&row, "ref"), text(&row, "hash")]),
            &[],
            &[],
        )
        .await;
        if deleted.is_err() {
            eprintln!("Checkpoint ref was already gone or moved; marked as pruned.");
        }
        db(state, |db| {
            db.execute(
                "UPDATE workspace_checkpoints SET state='pruned' WHERE agent=? AND turn=?",
                [text(&row, "agent"), text(&row, "turn")],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

/// Whether the turn has acted: every agent step starts with a model call.
fn ran(state: &AppState, turn: &str) -> Result<bool> {
    db(state, |db| {
        exists(db, "SELECT 1 FROM provider_calls WHERE turn=?", [turn])
    })
}

/// The turn's checkpoint: the one saved when it first started, or a new one.
async fn for_turn(state: &AppState, repo: &Repo, agent: &str, turn: &str) -> Result<Value> {
    if let Some(old) = saved(state, agent, turn)? {
        let here = old["directory"] == repo.directory.to_string_lossy().as_ref();
        if here && old["state"] == "done" {
            return Ok(old);
        }
        // A checkpoint cut short (the server stopped, or the turn was stopped
        // while it was saved) before the turn acted is taken again.
        let unfinished = old["state"] == "prepared" || old["state"] == "uncertain";
        if !here || !unfinished || ran(state, turn)? {
            return Err(error(
                409,
                if !here {
                    "the turn's folder changed after its checkpoint was saved."
                } else if old["state"] == "pruned" {
                    "its checkpoint was removed with older checkpoints."
                } else {
                    "its checkpoint did not finish."
                },
            ));
        }
        command(
            &repo.directory,
            &args(&["update-ref", "-d", text(&old, "ref")]),
            &[],
            &[],
        )
        .await?;
        db(state, |db| {
            db.execute(
                "DELETE FROM workspace_checkpoints WHERE agent=? AND turn=?",
                [agent, turn],
            )?;
            Ok(())
        })?;
    }
    capture_repo(state, repo, agent, turn, &[], &HashSet::new()).await
}

/// Saves the turn's checkpoint before it starts. The turn runs whether or not
/// one can be saved; the conversation says when the checkpoint left files
/// out or when there is none. Errors only when the turn lost its authority
/// to act.
pub async fn capture(
    state: &AppState,
    binding: &WorkspaceConfig,
    turn: &str,
) -> Result<Option<Value>> {
    if !binding.write {
        return Err(error(403, "Workspace does not have write permission."));
    }
    let skipped = |failure: Failure| {
        let reason = shown(failure.message.trim(), 240);
        let mut reason = reason.chars();
        let reason = reason
            .next()
            .map(|first| first.to_lowercase().chain(reason).collect::<String>())
            .unwrap_or_default();
        notice(
            state,
            turn,
            &format!("No checkpoint for this turn: {reason}"),
        )
    };
    let repo = match detect(binding).await {
        Ok(Some(repo)) => repo,
        Ok(None) => return Ok(None),
        Err(failure) => {
            skipped(failure)?;
            return Ok(None);
        }
    };
    let effect = crate::computer::hub::before_effect(
        state,
        turn,
        "tool",
        json!({"kind":"workspace.checkpoint"}),
    )
    .await?;
    let result = crate::computer::hub::run_effect(&effect, async {
        let _lock = WRITES.lock().await;
        Ok(for_turn(state, &repo, &binding.agent, turn).await)
    })
    .await;
    crate::computer::hub::finish_effect(state, effect, "unknown").await?;
    match result? {
        Ok(checkpoint) => {
            if let Some(text) = partial(&checkpoint) {
                notice(state, turn, &text)?;
            }
            Ok(Some(checkpoint))
        }
        Err(failure) => {
            skipped(failure)?;
            Ok(None)
        }
    }
}

struct Plan {
    before: Vec<Entry>,
    files: Vec<Value>,
    /// Files this restore leaves as they are: the checkpoint left them out,
    /// or they cannot be read now. The first `PREVIEWED`, and the count.
    left: Vec<Left>,
    left_count: usize,
    /// The other work this restore may undo; see [`others`].
    others: Vec<Value>,
    digest: String,
}

/// The conversations, as `{agent,conversation}`, whose other turns worked in
/// the checkpoint's folder (or one inside or around it) after it was saved:
/// later turns, and turns that were still running then. Files changed by them
/// go back to the checkpoint too, so the preview names them, and the digest
/// covers their turns, returned second: work that starts after the preview needs a new one.
fn others(state: &AppState, checkpoint: &Value) -> Result<(Vec<Value>, Vec<Value>)> {
    let created = checkpoint["created"].as_i64().unwrap_or_default();
    let found = db(state, |db| {
        rows(
            db,
            "SELECT c.turn,c.directory,a.name AS agent,coalesce(ch.name,th.name,'direct chat') AS conversation
             FROM workspace_checkpoints c JOIN turns t ON t.id=c.turn JOIN agents a ON a.id=t.agent
             LEFT JOIN channels ch ON ch.id=t.channel LEFT JOIN threads th ON th.id=t.thread
             WHERE c.turn<>?1 AND (c.created>=?2 OR t.status IN('queued','running') OR EXISTS(
                 SELECT 1 FROM provider_calls p WHERE p.turn=c.turn AND p.purpose='completion'
                 AND p.phase NOT LIKE 'memory_%' AND p.finished>=?3))
             ORDER BY c.created DESC,c.rowid DESC",
            rusqlite::params![text(checkpoint, "turn"), created, crate::data::iso(db, created)?],
        )
    })?;
    let folder = Path::new(text(checkpoint, "directory"));
    let (mut others, mut turns) = (Vec::new(), Vec::new());
    for row in found {
        let directory = Path::new(text(&row, "directory"));
        if !directory.starts_with(folder) && !folder.starts_with(directory) {
            continue;
        }
        turns.push(row["turn"].clone());
        let other = json!({"agent":row["agent"],"conversation":row["conversation"]});
        if !others.contains(&other) {
            others.push(other);
        }
    }
    Ok((others, turns))
}

async fn plan(state: &AppState, repo: &Repo, agent: &str, turn: &str) -> Result<Plan> {
    if !valid_id(turn) {
        return Err(error(400, "Invalid checkpoint ID."));
    }
    let saved = saved(state, agent, turn)?
        .filter(|s| {
            s["directory"] == repo.directory.to_string_lossy().as_ref()
                && s["state"] == "done"
                && s["hash"].is_string()
        })
        .ok_or_else(|| error(404, "Checkpoint is no longer available."))?;
    if output(
        &repo.directory,
        &["rev-parse", "--verify", "--quiet", text(&saved, "ref")],
        &[1],
    )
    .await?
        != text(&saved, "hash")
    {
        return Err(error(409, "Checkpoint ref changed or was pruned."));
    }
    let before = tree(repo, text(&saved, "hash")).await?;
    let (held_out, held_count) = left_out(&saved);
    // With every left-out file named, any other file the checkpoint lacks
    // was created after it.
    let named = held_count == held_out.len();
    let held_out_paths: HashSet<&str> = held_out.iter().map(|file| file.path.as_str()).collect();
    // Files the checkpoint left out are not read: a restore leaves them be.
    let selected: Vec<String> = sorted(
        listed(repo, true, false)
            .await?
            .names
            .into_iter()
            .chain(before.iter().map(|e| e.path.clone())),
    )
    .into_iter()
    .filter(|file| !held_out_paths.contains(file.as_str()))
    .collect();
    let current = snapshot(repo, &selected, Others::Skip, false).await?;
    let unread: HashSet<&str> = current.left.iter().map(|file| file.path.as_str()).collect();
    let (left, right): (HashMap<_, _>, HashMap<_, _>) = (
        before.iter().map(|e| (e.path.as_str(), e)).collect(),
        current
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e))
            .collect(),
    );
    let files = selected
        .iter()
        .filter(|file| !unread.contains(file.as_str()))
        .filter_map(|file| {
            let left = left.get(file.as_str());
            let right = right.get(file.as_str());
            (left != right && (left.is_some() || named)).then(|| {
                json!({"path":file,"action":if left.is_none(){"remove"}else if right.is_none(){"restore"}else{"replace"}})
            })
        })
        .collect();
    let (others, other_turns) = others(state, &saved)?;
    let digest = hash(&json!([
        other_turns,
        repo.directory,
        repo.head,
        saved["hash"],
        saved["left_out"],
        before
            .iter()
            .map(|entry| json!({"mode":entry.mode,"hash":entry.hash,"path":entry.path}))
            .collect::<Vec<_>>(),
        current
            .entries
            .iter()
            .map(|entry| json!({"mode":entry.mode,"hash":entry.hash,"path":entry.path}))
            .collect::<Vec<_>>(),
        current.left,
    ]));
    let left_count = held_count + current.left.len();
    let mut left = held_out;
    left.extend(current.left);
    left.truncate(PREVIEWED);
    Ok(Plan {
        before,
        files,
        left,
        left_count,
        others,
        digest,
    })
}

pub async fn preview(state: &AppState, binding: &WorkspaceConfig, turn: &str) -> Result<Value> {
    let _lock = WRITES.lock().await;
    let repo = repository(binding, true).await?;
    let plan = plan(state, &repo, &binding.agent, turn).await?;
    let left: Vec<Value> = plan
        .left
        .iter()
        .map(|file| json!({"path":shown(&file.path, 200),"reason":label(file.reason)}))
        .collect();
    Ok(
        json!({"turn":turn,"files":plan.files,"digest":plan.digest,"leftOut":left,"leftOutCount":plan.left_count,"others":plan.others}),
    )
}

pub async fn restore(
    state: &AppState,
    binding: &WorkspaceConfig,
    turn: &str,
    value: &Value,
) -> Result<Value> {
    if !keys(value, &["checkpointId", "digest"]) {
        return Err(error(400, "Invalid Git arguments."));
    }
    let checkpoint = text(value, "checkpointId");
    let digest = text(value, "digest");
    if !valid_id(checkpoint)
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(error(400, "Invalid checkpoint restoration."));
    }
    let _lock = WRITES.lock().await;
    let repo = repository(binding, true).await?;
    if let Some(old) = begin(
        state,
        turn,
        "restore",
        &json!([binding.agent, repo.directory, turn, value]),
        None,
        0,
    )? {
        return Ok(old);
    }
    let result = async {
        let plan = plan(state, &repo, &binding.agent, checkpoint).await?;
        if plan.digest != digest {
            return Err(error(
                409,
                "Workspace changed after confirmation. Preview the file list again.",
            ));
        }
        // The safety checkpoint holds every file this restore overwrites or
        // deletes, whatever its size.
        let overwritten: HashSet<String> = plan
            .files
            .iter()
            .filter(|file| file["action"] != "restore")
            .map(|file| text(file, "path").to_owned())
            .collect();
        let safety = capture_repo(
            state,
            &repo,
            &binding.agent,
            turn,
            &plan
                .before
                .iter()
                .map(|e| e.path.clone())
                .collect::<Vec<_>>(),
            &overwritten,
        )
        .await?;
        let held: HashSet<String> = tree(&repo, text(&safety, "hash"))
            .await?
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        if !overwritten.is_subset(&held) {
            return Err(error(
                409,
                "A file changed while it was being saved. Preview the file list again.",
            ));
        }
        for file in &plan.files {
            super::writes::check_path(&repo.directory, text(file, "path"))?;
        }
        // Every file to write back must be readable before the first is
        // written; each is then read and written on its own.
        let before: HashMap<_, _> = plan.before.iter().map(|e| (e.path.as_str(), e)).collect();
        let contents: Vec<_> = plan
            .files
            .iter()
            .map(|file| (text(file, "path"), before.get(text(file, "path")).copied()))
            .collect();
        let sizes = super::snapshot::sizes(
            &repo,
            contents
                .iter()
                .filter_map(|(_, e)| e.map(|e| e.hash.as_str())),
        )
        .await?;
        if sizes.values().any(Option::is_none) {
            return Err(error(409, "Checkpoint ref changed or was pruned."));
        }
        let mut blobs = super::blobs::Blobs::open(&repo.directory)?;
        for (file, entry) in contents {
            if let Some(entry) = entry {
                let size = sizes
                    .get(&entry.hash)
                    .copied()
                    .flatten()
                    .unwrap_or_default();
                let bytes = blobs.read(&entry.hash, size).await?;
                publish(&repo.directory, file, &bytes, &entry.mode, true)?;
            } else {
                let (parent, name) = file.rsplit_once('/').unwrap_or(("", file));
                let directory = if parent.is_empty() {
                    repo.directory.clone()
                } else {
                    repo.directory.join(parent)
                };
                let fd = io(workspace::open_directory(&directory))?;
                io(at::unlinkat(&fd, name, AtFlags::empty()).map_err(Into::into))?;
                io(fd.sync_all())?;
            }
        }
        Ok(json!({"restored":true,"turn":checkpoint,"files":plan.files,"safetyCheckpoint":turn}))
    }
    .await;
    finish(state, turn, "restore", result)
}

#[cfg(test)]
#[path = "git_checkpoints_tests.rs"]
mod tests;
