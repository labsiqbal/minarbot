//! Fixed server-side host prerequisite repair recipes and short-lived in-memory
//! sudo password staging.
//!
//! Recipes are selected strictly by the server from [`RecipeId`]; the model
//! never supplies shell commands. Staged sudo passwords live only in memory
//! with a bounded TTL, are bound to one `guide_changes` ID, and are dropped on
//! Apply, Cancel, or expiry without ever touching SQLite or logs.

use super::{RecipeId, CHROME_DEB_URL};
use crate::sync::Mutex;
use std::{
    collections::HashMap,
    fs,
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
/// pending Chief of Staff prerequisite repair cards.
#[derive(Clone, Default)]
pub(crate) struct RepairSecrets(Arc<Mutex<HashMap<String, StagedSecret>>>);

impl RepairSecrets {
    pub(crate) fn stage(&self, change_id: String, value: String, ttl: Duration) {
        let expires = Instant::now() + ttl;
        self.0
            .lock()
            .insert(change_id.clone(), StagedSecret { value, expires });
        let weak = Arc::downgrade(&self.0);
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
        let entry = self.0.lock().remove(change_id)?;
        (entry.expires > Instant::now()).then_some(entry.value)
    }

    pub(crate) fn remove(&self, change_id: &str) {
        self.0.lock().remove(change_id);
    }
}

/// Returns whether `command` is one of the exact fixed sudo repair commands
/// this server generates, preventing `request_secret` in Chief of Staff chat
/// from ever being used for an arbitrary shell command.
pub(crate) fn is_allowed_sudo_command(command: &str) -> bool {
    let exact = [
        format!(
            "curl -fsSL -o /tmp/google-chrome-stable.deb {CHROME_DEB_URL} && sudo apt-get update && sudo apt-get install -y /tmp/google-chrome-stable.deb && rm -- /tmp/google-chrome-stable.deb"
        ),
        "sudo apt-get update && sudo apt-get install -y chromium".into(),
        "sudo dnf install -y chromium".into(),
        "sudo pacman -S --needed --noconfirm chromium".into(),
        "sudo zypper --non-interactive install chromium".into(),
        "sudo apt-get update && sudo apt-get install -y bubblewrap".into(),
        "sudo dnf install -y bubblewrap".into(),
        "sudo pacman -S --needed --noconfirm bubblewrap".into(),
        "sudo zypper --non-interactive install bubblewrap".into(),
    ];
    exact.iter().any(|allowed| allowed == command)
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
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !is_root && password.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("Could not start installer: {err}"))?;
    if !is_root {
        if let Some(secret) = password {
            if let Some(mut stdin) = child.stdin.take() {
                let mut payload = Vec::with_capacity(secret.len() + 1);
                payload.extend_from_slice(secret.as_bytes());
                payload.push(b'\n');
                let _ = stdin.write_all(&payload).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            }
        }
    }

    let output = timeout(INSTALL_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "Installer timed out after 5 minutes.".to_owned())?
        .map_err(|err| format!("Installer failed to finish: {err}"))?;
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

async fn install_chrome_deb_apt(
    password: Option<&str>,
) -> std::result::Result<RepairOutput, String> {
    let temp_dir = tempfile::Builder::new()
        .prefix("minarbot-chrome-deb-")
        .tempdir()
        .map_err(|err| format!("Could not create temporary download directory: {err}"))?;
    // Allow apt's sandboxed `_apt` user to traverse the temporary directory.
    fs::set_permissions(temp_dir.path(), fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("Could not set temporary directory permissions: {err}"))?;
    let deb_path = temp_dir.path().join("google-chrome-stable.deb");
    let deb_str = deb_path
        .to_str()
        .ok_or_else(|| "Invalid temporary download path.".to_owned())?;

    let download = timeout(
        INSTALL_TIMEOUT,
        Command::new("curl")
            .args([
                "-fsSL",
                "--proto",
                "=https",
                "--connect-timeout",
                "15",
                "--max-time",
                "300",
                "--output",
                deb_str,
                "--",
                CHROME_DEB_URL,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "Downloading Google Chrome timed out.".to_owned())?
    .map_err(|err| format!("Could not run curl to download Google Chrome: {err}"))?;

    if !download.status.success() {
        let msg = sanitize_output(&download.stderr, None);
        return Err(if msg.is_empty() {
            "Failed to download Google Chrome .deb package.".into()
        } else {
            format!("Failed to download Google Chrome .deb: {msg}")
        });
    }

    fs::set_permissions(&deb_path, fs::Permissions::from_mode(0o644))
        .map_err(|err| format!("Could not set package permissions: {err}"))?;
    let header =
        fs::read(&deb_path).map_err(|err| format!("Could not read downloaded package: {err}"))?;
    if !header.starts_with(b"!<arch>\n") {
        return Err("Downloaded file is not a valid Debian package.".into());
    }

    run_privileged(
        "/bin/sh",
        &[
            "-c",
            "DEBIAN_FRONTEND=noninteractive apt-get update </dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -y -- \"$1\" </dev/null",
            "minarbot-install-chrome",
            deb_str,
        ],
        password,
    )
    .await
}

async fn install_chrome_brew() -> std::result::Result<RepairOutput, String> {
    let brew = find_brew().ok_or_else(|| "Homebrew (brew) is not installed.".to_owned())?;
    let output = timeout(
        INSTALL_TIMEOUT,
        Command::new(brew)
            .args(["install", "--cask", "google-chrome"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "Homebrew install timed out after 5 minutes.".to_owned())?
    .map_err(|err| format!("Could not start Homebrew: {err}"))?;

    if output.status.success() {
        Ok(RepairOutput {
            detail: "Homebrew installed google-chrome.".into(),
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

/// Runs one fixed, server-chosen installation recipe.
pub(crate) async fn execute_recipe(
    recipe: RecipeId,
    password: Option<String>,
) -> std::result::Result<RepairOutput, String> {
    let pw = password.as_deref();
    match recipe {
        RecipeId::ChromeDebApt => install_chrome_deb_apt(pw).await,
        RecipeId::ChromiumApt => {
            run_privileged(
                "/bin/sh",
                &[
                    "-c",
                    "DEBIAN_FRONTEND=noninteractive apt-get update </dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -y chromium </dev/null",
                ],
                pw,
            )
            .await
        }
        RecipeId::ChromiumDnf => run_privileged("dnf", &["install", "-y", "chromium"], pw).await,
        RecipeId::ChromiumPacman => {
            run_privileged("pacman", &["-S", "--needed", "--noconfirm", "chromium"], pw).await
        }
        RecipeId::ChromiumZypper => {
            run_privileged(
                "zypper",
                &["--non-interactive", "install", "chromium"],
                pw,
            )
            .await
        }
        RecipeId::ChromeBrew => install_chrome_brew().await,
        RecipeId::BwrapApt => {
            run_privileged(
                "/bin/sh",
                &[
                    "-c",
                    "DEBIAN_FRONTEND=noninteractive apt-get update </dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap </dev/null",
                ],
                pw,
            )
            .await
        }
        RecipeId::BwrapDnf => run_privileged("dnf", &["install", "-y", "bubblewrap"], pw).await,
        RecipeId::BwrapPacman => {
            run_privileged(
                "pacman",
                &["-S", "--needed", "--noconfirm", "bubblewrap"],
                pw,
            )
            .await
        }
        RecipeId::BwrapZypper => {
            run_privileged(
                "zypper",
                &["--non-interactive", "install", "bubblewrap"],
                pw,
            )
            .await
        }
    }
}
