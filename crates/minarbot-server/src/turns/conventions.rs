//! A working folder's `AGENTS.md`, given to the agent as project
//! conventions. A link is followed when it resolves to a file inside the
//! folder, as in the common `AGENTS.md -> CLAUDE.md` layout; Minarbot never
//! reads outside the folder, through a hard link, or more than `LIMIT`
//! bytes. A file it cannot use is skipped, and the turn says why.

use crate::web::Failure;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Failure>;

const LIMIT: usize = 64 * 1024;

/// The conventions block for the system prompt; empty when the folder has
/// no usable `AGENTS.md`, and then a notice on `turn` tells why.
pub(super) fn prompt(db: &Connection, turn: &str, root: &Path) -> Result<String> {
    match read(root) {
        Ok(Some(text)) => Ok(format!(
            "\n\n<project_conventions>\n{text}\n</project_conventions>"
        )),
        Ok(None) => Ok(String::new()),
        Err(reason) => {
            super::notices::record(
                db,
                turn,
                "conventions",
                &format!("Folder AGENTS.md not used: {reason}"),
            )?;
            Ok(String::new())
        }
    }
}

/// The folder's `AGENTS.md`, `None` when there is none, or why it is not used.
fn read(root: &Path) -> std::result::Result<Option<String>, &'static str> {
    let name = root.join("AGENTS.md");
    let meta = match std::fs::symlink_metadata(&name) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("it cannot be read."),
    };
    let relative = if meta.file_type().is_symlink() {
        inside(root, &name)?
    } else {
        PathBuf::from("AGENTS.md")
    };
    let relative = relative
        .to_str()
        .ok_or("its link points to an unsupported name.")?;
    let meta = std::fs::symlink_metadata(root.join(relative)).map_err(|_| "it cannot be read.")?;
    if !meta.is_file() {
        return Err("it is not a file.");
    }
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("it is a hard link.");
        }
    }
    if meta.len() > LIMIT as u64 {
        return Err("it is larger than 64 KiB.");
    }
    // Opened again without following any link, so a file swapped in after
    // the checks above is refused rather than read.
    let (_, bytes) = crate::files::workspace::download_bounded(root, relative, LIMIT)
        .map_err(|_| "it changed while it was read.")?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "it is not UTF-8 text.")
}

/// Where the link `name` resolves, relative to `root`, if it stays inside.
fn inside(root: &Path, name: &Path) -> std::result::Result<PathBuf, &'static str> {
    let root = std::fs::canonicalize(root).map_err(|_| "it cannot be read.")?;
    let target = std::fs::canonicalize(name).map_err(|_| "its link points to a missing file.")?;
    target
        .strip_prefix(&root)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or("its link points outside the folder.")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn io(_: std::io::Error) -> Failure {
        Failure::storage()
    }

    #[test]
    fn agents_md_is_read_through_links_inside_the_folder_only() -> Result<()> {
        let folder = Folder(
            std::env::temp_dir().join(format!("minarbot-conventions-{}", uuid::Uuid::new_v4())),
        );
        let root = folder.0.join("project");
        std::fs::create_dir_all(root.join("docs")).map_err(io)?;
        let path = root.join("AGENTS.md");
        assert_eq!(read(&root), Ok(None));

        std::fs::write(&path, "Project fixtures only.").map_err(io)?;
        assert_eq!(read(&root), Ok(Some("Project fixtures only.".into())));

        // The common layout: AGENTS.md links to CLAUDE.md beside it.
        std::fs::remove_file(&path).map_err(io)?;
        std::fs::write(root.join("CLAUDE.md"), "Shared conventions.").map_err(io)?;
        std::os::unix::fs::symlink("CLAUDE.md", &path).map_err(io)?;
        assert_eq!(read(&root), Ok(Some("Shared conventions.".into())));
        std::fs::remove_file(&path).map_err(io)?;
        std::fs::write(root.join("docs/agents.md"), "Nested.").map_err(io)?;
        std::os::unix::fs::symlink("docs/agents.md", &path).map_err(io)?;
        assert_eq!(read(&root), Ok(Some("Nested.".into())));

        // Never outside the folder, through a hard link, or unbounded.
        let outside = folder.0.join("private");
        std::fs::write(&outside, "Do not read this file via a link.").map_err(io)?;
        std::fs::remove_file(&path).map_err(io)?;
        std::os::unix::fs::symlink(&outside, &path).map_err(io)?;
        assert_eq!(read(&root), Err("its link points outside the folder."));
        std::fs::remove_file(&path).map_err(io)?;
        std::os::unix::fs::symlink("../private", &path).map_err(io)?;
        assert_eq!(read(&root), Err("its link points outside the folder."));
        std::fs::remove_file(&path).map_err(io)?;
        std::os::unix::fs::symlink("missing.md", &path).map_err(io)?;
        assert_eq!(read(&root), Err("its link points to a missing file."));
        std::fs::remove_file(&path).map_err(io)?;
        std::os::unix::fs::symlink("docs", &path).map_err(io)?;
        assert_eq!(read(&root), Err("it is not a file."));
        std::fs::remove_file(&path).map_err(io)?;
        std::fs::hard_link(&outside, &path).map_err(io)?;
        assert_eq!(read(&root), Err("it is a hard link."));
        std::fs::remove_file(&path).map_err(io)?;
        std::fs::write(root.join("CLAUDE.md"), vec![b'x'; LIMIT + 1]).map_err(io)?;
        std::os::unix::fs::symlink("CLAUDE.md", &path).map_err(io)?;
        assert_eq!(read(&root), Err("it is larger than 64 KiB."));
        std::fs::remove_file(&path).map_err(io)?;
        std::fs::write(&path, [0xff]).map_err(io)?;
        assert_eq!(read(&root), Err("it is not UTF-8 text."));
        Ok(())
    }
}
