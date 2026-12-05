//! A worktree for a new branch, which Minarbot writes itself from the
//! repository's objects: Git checks nothing out, so no filter, hook or other
//! program the repository configures runs. Files are written one at a time,
//! so a project of any size fits in memory. Links are written as links, and
//! a submodule gets an empty folder, as a checkout without submodules has.

use super::snapshot::LISTING;
use super::writes::{command, folders, hash, io, publish};
use super::*;
use rustix::fs as at;
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, os::unix::fs::DirBuilderExt};

/// One entry of the commit the worktree starts from.
struct Entry {
    path: String,
    mode: String,
    hash: String,
}

pub(super) async fn create(repo: &Repo, data_dir: &Path, name: &str) -> Result<Value> {
    if !repo.prefix.is_empty() {
        return Err(error(400,"Worktree creation requires a binding to the repository root; a subdirectory binding cannot copy sibling files."));
    }
    io(workspace::open_directory(data_dir))?;
    if !data_dir.starts_with(repo.root.parent().ok_or_else(Failure::storage)?)
        || data_dir.starts_with(&repo.directory)
    {
        return Err(error(400,"Managed data storage must be outside the workspace and inside the repository root parent. Host approval is required for another location."));
    }
    let head = repo
        .head
        .as_deref()
        .ok_or_else(|| error(400, "Commit the repository before creating a worktree."))?;
    let entries = entries(repo, head).await?;
    let sizes = super::snapshot::sizes(
        repo,
        entries
            .iter()
            .filter(|entry| entry.mode != "160000")
            .map(|entry| entry.hash.as_str()),
    )
    .await?;
    if sizes.values().any(Option::is_none) {
        return Err(error(
            400,
            "The repository is missing objects of its commit.",
        ));
    }
    let mut parent = data_dir.to_owned();
    let key = hash(&json!(repo.root));
    for part in ["worktrees", &key[..16]] {
        parent.push(part);
        match fs::DirBuilder::new().mode(0o700).create(&parent) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(error(400, e.to_string())),
        }
        io(workspace::open_directory(&parent))?;
    }
    let location = parent.join(uuid::Uuid::new_v4().to_string());
    command(
        &repo.directory,
        &args(&[
            "worktree",
            "add",
            "--no-checkout",
            "-b",
            name,
            "--",
            location.to_str().ok_or_else(Failure::storage)?,
            head,
        ]),
        &[],
        &[],
    )
    .await?;
    io(workspace::open_directory(&location))?;
    command(&location, &args(&["read-tree", head]), &[], &[]).await?;
    for entry in entries {
        let (parent, file) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
        if entry.mode == "160000" {
            folders(&location, &entry.path)?;
            continue;
        }
        let size = sizes
            .get(&entry.hash)
            .copied()
            .flatten()
            .unwrap_or_default();
        let (bytes, ..) = run(
            &repo.directory,
            &args(&["cat-file", "blob", &entry.hash]),
            &[],
            usize::try_from(size).map_err(|_| Failure::storage())?,
            false,
        )
        .await?;
        if entry.mode == "120000" {
            let fd = io(workspace::open_directory(&folders(&location, parent)?))?;
            io(at::symlinkat(OsStr::from_bytes(&bytes), &fd, file).map_err(Into::into))?;
            io(fd.sync_all())?;
        } else {
            publish(&location, &entry.path, &bytes, &entry.mode, false)?;
        }
    }
    Ok(json!({"created":true,"branch":name,"path":location}))
}

/// Every file, link and submodule of `head`.
async fn entries(repo: &Repo, head: &str) -> Result<Vec<Entry>> {
    let (bytes, ..) = run(
        &repo.root,
        &args(&["ls-tree", "-r", "--full-tree", "-z", head]),
        &[],
        LISTING,
        false,
    )
    .await?;
    let source = std::str::from_utf8(&bytes).map_err(|_| error(400, "Git output is not UTF-8."))?;
    let mut entries = Vec::new();
    for row in source.split('\0').filter(|s| !s.is_empty()) {
        let unsupported = || error(400, "The commit contains unsupported entries.");
        let (meta, file) = row.split_once('\t').ok_or_else(unsupported)?;
        let fields: Vec<_> = meta.split(' ').collect();
        let [mode, kind, object] = fields[..] else {
            return Err(unsupported());
        };
        let known = matches!(
            (mode, kind),
            ("100644" | "100755" | "120000", "blob") | ("160000", "commit")
        );
        if !known
            || ![40, 64].contains(&object.len())
            || !object
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(unsupported());
        }
        entries.push(Entry {
            path: path(file)?.to_owned(),
            mode: mode.to_owned(),
            hash: object.to_owned(),
        });
    }
    Ok(entries)
}
