//! A workspace's files as Git blobs, for checkpoints and commits. Minarbot
//! reads each file itself, through directory handles that never follow a
//! link, so no filter or program the repository configures runs. Git then
//! stores only the blobs it does not have yet, so a large project costs one
//! read of its files, not a copy of them.

use super::*;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) path: String,
    pub(super) mode: String,
    pub(super) hash: String,
}

/// What happens to a selected path that is not a regular file of its own: a
/// link, a directory, a submodule or a special file. A checkpoint covers
/// regular files and leaves the rest alone; a commit refuses them.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Others {
    Skip,
    Refuse,
}

/// Output limit for Git commands that list or take every file of a large
/// workspace.
pub(super) const LISTING: usize = 64 * 1024 * 1024;

/// Hashes `selected` (paths in the workspace) as blobs, leaving out files
/// that do not exist. With `write`, Git stores the blobs it lacks.
pub(super) async fn snapshot(
    repo: &Repo,
    selected: &[String],
    others: Others,
    write: bool,
) -> Result<Vec<Entry>> {
    let sha256 =
        output(&repo.directory, &["rev-parse", "--show-object-format"], &[]).await? == "sha256";
    let root = repo.directory.clone();
    let files = selected.to_vec();
    let mut entries = crate::supervisor::spawn_blocking("git snapshot", move || {
        hash_all(&root, &files, others, sha256)
    })
    .await
    .map_err(|_| Failure::storage())??;
    if write {
        store(repo, &mut entries).await?;
    }
    Ok(entries)
}

/// The blobs among `hashes` that Git lacks, and the sizes of those it has.
pub(super) async fn sizes<'a>(
    repo: &Repo,
    hashes: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Option<u64>>> {
    let unique: HashSet<&str> = hashes.into_iter().collect();
    if unique.is_empty() {
        return Ok(HashMap::new());
    }
    let mut input = String::new();
    for hash in &unique {
        input.push_str(hash);
        input.push('\n');
    }
    let (bytes, ..) = run_input(
        &repo.directory,
        &args(&["cat-file", "--batch-check"]),
        &[],
        LISTING,
        false,
        &[],
        input.as_bytes(),
    )
    .await?;
    let source = std::str::from_utf8(&bytes).map_err(|_| error(400, "Git output is not UTF-8."))?;
    let mut found = HashMap::new();
    for line in source.lines() {
        let fields: Vec<_> = line.split(' ').collect();
        match fields[..] {
            [hash, "missing"] => found.insert(hash.to_owned(), None),
            [hash, "blob", size] => found.insert(
                hash.to_owned(),
                Some(size.parse().map_err(|_| Failure::storage())?),
            ),
            _ => return Err(error(400, "Checkpoint contains unsupported entries.")),
        };
    }
    if found.len() != unique.len() {
        return Err(Failure::storage());
    }
    Ok(found)
}

/// Stores the blobs Git lacks. Each such file is copied into a private
/// directory first, so Git reads what Minarbot read and never the workspace.
async fn store(repo: &Repo, entries: &mut [Entry]) -> Result<()> {
    let known = sizes(repo, entries.iter().map(|entry| entry.hash.as_str())).await?;
    let pending: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| known.get(&entry.hash).is_some_and(Option::is_none))
        .map(|(index, _)| index)
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let temp = super::writes::temporary(repo)?;
    let root = repo.directory.clone();
    let files: Vec<String> = pending
        .iter()
        .map(|&index| entries[index].path.clone())
        .collect();
    let copies = temp.0.clone();
    let paths =
        crate::supervisor::spawn_blocking("git snapshot", move || copy_all(&root, &files, &copies))
            .await
            .map_err(|_| Failure::storage())??;
    let (bytes, ..) = run_input(
        &repo.directory,
        &args(&["hash-object", "-w", "--no-filters", "--stdin-paths"]),
        &[],
        LISTING,
        false,
        &[],
        paths.as_bytes(),
    )
    .await?;
    let hashes = std::str::from_utf8(&bytes).map_err(|_| error(400, "Git output is not UTF-8."))?;
    let hashes: Vec<_> = hashes.lines().collect();
    if hashes.len() != pending.len() {
        return Err(Failure::storage());
    }
    // A file that changed since it was hashed is stored as it was copied.
    for (index, hash) in pending.into_iter().zip(hashes) {
        entries[index].hash = hash.to_owned();
    }
    Ok(())
}

