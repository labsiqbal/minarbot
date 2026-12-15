//! Optional Git worktree isolation for swarm subagent workers.
//!
//! Git runs here as it does for a conversation's own Git tools
//! (`files::git`): without the owner's configuration and with no hook, filter
//! or file monitor of the repository, so making or removing a worktree runs
//! no program the workspace names.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Git in `dir`, or `None` where its filter settings cannot be read.
fn git_cmd(dir: &Path) -> Option<Command> {
    let mut cmd = crate::files::git::blocking(dir).ok()?;
    cmd.stdin(Stdio::null());
    Some(cmd)
}

/// Attempts to create a detached Git worktree for a swarm worker under
/// `<data_dir>/swarm-worktrees/<swarm_id>/<worker_name>`.
/// Returns `None` if `workspace_root` is not inside a Git repository or if
/// creating the worktree fails (caller falls back to `shared` isolation).
pub(crate) fn create(
    data_dir: &Path,
    swarm_id: &str,
    worker_name: &str,
    workspace_root: &Path,
) -> Option<(PathBuf, String)> {
    let top_out = git_cmd(workspace_root)?
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !top_out.status.success() {
        return None;
    }
    let repo_root = PathBuf::from(String::from_utf8_lossy(&top_out.stdout).trim());
    if !repo_root.is_dir() {
        return None;
    }
    // Verify HEAD exists (empty repo without commits cannot add a worktree).
    let head_ok = git_cmd(&repo_root)?
        .args(["rev-parse", "--verify", "HEAD"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?
        .success();
    if !head_ok {
        return None;
    }
    let base_dir = data_dir.join("swarm-worktrees").join(swarm_id);
    std::fs::create_dir_all(&base_dir).ok()?;
    let target = base_dir.join(worker_name);
    if target.exists() {
        let _ = git_cmd(&repo_root)?
            .args(["worktree", "remove", "--force"])
            .arg(&target)
            .status();
        let _ = std::fs::remove_dir_all(&target);
    }
    let add = git_cmd(&repo_root)?
        .args(["worktree", "add", "--detach"])
        .arg(&target)
        .arg("HEAD")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !add.success() {
        return None;
    }
    let rel = workspace_root
        .canonicalize()
        .ok()
        .zip(repo_root.canonicalize().ok())
        .and_then(|(ws, root)| ws.strip_prefix(&root).ok().map(Path::to_path_buf));
    let effective = match rel {
        Some(sub) if !sub.as_os_str().is_empty() && target.join(&sub).is_dir() => target.join(sub),
        _ => target,
    };
    let short_id: String = swarm_id.chars().take(8).collect();
    let label = format!("detached/{short_id}/{worker_name}");
    Some((effective, label))
}

/// Removes a temporary swarm worktree if `force` is true or if its working tree
/// has no uncommitted changes.
pub(crate) fn cleanup_if_safe(workspace_root: &Path, worktree_path: &Path, force: bool) {
    if worktree_path.as_os_str().is_empty() || !worktree_path.exists() {
        return;
    }
    if !force {
        let dirty = git_cmd(worktree_path)
            .and_then(|mut git| git.args(["status", "--porcelain"]).output().ok())
            .is_none_or(|out| !out.status.success() || !out.stdout.is_empty());
        if dirty {
            return;
        }
    }
    if let Some(mut git) = git_cmd(workspace_root) {
        let _ = git
            .args(["worktree", "remove", "--force"])
            .arg(worktree_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if worktree_path.exists() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    if let Some(parent) = worktree_path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    /// A worker's worktree is made and removed without running the checkout
    /// hook or the filter the repository configures.
    #[test]
    fn a_worktree_runs_no_program_of_the_repository() -> TestResult {
        let scratch = crate::harness::process::ProbeHome::new()?;
        let (repo, data) = (scratch.0.join("repo"), scratch.0.join("data"));
        fs::create_dir_all(&repo)?;
        let ran = scratch.0.join("ran");
        let git = |args: &[&str]| -> TestResult {
            let status = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args([
                    "-c",
                    "user.name=Owner",
                    "-c",
                    "user.email=owner@example.com",
                ])
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("git {args:?} failed").into())
            }
        };
        git(&["init", "--quiet"])?;
        fs::write(repo.join("note.txt"), "kept as written\n")?;
        git(&["add", "note.txt"])?;
        git(&["commit", "--quiet", "-m", "start"])?;
        // What a workspace could set up for the next checkout.
        let mark = format!("#!/bin/sh\ntouch {}\ncat\n", ran.display());
        let hook = repo.join(".git/hooks/post-checkout");
        fs::write(&hook, &mark)?;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
        let filter = scratch.0.join("filter.sh");
        fs::write(&filter, &mark)?;
        fs::set_permissions(&filter, fs::Permissions::from_mode(0o755))?;
        let filter = filter.to_string_lossy().into_owned();
        git(&["config", "filter.mark.smudge", &filter])?;
        git(&["config", "filter.mark.clean", &filter])?;
        fs::write(repo.join(".gitattributes"), "* filter=mark\n")?;
        git(&["add", ".gitattributes"])?;
        git(&["commit", "--quiet", "-m", "attributes"])?;
        // The setup itself ran the filter; start counting from here.
        let _ = fs::remove_file(&ran);

        let (worktree, _) = create(&data, "swarm", "worker", &repo).ok_or("no worktree")?;
        assert_eq!(
            fs::read_to_string(worktree.join("note.txt"))?,
            "kept as written\n"
        );
        cleanup_if_safe(&repo, &worktree, false);
        assert!(!worktree.exists());
        assert!(!ran.exists(), "a program of the repository ran");
        Ok(())
    }
}
