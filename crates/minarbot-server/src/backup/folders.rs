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

/// One open folder in the walk with the entries still to visit in it.
struct Level {
    directory: File,
    prefix: String,
    children: std::vec::IntoIter<(std::ffi::OsString, FileType)>,
}

impl Level {
    fn open(directory: File, prefix: String) -> io::Result<Self> {
        let mut children = entries(&directory)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Self {
            directory,
            prefix,
            children: children.into_iter(),
        })
    }
}

/// Visits every entry under `agent-workspaces`, parents before children and
/// in name order. Only the folders on the current path are open, so a wide
/// tree does not run out of file handles.
fn walk(data: &Path, mut visit: impl FnMut(Item<'_>) -> io::Result<()>) -> io::Result<Summary> {
    let mut summary = Summary::default();
    let data = open_directory(data)?;
    let root = match directory_at(&data, ROOT) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(summary),
        Err(error) => return Err(error),
    };
    visit(Item::Directory(ROOT, &root))?;
    let mut path = vec![Level::open(root, ROOT.to_owned())?];
    while let Some(level) = path.last_mut() {
        let Some((name, kind)) = level.children.next() else {
            path.pop();
            continue;
        };
        let Some(name) = name.to_str() else {
            summary.skipped += 1;
            continue;
        };
        let item = format!("{}/{name}", level.prefix);
        let directory = &level.directory;
        match kind {
            FileType::Directory => {
                let child = directory_at(directory, name)?;
                visit(Item::Directory(&item, &child))?;
                path.push(Level::open(child, item)?);
            }
            FileType::RegularFile => {
                let file = file_at(directory, name.as_ref())?;
                let metadata = file.metadata()?;
                if !metadata.is_file() {
                    summary.skipped += 1;
                    continue;
                }
                summary.files += 1;
                summary.bytes += metadata.len();
                visit(Item::File(&item, file))?;
            }
            FileType::Symlink => {
                let target = rustix::fs::readlinkat(directory, name, Vec::new())?;
                let modified =
                    rustix::fs::statat(directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                        .map(|s| u64::try_from(s.st_mtime).unwrap_or(0))
                        .unwrap_or(0);
                visit(Item::Link(&item, target.into_bytes(), modified))?;
            }
            _ => summary.skipped += 1,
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

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: u64 = 600;

    /// Run in a child process limited to 256 open files: a folder with more
    /// subfolders than that is still walked whole.
    #[test]
    fn a_wide_folder_is_walked_with_few_open_files() -> io::Result<()> {
        if std::env::var_os("MINARBOT_WIDE_WALK").is_some() {
            let data = std::env::temp_dir().join(format!("minarbot-wide-{}", uuid::Uuid::new_v4()));
            for package in 0..WIDE {
                let folder = data.join(format!("{ROOT}/agent/node_modules/package-{package}"));
                std::fs::create_dir_all(&folder)?;
                std::fs::write(folder.join("index.js"), "module.exports = 1;\n")?;
            }
            let summary = measure(&data);
            std::fs::remove_dir_all(&data)?;
            let summary = summary?;
            if summary.files != WIDE {
                return Err(io::Error::other(format!("walked {} files", summary.files)));
            }
            return Ok(());
        }
        let status = std::process::Command::new("prlimit")
            .arg("--nofile=256")
            .arg(std::env::current_exe()?)
            .args([
                "--exact",
                "backup::folders::tests::a_wide_folder_is_walked_with_few_open_files",
                "--test-threads=1",
            ])
            .env("MINARBOT_WIDE_WALK", "1")
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "the limited walk failed: {status}"
            )));
        }
        Ok(())
    }
}
