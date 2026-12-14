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

/// Why a checkpoint left out a file it should hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Reason {
    /// The file kept changing while it was read.
    Changing,
    /// The file, or the new data a checkpoint would store, is too large.
    Large,
    /// The file cannot be read.
    Unreadable,
    /// Git lists a name Minarbot cannot write back safely.
    Name,
    /// The checkpoint ran out of time to store it.
    Time,
}

/// A file a checkpoint left out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Left {
    pub(super) path: String,
    pub(super) reason: Reason,
}

pub(super) struct Snapshot {
    pub(super) entries: Vec<Entry>,
    /// Files left out; only a checkpoint (`Others::Skip`) leaves files out.
    pub(super) left: Vec<Left>,
}

/// Output limit for Git commands that list or take every file of a large
/// workspace.
pub(super) const LISTING: usize = 64 * 1024 * 1024;

/// The largest file a checkpoint stores when Git does not hold it yet.
pub(super) const FILE_LIMIT: u64 = 16 * 1024 * 1024;

/// The most new data one checkpoint stores. Unchanged tracked files cost
/// nothing; this bounds what changed and untracked files add each time.
pub(super) const NEW_DATA_LIMIT: u64 = 128 * 1024 * 1024;

/// The time one checkpoint spends storing new blobs; files still waiting
/// after it are left out, and a later checkpoint stores them.
const STORE_TIME: std::time::Duration = std::time::Duration::from_secs(20);

/// Files and bytes one `git hash-object` call stores, so each call stays
/// well inside the Git time limit.
const CHUNK_FILES: usize = 2000;
const CHUNK_BYTES: u64 = 32 * 1024 * 1024;

/// Reads of a file that keeps changing before a checkpoint leaves it out.
const READS: u32 = 3;

/// The time one checkpoint spends waiting for changing files to settle.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// Hashes `selected` (paths in the workspace) as blobs, leaving out files
/// that do not exist. With `write`, Git stores the blobs it lacks.
pub(super) async fn snapshot(
    repo: &Repo,
    selected: &[String],
    others: Others,
    write: bool,
) -> Result<Snapshot> {
    snapshot_keeping(
        repo,
        selected,
        others,
        write,
        &HashSet::new(),
        &HashSet::new(),
    )
    .await
}

