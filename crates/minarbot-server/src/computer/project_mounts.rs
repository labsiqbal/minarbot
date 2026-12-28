//! Shared project folder mounts for agent Computers (`~/Project`).
//!
//! Each agent keeps its own isolated desktop home, Chrome profile, X11 socket,
//! and Vault approvals. Bound project folders are mounted at `/home/desktop/Project`
//! (or `/home/desktop/Project/<slug>` when an agent belongs to multiple folders),
//! read-only for Read-only members and read-write for Can edit members.

use super::{error, Result};
use crate::files::rows;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectMount {
    pub(crate) host: PathBuf,
    pub(crate) target: String,
    pub(crate) writable: bool,
}

fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "folder".to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Resolves bound project folders for `agent` across active (non-deleted, non-archived) projects.
pub(crate) fn for_agent(db: &Connection, agent: &str) -> Result<Vec<ProjectMount>> {
    // A Dev Computer works in its own clones, never in the owner's folders.
    if super::dev::enabled(db, agent)?
        || !crate::data::table(db, "local_project_members")?
        || !crate::data::table(db, "local_project_folders")?
        || !crate::data::table(db, "local_projects")?
    {
        return Ok(Vec::new());
    }
    let records = rows(
        db,
        "SELECT p.name AS project_name, f.directory AS directory, m.write AS writable \
         FROM local_project_members m \
         JOIN local_projects p ON p.id = m.project \
         JOIN local_project_folders f ON f.project = p.id \
         WHERE m.agent = ? AND p.deleted = 0 AND p.archived = 0 \
         ORDER BY p.name, f.rowid",
        [agent],
    )?;
    let mut unique: Vec<(String, PathBuf, bool)> = Vec::new();
    for row in records {
        let dir = row["directory"].as_str().unwrap_or("").trim();
        if dir.is_empty() || dir.contains(':') {
            continue;
        }
        let path = PathBuf::from(dir);
        if !path.is_dir() {
            continue;
        }
        let writable = row["writable"].as_i64().unwrap_or(0) != 0;
        let project_name = row["project_name"].as_str().unwrap_or("project").to_owned();
        if let Some((_, _, existing_write)) = unique.iter_mut().find(|(_, p, _)| *p == path) {
            *existing_write = *existing_write || writable;
        } else {
            unique.push((project_name, path, writable));
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    if unique.len() == 1 {
        let (_, host, writable) = unique.remove(0);
        return Ok(vec![ProjectMount {
            host,
            target: "/home/desktop/Project".to_owned(),
            writable,
        }]);
    }
    let mut used = HashSet::new();
    let mut mounts = Vec::with_capacity(unique.len());
    for (project_name, host, writable) in unique {
        let leaf = host
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(&project_name);
        let base = slug(&format!("{project_name}-{leaf}"));
        let mut candidate = base.clone();
        let mut idx = 2usize;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}-{idx}");
            idx += 1;
        }
        mounts.push(ProjectMount {
            host,
            target: format!("/home/desktop/Project/{candidate}"),
            writable,
        });
    }
    Ok(mounts)
}

