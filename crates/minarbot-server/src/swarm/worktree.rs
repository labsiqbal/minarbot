//! Optional Git worktree isolation for swarm subagent workers.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn git_cmd(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    cmd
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
    let top_out = git_cmd(workspace_root)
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
    let head_ok = git_cmd(&repo_root)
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
        let _ = git_cmd(&repo_root)
            .args(["worktree", "remove", "--force"])
            .arg(&target)
            .status();
        let _ = std::fs::remove_dir_all(&target);
    }
    let add = git_cmd(&repo_root)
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
            .args(["status", "--porcelain"])
            .output()
            .ok()
            .is_none_or(|out| !out.status.success() || !out.stdout.is_empty());
        if dirty {
            return;
        }
    }
    let _ = git_cmd(workspace_root)
        .args(["worktree", "remove", "--force"])
        .arg(worktree_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if worktree_path.exists() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    if let Some(parent) = worktree_path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}
