//! Fixed server-side host prerequisite repair recipes and short-lived in-memory
//! sudo password staging.
//!
//! Recipes are selected strictly by the server from [`RecipeId`]; the model
//! never supplies shell commands. Staged sudo passwords live only in memory
//! with a bounded TTL, are bound to one `guide_changes` ID, and are dropped on
//! Apply, Cancel, or expiry without ever touching SQLite or logs.

use super::{recipes::RecipeExec, RecipeId};
use crate::sync::Mutex;
use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const OUTPUT_LIMIT: usize = 1600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepairOutput {
    pub(crate) detail: String,
}

struct StagedSecret {
    value: String,
    expires: Instant,
}

/// Short-lived, memory-only store for one-time sudo passwords attached to
/// pending Chief of Staff prerequisite repair cards, plus a single-flight guard
/// so two prerequisite installs cannot run concurrently on this host.
#[derive(Clone, Default)]
pub(crate) struct RepairSecrets {
    staged: Arc<Mutex<HashMap<String, StagedSecret>>>,
    active: Arc<Mutex<Option<String>>>,
}

/// Held for the full duration of one running host prerequisite installation.
/// Dropping it releases the single-flight lock even on error or cancellation.
pub(crate) struct RepairGuard {
    active: Arc<Mutex<Option<String>>>,
    change_id: String,
}

impl Drop for RepairGuard {
    fn drop(&mut self) {
        let mut active = self.active.lock();
        if active.as_deref() == Some(self.change_id.as_str()) {
            *active = None;
        }
    }
}

impl RepairSecrets {
    pub(crate) fn stage(&self, change_id: String, value: String, ttl: Duration) {
        let expires = Instant::now() + ttl;
        self.staged
            .lock()
            .insert(change_id.clone(), StagedSecret { value, expires });
        let weak = Arc::downgrade(&self.staged);
        if tokio::runtime::Handle::try_current().is_ok() {
            crate::supervisor::spawn("host repair secret expiry", async move {
                tokio::time::sleep_until(expires.into()).await;
                if let Some(map) = weak.upgrade() {
                    map.lock().remove(&change_id);
                }
            });
        }
    }

    pub(crate) fn take(&self, change_id: &str) -> Option<String> {
        let entry = self.staged.lock().remove(change_id)?;
        (entry.expires > Instant::now()).then_some(entry.value)
    }

    pub(crate) fn remove(&self, change_id: &str) {
        self.staged.lock().remove(change_id);
    }

    /// Acquires the host-wide repair lock if no prerequisite install is running.
    pub(crate) fn try_start(&self, change_id: &str) -> Option<RepairGuard> {
        let mut active = self.active.lock();
        if active.is_some() {
            return None;
        }
        *active = Some(change_id.to_owned());
        Some(RepairGuard {
            active: self.active.clone(),
            change_id: change_id.to_owned(),
        })
    }
}

/// Returns whether `command` is one of the exact fixed sudo repair commands
/// this server generates, preventing `request_secret` in Chief of Staff chat
/// from ever being used for an arbitrary shell command.
pub(crate) fn is_allowed_sudo_command(command: &str) -> bool {
    RecipeId::ALL
        .iter()
        .filter(|recipe| recipe.is_privileged())
        .any(|recipe| recipe.command(false) == command)
}

fn find_brew() -> Option<PathBuf> {
    for candidate in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        let path = Path::new(candidate);
        if path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return Some(path.to_path_buf());
        }
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join("brew");
        if candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return Some(candidate);
        }
    }
    None
}

fn sanitize_output(raw: &[u8], secret: Option<&str>) -> String {
    let mut text = String::from_utf8_lossy(raw).into_owned();
    if let Some(secret) = secret.filter(|s| !s.is_empty()) {
        text = text.replace(secret, "[REDACTED]");
    }
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= OUTPUT_LIMIT {
        compact
    } else {
        format!(
            "{}…",
            compact.chars().take(OUTPUT_LIMIT - 1).collect::<String>()
        )
    }
}

