//! The folders Minarbot manages for agents (`agent-workspaces/` in the data
//! folder), walked without following a link out of them.

use super::archive::Writer;
use crate::operator_file::{directory_at, entries, file_at, open_directory};
use rustix::fs::FileType;
use std::{
    fs::File,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub const ROOT: &str = "agent-workspaces";

#[derive(Default, Clone, Copy)]
pub struct Summary {
    pub files: u64,
    pub bytes: u64,
    /// Sockets, pipes, devices and names that are not UTF-8.
    pub skipped: u64,
}

enum Item<'a> {
    Directory(&'a str, &'a File),
    File(&'a str, File),
    Link(&'a str, Vec<u8>, u64),
}

fn mtime(file: &File) -> u64 {
    file.metadata()
        .map(|m| u64::try_from(m.mtime()).unwrap_or(0))
        .unwrap_or(0)
}

/// Visits every entry under `agent-workspaces`, parents before children.
fn walk(data: &Path, mut visit: impl FnMut(Item<'_>) -> io::Result<()>) -> io::Result<Summary> {
    let mut summary = Summary::default();
    let data = open_directory(data)?;
    let root = match directory_at(&data, ROOT) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(summary),
        Err(error) => return Err(error),
    };
    visit(Item::Directory(ROOT, &root))?;
    let mut stack = vec![(root, ROOT.to_owned())];
    while let Some((directory, prefix)) = stack.pop() {
        let mut children = entries(&directory)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, kind) in children {
            let Some(name) = name.to_str() else {
                summary.skipped += 1;
                continue;
            };
            let path = format!("{prefix}/{name}");
            match kind {
                FileType::Directory => {
                    let child = directory_at(&directory, name)?;
                    visit(Item::Directory(&path, &child))?;
                    stack.push((child, path));
                }
                FileType::RegularFile => {
                    let file = file_at(&directory, name.as_ref())?;
                    let metadata = file.metadata()?;
                    if !metadata.is_file() {
                        summary.skipped += 1;
                        continue;
                    }
                    summary.files += 1;
                    summary.bytes += metadata.len();
                    visit(Item::File(&path, file))?;
                }
                FileType::Symlink => {
                    let target = rustix::fs::readlinkat(&directory, name, Vec::new())?;
                    let modified = rustix::fs::statat(&directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                        .map(|s| u64::try_from(s.st_mtime).unwrap_or(0))
                        .unwrap_or(0);
                    visit(Item::Link(&path, target.into_bytes(), modified))?;
                }
                _ => summary.skipped += 1,
            }
        }
    }
    Ok(summary)
}

/// How much the agent folders hold, for the owner to see before a backup.
pub fn measure(data: &Path) -> io::Result<Summary> {
    walk(data, |_| Ok(()))
}

/// Writes the agent folders into the backup, each file as it is when read.
pub fn write<W: Write>(data: &Path, archive: &mut Writer<W>) -> io::Result<Summary> {
    walk(data, |item| match item {
        Item::Directory(path, directory) => {
            let mode = directory.metadata().map(|m| m.mode()).unwrap_or(0o700);
            archive.directory(path, mode, mtime(directory))
        }
        Item::File(path, file) => {
            let metadata = file.metadata()?;
            let modified = mtime(&file);
            archive.file(path, metadata.mode(), modified, metadata.len(), file)
        }
        Item::Link(path, target, modified) => archive.link(path, &target, modified),
    })
}