/// `snapshot`, storing the `required` files whatever their size. A file Git
/// does not track (`untracked`) that is over the size limit is left out
/// without being read, as Git cannot hold it already.
pub(super) async fn snapshot_keeping(
    repo: &Repo,
    selected: &[String],
    others: Others,
    write: bool,
    required: &HashSet<String>,
    untracked: &HashSet<String>,
) -> Result<Snapshot> {
    let sha256 =
        output(&repo.directory, &["rev-parse", "--show-object-format"], &[]).await? == "sha256";
    let root = repo.directory.clone();
    let files: Vec<(String, bool)> = selected
        .iter()
        .map(|file| {
            let skip_large = others == Others::Skip
                && write
                && untracked.contains(file)
                && !required.contains(file);
            (file.clone(), skip_large)
        })
        .collect();
    let (found, mut left) = crate::supervisor::spawn_blocking("git snapshot", move || {
        hash_all(&root, &files, others, sha256)
    })
    .await
    .map_err(|_| Failure::storage())??;
    let entries = if write {
        store(repo, found, others, required, &mut left).await?
    } else {
        found.into_iter().map(|(entry, _)| entry).collect()
    };
    Ok(Snapshot { entries, left })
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
/// A checkpoint leaves out what is too large or too slow to store, and what
/// is gone or replaced by the time it is copied; `required` files (those a
/// restore overwrites) are stored whatever their size.
async fn store(
    repo: &Repo,
    found: Vec<(Entry, u64)>,
    others: Others,
    required: &HashSet<String>,
    left: &mut Vec<Left>,
) -> Result<Vec<Entry>> {
    let known = sizes(repo, found.iter().map(|(entry, _)| entry.hash.as_str())).await?;
    let mut entries = Vec::with_capacity(found.len());
    let mut pending = Vec::new();
    let mut new_data = 0;
    for (entry, size) in found {
        if !known.get(&entry.hash).is_some_and(Option::is_none) {
            entries.push(Some(entry));
            continue;
        }
        let capped = others == Others::Skip && !required.contains(&entry.path);
        if capped && (size > FILE_LIMIT || new_data + size > NEW_DATA_LIMIT) {
            left.push(Left {
                path: entry.path,
                reason: Reason::Large,
            });
            continue;
        }
        new_data += size;
        pending.push((entries.len(), size, capped));
        entries.push(Some(entry));
    }
    let deadline = std::time::Instant::now() + STORE_TIME;
    let mut rest = pending.as_slice();
    let mut stored_any = false;
    while !rest.is_empty() {
        let mut bytes = 0;
        let count = rest
            .iter()
            .take(CHUNK_FILES)
            .take_while(|(_, size, _)| {
                bytes += size;
                bytes <= CHUNK_BYTES
            })
            .count()
            .max(1);
        let (chunk, later) = rest.split_at(count);
        rest = later;
        if others == Others::Skip && std::time::Instant::now() >= deadline {
            for &(index, _, capped) in chunk {
                if let Some(entry) = entries[index].take_if(|_| capped) {
                    left.push(Left {
                        path: entry.path,
                        reason: Reason::Time,
                    });
                }
            }
        }
        let chunk: Vec<(usize, bool)> = chunk
            .iter()
            .filter(|(index, ..)| entries[*index].is_some())
            .map(|&(index, _, capped)| (index, capped))
            .collect();
        if chunk.is_empty() {
            continue;
        }
        stored_any |= store_chunk(repo, &mut entries, &chunk, others, left).await?;
    }
    // Git writes the blobs without a flush each, so a large first checkpoint
    // takes seconds, not minutes; one flush makes them durable before any
    // tree or ref names them.
    if stored_any && others == Others::Skip {
        let objects = repo.common.join("objects");
        crate::supervisor::spawn_blocking("git snapshot", move || flush(&objects))
            .await
            .map_err(|_| Failure::storage())??;
    }
    Ok(entries.into_iter().flatten().collect())
}

/// Copies the files at `chunk` and has Git store them. Returns whether any
/// blob was stored.
async fn store_chunk(
    repo: &Repo,
    entries: &mut [Option<Entry>],
    chunk: &[(usize, bool)],
    others: Others,
    left: &mut Vec<Left>,
) -> Result<bool> {
    let temp = super::writes::temporary(repo)?;
    let root = repo.directory.clone();
    let files: Vec<(String, bool)> = chunk
        .iter()
        .filter_map(|&(index, capped)| {
            entries[index]
                .as_ref()
                .map(|entry| (entry.path.clone(), capped))
        })
        .collect();
    let copies = temp.0.clone();
    let copied = crate::supervisor::spawn_blocking("git snapshot", move || {
        copy_all(&root, &files, &copies, others)
    })
    .await
    .map_err(|_| Failure::storage())??;
    let mut paths = String::new();
    let mut stored = Vec::new();
    for (&(index, _), copy) in chunk.iter().zip(copied) {
        match copy {
            Ok(path) => {
                paths.push_str(&path);
                paths.push('\n');
                stored.push(index);
            }
            Err(reason) => {
                if let Some(entry) = entries[index].take() {
                    left.push(Left {
                        path: entry.path,
                        reason,
                    });
                }
            }
        }
    }
    if stored.is_empty() {
        return Ok(false);
    }
    let mut command = Vec::new();
    if others == Others::Skip {
        command.extend(args(&["-c", "core.fsync=reference"]));
    }
    command.extend(args(&[
        "hash-object",
        "-w",
        "--no-filters",
        "--stdin-paths",
    ]));
    let (bytes, ..) = run_input(
        &repo.directory,
        &command,
        &[],
        LISTING,
        false,
        &[],
        paths.as_bytes(),
    )
    .await?;
    let hashes = std::str::from_utf8(&bytes).map_err(|_| error(400, "Git output is not UTF-8."))?;
    let hashes: Vec<_> = hashes.lines().collect();
    if hashes.len() != stored.len() {
        return Err(Failure::storage());
    }
    // A file that changed since it was hashed is stored as it was copied.
    for (index, hash) in stored.into_iter().zip(hashes) {
        if let Some(entry) = entries[index].as_mut() {
            entry.hash = hash.to_owned();
        }
    }
    Ok(true)
}

/// Writes everything on the file system that holds `objects` to disk.
fn flush(objects: &Path) -> Result<()> {
    let directory = workspace::open_directory(objects).map_err(|_| Failure::storage())?;
    #[cfg(target_os = "linux")]
    rustix::fs::syncfs(&directory).map_err(|_| Failure::storage())?;
    #[cfg(not(target_os = "linux"))]
    {
        drop(directory);
        rustix::fs::sync();
    }
    Ok(())
}

/// Why a file was not read.
enum Unread {
    /// Not a regular file of its own: a link, directory or special file.
    Outside,
    /// It exists, but reading it is not allowed.
    Denied,
    /// Its name is unsafe to write back.
    Name(Failure),
    /// It changed while it was read.
    Changed,
    /// Over the size limit, and not worth reading.
    Large,
    Failed(Failure),
}

impl Unread {
    fn from_io(e: &std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            Self::Denied
        } else {
            Self::Outside
        }
    }

    /// The error a commit (`Others::Refuse`) reports.
    fn refused(self) -> Failure {
        match self {
            Self::Outside | Self::Denied => error(
                400,
                "Directories, submodules and links cannot be captured. Choose regular files.",
            ),
            Self::Changed | Self::Large => error(
                409,
                "Workspace changed while it was being checkpointed. Try again.",
            ),
            Self::Name(failure) | Self::Failed(failure) => failure,
        }
    }
}

/// Opens `file` in the workspace: `Ok(None)` when it does not exist.
fn open(
    directories: &mut HashMap<String, File>,
    root: &Path,
    file: &str,
) -> std::result::Result<Option<File>, Unread> {
    path(file).map_err(Unread::Name)?;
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
            Err(e) => return Err(Unread::from_io(&e)),
        };
    }
    let directory = directories
        .get(parent)
        .ok_or_else(|| Unread::Failed(Failure::storage()))?;
    let file = match crate::operator_file::file_at(directory, OsStr::new(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Unread::from_io(&e)),
    };
    let meta = file
        .metadata()
        .map_err(|_| Unread::Failed(Failure::storage()))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Unread::Outside);
    }
    Ok(Some(file))
}