/// Opens `file` in the workspace, or tells why not: `Ok(None)` when it does
/// not exist, an error when it is not a regular file of its own.
fn open(directories: &mut HashMap<String, File>, root: &Path, file: &str) -> Result<Option<File>> {
    let refused = || {
        error(
            400,
            "Directories, submodules and links cannot be captured. Choose regular files.",
        )
    };
    path(file)?;
    let (parent, name) = file.rsplit_once('/').unwrap_or(("", file));
    if !directories.contains_key(parent) {
        let directory = if parent.is_empty() {
            root.to_path_buf()
        } else {
            root.join(parent)
        };
        match workspace::open_directory(&directory) {
            Ok(fd) => directories.insert(parent.to_owned(), fd),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(refused()),
        };
    }
    let directory = directories.get(parent).ok_or_else(Failure::storage)?;
    let file = match crate::operator_file::file_at(directory, OsStr::new(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(refused()),
    };
    let meta = file.metadata().map_err(|_| Failure::storage())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(refused());
    }
    Ok(Some(file))
}

fn hash_all(root: &Path, files: &[String], others: Others, sha256: bool) -> Result<Vec<Entry>> {
    let mut directories = HashMap::new();
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        let opened = match open(&mut directories, root, file) {
            Ok(opened) => opened,
            Err(_) if others == Others::Skip => continue,
            Err(e) => return Err(e),
        };
        let Some(mut opened) = opened else { continue };
        let meta = opened.metadata().map_err(|_| Failure::storage())?;
        let hash = if sha256 {
            blob::<sha2::Sha256>(&mut opened, meta.len())?
        } else {
            blob::<sha1::Sha1>(&mut opened, meta.len())?
        };
        entries.push(Entry {
            path: file.clone(),
            mode: if meta.mode() & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            }
            .to_owned(),
            hash,
        });
    }
    Ok(entries)
}

/// Git's name for a blob of `file`'s `length` bytes.
fn blob<D: Digest>(file: &mut File, length: u64) -> Result<String> {
    let mut hasher = D::new();
    hasher.update(format!("blob {length}\0").as_bytes());
    let mut buffer = vec![0; 256 * 1024];
    let mut read = 0;
    loop {
        let count = file.read(&mut buffer).map_err(|_| Failure::storage())?;
        if count == 0 {
            break;
        }
        read += count as u64;
        hasher.update(&buffer[..count]);
    }
    if read != length {
        return Err(changed());
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn changed() -> Failure {
    error(
        409,
        "Workspace changed while it was being checkpointed. Try again.",
    )
}

/// Copies `files` into `directory` as numbered files and lists their paths,
/// one per line, for `git hash-object --stdin-paths`.
fn copy_all(root: &Path, files: &[String], directory: &Path) -> Result<String> {
    let mut directories = HashMap::new();
    let mut paths = String::new();
    for (index, file) in files.iter().enumerate() {
        let mut source = open(&mut directories, root, file)?.ok_or_else(changed)?;
        let target = directory.join(index.to_string());
        let mut copy = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|_| Failure::storage())?;
        std::io::copy(&mut source, &mut copy).map_err(|_| Failure::storage())?;
        copy.flush().map_err(|_| Failure::storage())?;
        paths.push_str(target.to_str().ok_or_else(Failure::storage)?);
        paths.push('\n');
    }
    Ok(paths)
}
