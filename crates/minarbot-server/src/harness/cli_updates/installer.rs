//! Resolves how each CLI coding harness is installed on this machine and runs
//! its official updater without requesting elevated privileges or replacing
//! `$HOME`.

use crate::{
    harness::{self, process::ProbeHome},
    AppState,
};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

const UPDATE_TIMEOUT: Duration = Duration::from_secs(180);
const OUTPUT_LIMIT: usize = 256 * 1024;
const STDERR_LIMIT: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallPlan {
    pub(super) executable: PathBuf,
    pub(super) canonical: PathBuf,
    pub(super) method: &'static str,
    pub(super) method_label: &'static str,
    pub(super) can_update: bool,
    pub(super) program: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) manual_command: Option<String>,
    pub(super) reason: Option<String>,
}

pub(super) fn npm_package(runtime: &str) -> Option<&'static str> {
    match runtime {
        "codex" => Some("@openai/codex"),
        "claude" => Some("@anthropic-ai/claude-code"),
        "pi" => Some("@earendil-works/pi-coding-agent"),
        "opencode" => Some("@opencode/cli"),
        "qwen" => Some("@qwen-code/qwen-code"),
        "antigravity" => None,
        _ => None,
    }
}

pub(super) fn is_executable_file(path: &Path) -> bool {
    path.is_file()
        && path
            .metadata()
            .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

/// Resolves the active executable for `runtime`, preferring an explicit
/// executable `binary_path` configured on an enabled provider instance before
/// falling back to `PATH` discovery.
pub(super) fn active_executable(state: &AppState, runtime: &str) -> Option<PathBuf> {
    if let Ok(guard) = state.database.lock() {
        let rows = crate::data::all(
            &guard.connection,
            "SELECT binary_path FROM provider_instances WHERE kind=? AND enabled=1 ORDER BY rowid",
            [runtime],
        )
        .unwrap_or_default();
        for row in rows {
            let raw = crate::data::string(&row, "binary_path").trim();
            if !raw.is_empty() {
                let candidate = PathBuf::from(raw);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    harness::executable(state, runtime)
}

fn dir_writable(dir: &Path) -> bool {
    dir.is_dir() && rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
}

fn find_tool(name: &str, hydrated_path: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(hydrated_path).collect();
    for extra in harness::home_cli_dirs() {
        if !dirs.contains(&extra) {
            dirs.push(extra);
        }
    }
    for dir in dirs {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn npm_prefix_from_canonical(canonical: &str) -> Option<PathBuf> {
    if let Some((prefix, _)) = canonical.split_once("/lib/node_modules/") {
        if !prefix.is_empty() {
            return Some(PathBuf::from(prefix));
        }
    }
    if let Some((prefix, _)) = canonical.split_once("/node_modules/") {
        if !prefix.is_empty() {
            return Some(PathBuf::from(prefix));
        }
    }
    None
}

fn standalone_args(runtime: &str) -> Vec<String> {
    match runtime {
        "pi" => vec!["update".into(), "self".into()],
        "opencode" => vec!["upgrade".into()],
        _ => vec!["update".into()],
    }
}

fn default_mise_root() -> Option<PathBuf> {
    std::env::var_os("MISE_DATA_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("mise"))
        })
        .or_else(|| {
            std::env::home_dir()
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".local/share/mise"))
        })
}

fn detect_mise(
    runtime: &str,
    exe_path: &Path,
    canonical: &Path,
    hydrated_path: &str,
) -> Option<InstallPlan> {
    let exe_str = exe_path.to_string_lossy();
    let canonical_str = canonical.to_string_lossy();

    let (mise_root, tool_name) = if let Some((before, after)) = canonical_str
        .split_once("/mise/installs/")
        .or_else(|| exe_str.split_once("/mise/installs/"))
    {
        let tool = after.split('/').next().filter(|s| !s.is_empty())?;
        (PathBuf::from(format!("{before}/mise")), tool.to_owned())
    } else if harness::process::mise_shim(exe_path)
        || exe_str.contains("/mise/shims/")
        || exe_str.contains("/mise/command-wrappers/")
    {
        let root = exe_str
            .split_once("/mise/shims/")
            .or_else(|| exe_str.split_once("/mise/command-wrappers/"))
            .filter(|(before, _)| !before.is_empty())
            .map(|(before, _)| PathBuf::from(format!("{before}/mise")))
            .or_else(default_mise_root)?;
        let tool = if runtime == "antigravity" {
            let installs = root.join("installs");
            if installs.join("agy").exists() && !installs.join("antigravity-cli").exists() {
                "agy".to_owned()
            } else {
                "antigravity-cli".to_owned()
            }
        } else {
            runtime.to_owned()
        };
        (root, tool)
    } else {
        return None;
    };

    let manual = format!("mise upgrade {tool_name}");
    let mise_bin =
        if canonical.file_name().is_some_and(|n| n == "mise") && is_executable_file(canonical) {
            Some(canonical.to_path_buf())
        } else {
            find_tool("mise", hydrated_path)
        };
    let writable = dir_writable(&mise_root.join("installs")) || dir_writable(&mise_root);
    if writable {
        if let Some(mise) = mise_bin {
            return Some(InstallPlan {
                executable: exe_path.to_path_buf(),
                canonical: canonical.to_path_buf(),
                method: "mise",
                method_label: "mise",
                can_update: true,
                program: mise,
                args: vec!["upgrade".into(), tool_name],
                manual_command: Some(manual),
                reason: None,
            });
        }
    }
    Some(InstallPlan {
        executable: exe_path.to_path_buf(),
        canonical: canonical.to_path_buf(),
        method: "system",
        method_label: "mise",
        can_update: false,
        program: PathBuf::new(),
        args: Vec::new(),
        manual_command: Some(manual),
        reason: Some(if writable {
            "mise executable was not found on PATH. Update it manually.".into()
        } else {
            "Installed in a read-only mise directory. Update it with your package manager.".into()
        }),
    })
}

pub(super) fn inspect_install(runtime: &str, exe_path: &Path, hydrated_path: &str) -> InstallPlan {
    let canonical = fs::canonicalize(exe_path).unwrap_or_else(|_| exe_path.to_path_buf());
    if let Some(plan) = detect_mise(runtime, exe_path, &canonical, hydrated_path) {
        return plan;
    }
    let canonical_str = canonical.to_string_lossy();
    let pkg = npm_package(runtime);

    if let Some(pkg) = pkg {
        if canonical_str.contains("/.bun/") {
            let manual = format!("bun add -g {pkg}@latest");
            let writable = canonical.parent().is_some_and(dir_writable);
            if writable {
                if let Some(bun) = find_tool("bun", hydrated_path) {
                    return InstallPlan {
                        executable: exe_path.to_path_buf(),
                        canonical,
                        method: "bun",
                        method_label: "Bun global",
                        can_update: true,
                        program: bun,
                        args: vec!["add".into(), "-g".into(), format!("{pkg}@latest")],
                        manual_command: Some(manual),
                        reason: None,
                    };
                }
            }
            return InstallPlan {
                executable: exe_path.to_path_buf(),
                canonical,
                method: "system",
                method_label: "Bun global",
                can_update: false,
                program: PathBuf::new(),
                args: Vec::new(),
                manual_command: Some(manual),
                reason: Some(if writable {
                    "Bun executable was not found on PATH. Update it manually.".into()
                } else {
                    "Installed in a read-only directory. Update it with your package manager."
                        .into()
                }),
            };
        }

        if canonical_str.contains("/pnpm/") {
            let manual = format!("pnpm add -g {pkg}@latest");
            let writable = canonical.parent().is_some_and(dir_writable);
            if writable {
                if let Some(pnpm) = find_tool("pnpm", hydrated_path) {
                    return InstallPlan {
                        executable: exe_path.to_path_buf(),
                        canonical,
                        method: "pnpm",
                        method_label: "pnpm global",
                        can_update: true,
                        program: pnpm,
                        args: vec!["add".into(), "-g".into(), format!("{pkg}@latest")],
                        manual_command: Some(manual),
                        reason: None,
                    };
                }
            }
            return InstallPlan {
                executable: exe_path.to_path_buf(),
                canonical,
                method: "system",
                method_label: "pnpm global",
                can_update: false,
                program: PathBuf::new(),
                args: Vec::new(),
                manual_command: Some(manual),
                reason: Some(if writable {
                    "pnpm executable was not found on PATH. Update it manually.".into()
                } else {
                    "Installed in a read-only directory. Update it with your package manager."
                        .into()
                }),
            };
        }

        if let Some(prefix) = npm_prefix_from_canonical(&canonical_str) {
            let manual = format!("npm install -g {pkg}@latest");
            let prefix_writable = dir_writable(&prefix);
            let parent_writable = canonical.parent().is_some_and(dir_writable);
            if prefix_writable && parent_writable {
                if let Some(npm) = find_tool("npm", hydrated_path) {
                    return InstallPlan {
                        executable: exe_path.to_path_buf(),
                        canonical,
                        method: "npm",
                        method_label: "npm global",
                        can_update: true,
                        program: npm,
                        args: vec![
                            "install".into(),
                            "-g".into(),
                            "--prefix".into(),
                            prefix.to_string_lossy().into_owned(),
                            format!("{pkg}@latest"),
                            "--no-fund".into(),
                            "--no-audit".into(),
                        ],
                        manual_command: Some(manual),
                        reason: None,
                    };
                }
            }
            return InstallPlan {
                executable: exe_path.to_path_buf(),
                canonical,
                method: "system",
                method_label: "System npm package",
                can_update: false,
                program: PathBuf::new(),
                args: Vec::new(),
                manual_command: Some(manual),
                reason: Some(if prefix_writable && parent_writable {
                    "npm executable was not found on PATH. Update it manually.".into()
                } else {
                    "Installed in a read-only directory. Update it with your package manager."
                        .into()
                }),
            };
        }
    }

    let exe_writable = exe_path.parent().is_some_and(dir_writable);
    let canon_writable = canonical.parent().is_some_and(dir_writable);
    if exe_writable && canon_writable {
        let args = standalone_args(runtime);
        let manual = format!(
            "{} {}",
            exe_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(runtime),
            args.join(" ")
        );
        InstallPlan {
            executable: exe_path.to_path_buf(),
            canonical,
            method: "standalone",
            method_label: "Standalone CLI",
            can_update: true,
            program: exe_path.to_path_buf(),
            args,
            manual_command: Some(manual),
            reason: None,
        }
    } else {
        InstallPlan {
            executable: exe_path.to_path_buf(),
            canonical,
            method: "system",
            method_label: "System package",
            can_update: false,
            program: PathBuf::new(),
            args: Vec::new(),
            manual_command: None,
            reason: Some(
                "Managed by system package manager (read-only path). Update through your OS package manager."
                    .into(),
            ),
        }
    }
}

fn summarize_output(stdout: &[u8], stderr: &[u8], fallback: &str) -> String {
    let pick = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| {
                line.chars()
                    .map(|c| if c.is_ascii_control() { ' ' } else { c })
                    .take(240)
                    .collect::<String>()
            })
    };
    pick(stderr)
        .or_else(|| pick(stdout))
        .unwrap_or_else(|| fallback.to_owned())
}

/// Runs the resolved updater while preserving the owner's real `$HOME` so
/// self-updaters and global package managers update the actual installation.
pub(super) async fn run_installer(
    state: &AppState,
    plan: &InstallPlan,
) -> std::result::Result<String, String> {
    if !plan.can_update {
        return Err(plan
            .reason
            .clone()
            .unwrap_or_else(|| "Automatic update is unavailable for this installation.".into()));
    }
    let scratch = ProbeHome::new().map_err(|err| format!("Could not prepare updater: {err}"))?;
    let mut env: HashMap<String, String> = HashMap::new();
    for key in [
        "HOME",
        "LANG",
        "LC_ALL",
        "TERM",
        "USER",
        "LOGNAME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "NPM_CONFIG_REGISTRY",
        "npm_config_registry",
    ] {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                env.insert(key.into(), value);
            }
        }
    }
    env.extend(state.config.harness.environment.clone());
    env.insert("PATH".into(), harness::path(state));
    if !env.contains_key("HOME") {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                env.insert("HOME".into(), home);
            }
        }
    }
    env.insert("TMPDIR".into(), scratch.0.to_string_lossy().into_owned());
    env.insert("CI".into(), "1".into());
    env.insert("NO_COLOR".into(), "1".into());
    if plan.method != "mise" {
        harness::mise_environment(&plan.program, &mut env);
    }

    let mut command = Command::new(&plan.program);
    command
        .args(&plan.args)
        .current_dir(&scratch.0)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|err| format!("Could not start updater: {err}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Could not read updater output.".to_owned())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Could not read updater errors.".to_owned())?;

    let outcome = tokio::time::timeout(UPDATE_TIMEOUT, async move {
        let out_task = async {
            let mut bytes = Vec::new();
            let _ = (&mut stdout)
                .take(OUTPUT_LIMIT as u64)
                .read_to_end(&mut bytes)
                .await;
            bytes
        };
        let err_task = async {
            let mut bytes = Vec::new();
            let _ = (&mut stderr)
                .take(STDERR_LIMIT as u64)
                .read_to_end(&mut bytes)
                .await;
            bytes
        };
        let (out_bytes, err_bytes, status) = tokio::join!(out_task, err_task, child.wait());
        (out_bytes, err_bytes, status)
    })
    .await;

    match outcome {
        Err(_) => Err("CLI update timed out after 3 minutes.".into()),
        Ok((_, _, Err(err))) => Err(format!("Updater process failed: {err}")),
        Ok((out, err, Ok(status))) if status.success() => {
            Ok(summarize_output(&out, &err, "Updated successfully."))
        }
        Ok((out, err, Ok(status))) => {
            let fallback = format!("Updater exited with status {status}.");
            Err(summarize_output(&out, &err, &fallback))
        }
    }
}