/// Hashes one file: its entry and size, or `None` when it does not exist.
/// With `skip_large`, a file over the size limit is not read.
fn hash_one(
    directories: &mut HashMap<String, File>,
    root: &Path,
    file: &str,
    skip_large: bool,
    sha256: bool,
) -> std::result::Result<Option<(Entry, u64)>, Unread> {
    let Some(mut opened) = open(directories, root, file)? else {
        return Ok(None);
    };
    let meta = opened
        .metadata()
        .map_err(|_| Unread::Failed(Failure::storage()))?;
    if skip_large && meta.len() > FILE_LIMIT {
        return Err(Unread::Large);
    }
    let hash = if sha256 {
        blob::<sha2::Sha256>(&mut opened, meta.len())?
    } else {
        blob::<sha1::Sha1>(&mut opened, meta.len())?
    };
    let entry = Entry {
        path: file.to_owned(),
        mode: if meta.mode() & 0o111 != 0 {
            "100755"
        } else {
            "100644"
        }
        .to_owned(),
        hash,
    };
    Ok(Some((entry, meta.len())))
}

type Hashed = (Vec<(Entry, u64)>, Vec<Left>);

fn hash_all(root: &Path, files: &[(String, bool)], others: Others, sha256: bool) -> Result<Hashed> {
    let mut directories = HashMap::new();
    let mut entries = Vec::with_capacity(files.len());
    let mut left = Vec::new();
    let started = std::time::Instant::now();
    for (file, skip_large) in files {
        let mut reads = 0;
        let reason = loop {
            reads += 1;
            match hash_one(&mut directories, root, file, *skip_large, sha256) {
                Ok(found) => {
                    entries.extend(found);
                    break None;
                }
                Err(Unread::Changed)
                    if others == Others::Skip && reads < READS && started.elapsed() < SETTLE =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(unread) if others == Others::Refuse => return Err(unread.refused()),
                Err(Unread::Outside) => break None,
                Err(Unread::Changed) => break Some(Reason::Changing),
                Err(Unread::Large) => break Some(Reason::Large),
                Err(Unread::Denied) => break Some(Reason::Unreadable),
                Err(Unread::Name(_)) => break Some(Reason::Name),
                Err(Unread::Failed(failure)) => return Err(failure),
            }
        };
        if let Some(reason) = reason {
            left.push(Left {
                path: file.clone(),
                reason,
            });
        }
    }
    Ok((entries, left))
}

/// Git's name for a blob of `file`'s `length` bytes.
fn blob<D: Digest>(file: &mut File, length: u64) -> std::result::Result<String, Unread> {
    let mut hasher = D::new();
    hasher.update(format!("blob {length}\0").as_bytes());
    let mut buffer = vec![0; 256 * 1024];
    let mut read = 0;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|_| Unread::Failed(Failure::storage()))?;
        if count == 0 {
            break;
        }
        read += count as u64;
        hasher.update(&buffer[..count]);
    }
    if read != length {
        return Err(Unread::Changed);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Copies `files` into `directory` as numbered files, at most `FILE_LIMIT`
/// bytes of each capped one. Each result is the copy's path, for
/// `git hash-object --stdin-paths`, or why a checkpoint leaves the file out;
/// a commit refuses instead.
fn copy_all(
    root: &Path,
    files: &[(String, bool)],
    directory: &Path,
    others: Others,
) -> Result<Vec<std::result::Result<String, Reason>>> {
    let mut directories = HashMap::new();
    let mut copies = Vec::with_capacity(files.len());
    for (index, (file, capped)) in files.iter().enumerate() {
        let mut source = match open(&mut directories, root, file) {
            Ok(Some(source)) => source,
            Ok(None) | Err(Unread::Outside | Unread::Changed) if others == Others::Skip => {
                copies.push(Err(Reason::Changing));
                continue;
            }
            Err(Unread::Denied) if others == Others::Skip => {
                copies.push(Err(Reason::Unreadable));
                continue;
            }
            Ok(None) => return Err(Unread::Changed.refused()),
            Err(unread) => return Err(unread.refused()),
        };
        let target = directory.join(index.to_string());
        let mut copy = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|_| Failure::storage())?;
        // A file that grew past the limit after it was hashed is left out.
        let copied = if *capped {
            std::io::copy(&mut (&mut source).take(FILE_LIMIT + 1), &mut copy)
        } else {
            std::io::copy(&mut source, &mut copy)
        }
        .map_err(|_| Failure::storage())?;
        if *capped && copied > FILE_LIMIT {
            copies.push(Err(Reason::Large));
            continue;
        }
        copy.flush().map_err(|_| Failure::storage())?;
        copies.push(Ok(target.to_str().ok_or_else(Failure::storage)?.to_owned()));
    }
    Ok(copies)
}