async fn run_command_bounded(
    mut cmd: Command,
    stdin_secret: Option<&str>,
    bound: Duration,
    timeout_message: &str,
    start_error_prefix: &str,
) -> std::result::Result<std::process::Output, String> {
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if stdin_secret.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("{start_error_prefix}: {err}"))?;
    let secret_bytes = stdin_secret.map(|secret| {
        let mut payload = Vec::with_capacity(secret.len() + 1);
        payload.extend_from_slice(secret.as_bytes());
        payload.push(b'\n');
        payload
    });

    timeout(bound, async move {
        if let Some(payload) = secret_bytes {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&payload).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            }
        }
        child.wait_with_output().await
    })
    .await
    .map_err(|_| timeout_message.to_owned())?
    .map_err(|err| format!("Installer failed to finish: {err}"))
}

async fn run_privileged(
    program: &str,
    args: &[&str],
    password: Option<&str>,
) -> std::result::Result<RepairOutput, String> {
    let is_root = rustix::process::geteuid().is_root();
    let mut cmd = if is_root {
        let mut c = Command::new(program);
        c.args(args);
        c
    } else if password.is_some() {
        let mut c = Command::new("sudo");
        c.args(["-k", "-S", "-p", "", "--", program]).args(args);
        c
    } else {
        let mut c = Command::new("sudo");
        c.args(["-n", "--", program]).args(args);
        c
    };

    cmd.env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .env("LANG", "C.UTF-8")
        .env("DEBIAN_FRONTEND", "noninteractive");

    let stdin_secret = if is_root { None } else { password };
    let output = run_command_bounded(
        cmd,
        stdin_secret,
        INSTALL_TIMEOUT,
        "Installer timed out after 5 minutes.",
        "Could not start installer",
    )
    .await?;
    if output.status.success() {
        Ok(RepairOutput {
            detail: "Installer exited cleanly.".into(),
        })
    } else {
        let stderr = sanitize_output(&output.stderr, password);
        let stdout = sanitize_output(&output.stdout, password);
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit status {}", output.status)
        };
        Err(detail)
    }
}

async fn run_brew(args: &[&str]) -> std::result::Result<RepairOutput, String> {
    let brew = find_brew().ok_or_else(|| "Homebrew (brew) is not installed.".to_owned())?;
    let mut cmd = Command::new(brew);
    cmd.args(args);
    let output = run_command_bounded(
        cmd,
        None,
        INSTALL_TIMEOUT,
        "Homebrew install timed out after 5 minutes.",
        "Could not start Homebrew",
    )
    .await?;

    if output.status.success() {
        Ok(RepairOutput {
            detail: "Homebrew exited cleanly.".into(),
        })
    } else {
        let detail = sanitize_output(&output.stderr, None);
        Err(if detail.is_empty() {
            format!("Homebrew failed with {}", output.status)
        } else {
            detail
        })
    }
}

/// Runs one fixed, server-chosen installation recipe using the exact execution
/// spec shown to the owner on the approval card.
pub(crate) async fn execute_recipe(
    recipe: RecipeId,
    password: Option<String>,
) -> std::result::Result<RepairOutput, String> {
    let pw = password.as_deref();
    match recipe.exec() {
        RecipeExec::Direct {
            program,
            args,
            privileged: true,
        } => run_privileged(program, args, pw).await,
        RecipeExec::Direct {
            program: "brew",
            args,
            privileged: false,
        } => run_brew(args).await,
        RecipeExec::Direct { .. } => Err("Unsupported repair recipe.".into()),
        RecipeExec::PrivilegedShell { script } => run_privileged("sh", &["-c", script], pw).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_command_enforces_single_total_timeout_across_steps() -> crate::db::Result<()> {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 0.12; sleep 0.12"]);
        let err = run_command_bounded(
            cmd,
            None,
            Duration::from_millis(160),
            "Installer timed out after 5 minutes.",
            "Could not start installer",
        )
        .await
        .err()
        .ok_or("expected multi-step command to hit total timeout")?;
        assert_eq!(err, "Installer timed out after 5 minutes.");
        Ok(())
    }

    #[test]
    fn repair_guard_prevents_concurrent_installs_and_releases_on_drop() -> crate::db::Result<()> {
        let secrets = RepairSecrets::default();
        let first = secrets
            .try_start("change-1")
            .ok_or("first repair should acquire lock")?;
        assert!(
            secrets.try_start("change-1").is_none(),
            "same change must not start twice"
        );
        assert!(
            secrets.try_start("change-2").is_none(),
            "second repair must wait for active repair"
        );
        drop(first);
        let second = secrets
            .try_start("change-2")
            .ok_or("lock should release after drop")?;
        drop(second);
        Ok(())
    }
}