pub(crate) fn fingerprint(
    environment: &HashMap<String, String>,
    mounts: &[ProjectMount],
) -> Option<[u8; 32]> {
    if environment.is_empty() && mounts.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut pairs: Vec<_> = environment.iter().collect();
    pairs.sort_unstable();
    hasher.update((pairs.len() as u64).to_le_bytes());
    for (k, v) in pairs {
        for part in [k.as_bytes(), v.as_bytes()] {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
    }
    hasher.update((mounts.len() as u64).to_le_bytes());
    for m in mounts {
        let host = m.host.to_string_lossy();
        for part in [host.as_bytes(), m.target.as_bytes()] {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        hasher.update([u8::from(m.writable)]);
    }
    Some(hasher.finalize().into())
}

pub(crate) fn apply_container_mounts(command: &mut Command, mounts: &[ProjectMount]) -> Result<()> {
    for mount in mounts {
        let abs = minarbot_launcher::files::absolute(&mount.host)
            .map_err(|_| error(503, "Invalid project mount path."))?;
        let Some(host) = abs.to_str().filter(|p| !p.contains(':')) else {
            continue;
        };
        let mode = if mount.writable { "rw,z" } else { "ro,z" };
        command.args(["--volume", &format!("{host}:{}:{mode}", mount.target)]);
    }
    Ok(())
}

pub(crate) fn apply_bwrap_mounts(args: &mut Vec<String>, mounts: &[ProjectMount]) {
    if mounts.is_empty() {
        return;
    }
    args.extend(["--dir".into(), "/home/desktop/Project".into()]);
    for mount in mounts {
        let flag = if mount.writable {
            "--bind"
        } else {
            "--ro-bind"
        };
        args.extend([
            flag.into(),
            mount.host.to_string_lossy().into(),
            mount.target.clone(),
        ]);
    }
}

#[cfg(test)]
pub fn sandbox(profile: &Path, dir: &Path, proxy: &Path, executable: &Path) -> Vec<String> {
    sandbox_with_mounts(profile, dir, proxy, executable, &[])
}

pub fn sandbox_with_mounts(
    profile: &Path,
    dir: &Path,
    proxy: &Path,
    executable: &Path,
    mounts: &[ProjectMount],
) -> Vec<String> {
    use super::desktop_supervisor::{BINARY, PROXY};
    let mut a = [
        "--die-with-parent",
        "--new-session",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-net",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind",
        "/etc",
        "/etc",
        "--ro-bind",
        "/opt",
        "/opt",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/sbin",
        "/sbin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/home",
    ]
    .map(str::to_owned)
    .to_vec();
    for (flag, from, to) in [
        ("--bind", dir.join("home"), "/home/desktop"),
        ("--bind", profile.to_owned(), "/home/desktop/chrome"),
    ] {
        a.extend([flag.into(), from.to_string_lossy().into(), to.into()]);
    }
    a.extend(["--dir".into(), "/run/minarbot".into()]);
    for (flag, from, to) in [
        ("--bind", dir.join("x11"), "/run/minarbot"),
        ("--bind", dir.join("x11"), "/tmp/.X11-unix"),
        ("--ro-bind", proxy.to_owned(), PROXY),
        ("--ro-bind", executable.to_owned(), BINARY),
    ] {
        a.extend([flag.into(), from.to_string_lossy().into(), to.into()]);
    }
    apply_bwrap_mounts(&mut a, mounts);
    a.extend(
        [
            "--chdir",
            "/home/desktop",
            "--",
            BINARY,
            "--desktop-supervisor",
            PROXY,
        ]
        .map(str::to_owned),
    );
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_single_and_multiple_project_mounts_with_ro_and_rw(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE local_projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE local_project_members(project TEXT NOT NULL, agent TEXT NOT NULL, write INTEGER NOT NULL);
             CREATE TABLE local_project_folders(project TEXT NOT NULL, directory TEXT NOT NULL);",
        )?;
        let root = std::env::temp_dir().join(format!("minarbot-pm-{}", uuid::Uuid::new_v4()));
        let dir_a = root.join("alpha");
        let dir_b = root.join("beta");
        let dir_arch = root.join("archived");
        std::fs::create_dir_all(&dir_a)?;
        std::fs::create_dir_all(&dir_b)?;
        std::fs::create_dir_all(&dir_arch)?;

        db.execute("INSERT INTO local_projects VALUES('p1','Alpha',0,0)", [])?;
        db.execute("INSERT INTO local_projects VALUES('p2','Beta',0,0)", [])?;
        db.execute("INSERT INTO local_projects VALUES('p3','Old',0,1)", [])?;
        db.execute("INSERT INTO local_project_members VALUES('p1','a1',0)", [])?;
        db.execute("INSERT INTO local_project_members VALUES('p3','a1',1)", [])?;
        db.execute(
            "INSERT INTO local_project_folders VALUES('p1',?)",
            [dir_a.to_string_lossy()],
        )?;
        db.execute(
            "INSERT INTO local_project_folders VALUES('p3',?)",
            [dir_arch.to_string_lossy()],
        )?;

        let single = for_agent(&db, "a1").map_err(|e| e.message)?;
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].target, "/home/desktop/Project");
        assert!(!single[0].writable);

        let mut bwrap = Vec::new();
        apply_bwrap_mounts(&mut bwrap, &single);
        assert!(bwrap.contains(&"--ro-bind".to_owned()));
        assert!(bwrap.contains(&"/home/desktop/Project".to_owned()));

        db.execute("INSERT INTO local_project_members VALUES('p2','a1',1)", [])?;
        db.execute(
            "INSERT INTO local_project_folders VALUES('p2',?)",
            [dir_b.to_string_lossy()],
        )?;
        let multi = for_agent(&db, "a1").map_err(|e| e.message)?;
        assert_eq!(multi.len(), 2);
        assert!(multi
            .iter()
            .all(|m| m.target.starts_with("/home/desktop/Project/")));
        assert!(multi.iter().any(|m| m.host == dir_a && !m.writable));
        assert!(multi.iter().any(|m| m.host == dir_b && m.writable));

        let fp1 = fingerprint(&HashMap::new(), &single);
        let fp2 = fingerprint(&HashMap::new(), &multi);
        assert_ne!(fp1, fp2);

        std::fs::remove_dir_all(&root)?;
        Ok(())
    }
}
