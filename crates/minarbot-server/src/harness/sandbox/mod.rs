//! Isolated home and OS sandbox boundary for agents configured with
//! `isolationMode = "sandboxed"`: Bubblewrap (`bwrap`) with user, mount,
//! network, PID, and IPC namespaces on Linux, and Seatbelt (`sandbox-exec`)
//! with per-turn loopback endpoints on macOS.

pub(crate) mod macos;
pub(crate) mod network;
pub(crate) mod supervisor;
#[cfg(test)]
mod tests;

use crate::data;
use crate::harness::{config, store::Home, Result};
use crate::web::Failure;
use serde_json::json;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg_attr(target_os = "macos", allow(dead_code))]
const BWRAP: &str = "/usr/bin/bwrap";

/// What Sandboxed mode lacks on this host: a short reason for the agent form
/// and a message saying how to get it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Missing {
    pub reason: &'static str,
    pub message: &'static str,
}

#[cfg_attr(any(target_os = "linux", target_os = "macos"), allow(dead_code))]
const NOT_SUPPORTED: Missing = Missing {
    reason: "Needs Linux or macOS",
    message: "Sandboxed mode runs on Linux and macOS, so this agent did not start. Switch it to Personal to run it here.",
};
#[cfg_attr(target_os = "macos", allow(dead_code))]
const NO_BWRAP: Missing = Missing {
    reason: "Needs bubblewrap",
    message: "Sandboxed mode needs bubblewrap, so this agent did not start. Install it (sudo apt install bubblewrap, or your system's bubblewrap package) and send the message again, or switch the agent to Personal.",
};
#[cfg_attr(target_os = "macos", allow(dead_code))]
const NO_NAMESPACES: Missing = Missing {
    reason: "Host blocks bubblewrap",
    message: "Sandboxed mode needs bubblewrap to create user, network and process namespaces, which this host does not allow, so this agent did not start. Allow unprivileged user namespaces for bubblewrap and restart Minarbot, or switch the agent to Personal.",
};

/// The namespaces every Sandboxed agent gets on Linux.
#[cfg_attr(target_os = "macos", allow(dead_code))]
const UNSHARE: [&str; 5] = [
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-net",
];

/// Why a Sandboxed agent cannot run on a Linux host where `supported` says
/// whether the OS supports Sandboxed mode, `installed` whether bubblewrap is
/// present, and `runs` whether it starts a sandbox with all of [`UNSHARE`].
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn missing_on(supported: bool, installed: bool, runs: impl FnOnce() -> bool) -> Option<Missing> {
    if !supported {
        Some(NOT_SUPPORTED)
    } else if !installed {
        Some(NO_BWRAP)
    } else if !runs() {
        Some(NO_NAMESPACES)
    } else {
        None
    }
}

/// What Sandboxed mode lacks on this host, or `None` where it runs.
/// Once the host sandbox backend succeeds, the result is cached; if it was
/// missing, re-probing picks up an installation done while the server runs.
pub fn missing() -> Option<Missing> {
    static VERIFIED: AtomicBool = AtomicBool::new(false);
    if VERIFIED.load(Ordering::Acquire) {
        return None;
    }
    #[cfg(target_os = "linux")]
    let result = missing_on(true, Path::new(BWRAP).is_file(), || {
        let check = if Path::new("/usr/bin/true").is_file() {
            "/usr/bin/true"
        } else {
            "/bin/true"
        };
        Command::new(BWRAP)
            .arg("--die-with-parent")
            .args(UNSHARE)
            .args(["--ro-bind", "/", "/", "--", check])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    #[cfg(target_os = "macos")]
    let result = macos::missing();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let result = Some(NOT_SUPPORTED);

    if result.is_none() {
        VERIFIED.store(true, Ordering::Release);
    }
    result
}

/// Whether Sandboxed agents can run on this host (`bwrap` on Linux, Seatbelt
/// `sandbox-exec` on macOS).
pub fn available() -> bool {
    missing().is_none()
}

/// The launch of a Sandboxed agent: its engine wrapped in the sandbox, or
/// the refusal that says what the host lacks. It never runs unconfined.
pub fn sandboxed_launch<T>(wrapped: Option<T>, missing: Option<Missing>) -> Result<T> {
    wrapped.ok_or_else(|| {
        Failure::new(
            503,
            "sandbox_unavailable",
            missing
                .map_or("Sandboxed mode could not start its sandbox, so this agent did not start. Switch it to Personal to run it here.", |missing| missing.message),
        )
    })
}

pub(super) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| Failure::storage())?;
    file.write_all(bytes).map_err(|_| Failure::storage())
}

fn copy_credential_if_present(source: &Path, target: &Path) -> Result<bool> {
    if let Ok(meta) = fs::symlink_metadata(source) {
        if meta.is_file() && meta.len() <= 1024 * 1024 {
            if let Ok(bytes) = fs::read(source) {
                write_private(target, &bytes)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Builds a private home directory for a sandboxed agent turn, copying only
/// minimal authentication tokens so personal CLI instructions, skills, and MCP
/// servers in `$HOME` never leak into the harness.
pub fn prepare_home(
    root: &Path,
    runtime: &str,
    existing_env: &HashMap<String, String>,
    fingerprint: String,
) -> Result<Home> {
    let path = root.join(format!(
        "{}{}",
        config::SESSION_PREFIX,
        uuid::Uuid::new_v4()
    ));
    DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .map_err(|_| Failure::storage())?;
    let mut environment = HashMap::from([
        ("HOME".into(), path.to_string_lossy().into_owned()),
        (
            "XDG_CONFIG_HOME".into(),
            path.join(".config").to_string_lossy().into_owned(),
        ),
        (
            "XDG_CACHE_HOME".into(),
            path.join(".cache").to_string_lossy().into_owned(),
        ),
        (
            "XDG_DATA_HOME".into(),
            path.join(".local/share").to_string_lossy().into_owned(),
        ),
    ]);
    for sub in [".config", ".cache", ".local/share"] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.join(sub))
            .map_err(|_| Failure::storage())?;
    }
    #[cfg(target_os = "macos")]
    {
        let tmp_dir = path.join("tmp");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&tmp_dir)
            .map_err(|_| Failure::storage())?;
        environment.insert("TMPDIR".into(), tmp_dir.to_string_lossy().into_owned());
        environment.insert(
            "CARGO_HOME".into(),
            path.join(".cargo").to_string_lossy().into_owned(),
        );
    }

    let host_home = existing_env
        .get("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .filter(|p| p.is_absolute());

    #[cfg(target_os = "linux")]
    {
        // The toolchain is already mounted read-only. Rustup otherwise
        // tries to download it into every conversation's empty home.
        environment.insert(
            "CARGO_HOME".into(),
            path.join(".cargo").to_string_lossy().into_owned(),
        );
        if let Some(rustup) = std::env::home_dir()
            .map(|p| p.join(".rustup"))
            .filter(|p| p.is_dir())
        {
            environment.insert("RUSTUP_HOME".into(), rustup.to_string_lossy().into_owned());
        }
    }

    match runtime {
        "codex" => {
            let source_home = existing_env
                .get("CODEX_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| data::logins::device_folder("codex"));
            let codex = path.join(".codex");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(codex.join("rules"))
                .map_err(|_| Failure::storage())?;
            let cred = data::logins::credential_name("codex");
            let target = codex.join(cred);
            let copied = if let Some(src) = &source_home {
                copy_credential_if_present(&src.join(cred), &target)?
            } else {
                false
            };
            #[cfg(target_os = "macos")]
            if !copied {
                macos::stage_keychain_credential_if_needed(
                    "codex",
                    existing_env,
                    source_home.as_deref(),
                    None,
                    &target,
                )?;
            }
            #[cfg(not(target_os = "macos"))]
            let _ = copied;
            write_private(&codex.join("config.toml"), data::logins::CODEX_CONFIG)?;
            let rules = [
                "rm", "rmdir", "shred", "dd", "mkfs", "sudo", "su", "mount", "umount", "chmod",
                "chown", "kill", "pkill", "killall",
            ]
            .iter()
            .map(|cmd| format!("prefix_rule(pattern={}, decision=\"prompt\")", json!([cmd])))
            .collect::<Vec<_>>()
            .join("\n");
            write_private(&codex.join("rules/default.rules"), rules.as_bytes())?;
            environment.insert("CODEX_HOME".into(), codex.to_string_lossy().into_owned());
        }
        "claude" => {
            let explicit_config_dir = existing_env
                .get("CLAUDE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("CLAUDE_CONFIG_DIR")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                });
            let source_home = explicit_config_dir
                .clone()
                .or_else(|| data::logins::device_folder("claude"));
            let claude = path.join(".claude");
            DirBuilder::new()
                .mode(0o700)
                .create(&claude)
                .map_err(|_| Failure::storage())?;
            let cred = data::logins::credential_name("claude");
            let target = claude.join(cred);
            let copied = if let Some(src) = &source_home {
                copy_credential_if_present(&src.join(cred), &target)?
            } else {
                false
            };
            #[cfg(target_os = "macos")]
            {
                environment.insert(
                    "CLAUDE_CODE_TMPDIR".into(),
                    path.join("tmp").to_string_lossy().into_owned(),
                );
                if !copied {
                    macos::stage_keychain_credential_if_needed(
                        "claude",
                        existing_env,
                        source_home.as_deref(),
                        explicit_config_dir.as_deref(),
                        &target,
                    )?;
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = copied;
            environment.insert(
                "CLAUDE_CONFIG_DIR".into(),
                claude.to_string_lossy().into_owned(),
            );
        }
        "antigravity" => {
            // `agy` keeps its Google sign-in in one file under its folder.
            let folder = Path::new(".gemini/antigravity-cli");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path.join(folder))
                .map_err(|_| Failure::storage())?;
            if let Some(h) = &host_home {
                let token = folder.join("antigravity-oauth-token");
                copy_credential_if_present(&h.join(&token), &path.join(&token))?;
            }
        }
        "pi" => {
            let source_dir = existing_env
                .get("PI_CODING_AGENT_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("PI_CODING_AGENT_DIR")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                })
                .or_else(|| host_home.as_ref().map(|h| h.join(".pi/agent")));
            let pi_dir = path.join(".pi/agent");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&pi_dir)
                .map_err(|_| Failure::storage())?;
            if let Some(src) = source_dir {
                copy_credential_if_present(&src.join("auth.json"), &pi_dir.join("auth.json"))?;
                copy_credential_if_present(&src.join("models.json"), &pi_dir.join("models.json"))?;
            }
            environment.insert(
                "PI_CODING_AGENT_DIR".into(),
                pi_dir.to_string_lossy().into_owned(),
            );
        }
        "opencode" => {
            let share_dir = path.join(".local/share/opencode");
            let config_dir = path.join(".config/opencode");
            for dir in [&share_dir, &config_dir] {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)
                    .map_err(|_| Failure::storage())?;
            }
            if let Some(h) = &host_home {
                copy_credential_if_present(
                    &h.join(".local/share/opencode/auth.json"),
                    &share_dir.join("auth.json"),
                )?;
            }
            let source_cfg = existing_env
                .get("OPENCODE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("OPENCODE_CONFIG_DIR")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                })
                .or_else(|| host_home.as_ref().map(|h| h.join(".config/opencode")));
            if let Some(src) = source_cfg {
                if let Ok(raw) = fs::read_to_string(src.join("opencode.json")) {
                    if let Some(clean) = crate::harness::store::sanitize_opencode_config(&raw) {
                        write_private(&config_dir.join("opencode.json"), clean.as_bytes())?;
                    }
                }
            }
            environment.insert(
                "OPENCODE_CONFIG_DIR".into(),
                config_dir.to_string_lossy().into_owned(),
            );
        }
        "qwen" => {
            let source_dir = existing_env
                .get("QWEN_CODE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("QWEN_CODE_HOME")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                })
                .or_else(|| host_home.as_ref().map(|h| h.join(".qwen")));
            let qwen_dir = path.join(".qwen");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&qwen_dir)
                .map_err(|_| Failure::storage())?;
            if let Some(src) = source_dir {
                copy_credential_if_present(
                    &src.join("oauth_creds.json"),
                    &qwen_dir.join("oauth_creds.json"),
                )?;
                if let Ok(raw) = fs::read_to_string(src.join("settings.json")) {
                    if let Some(clean) = crate::harness::store::sanitize_qwen_settings(&raw) {
                        write_private(&qwen_dir.join("settings.json"), clean.as_bytes())?;
                    }
                }
            }
            environment.insert(
                "QWEN_CODE_HOME".into(),
                qwen_dir.to_string_lossy().into_owned(),
            );
        }
        _ => {}
    }

    Ok(Home {
        path,
        environment,
        fingerprint,
    })
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn push_root_entry(args: &mut Vec<String>, entry: &str) {
    let path = Path::new(entry);
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        if let Ok(target) = fs::read_link(path) {
            if let Some(target_str) = target.to_str() {
                args.extend(["--symlink".into(), target_str.into(), entry.into()]);
            }
        }
    } else if meta.is_dir() {
        args.extend(["--ro-bind".into(), entry.into(), entry.into()]);
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn bind_executable(
    args: &mut Vec<String>,
    exe: &Path,
    ro_dirs: &[PathBuf],
    bound: &mut Vec<PathBuf>,
) -> Option<()> {
    let inside_ro = |p: &Path, bound: &[PathBuf]| {
        p.starts_with("/usr")
            || ro_dirs.iter().any(|dir| p.starts_with(dir))
            || bound.iter().any(|existing| existing == p)
    };
    let real = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    if !inside_ro(&real, bound) {
        let exe_str = real.to_str()?;
        args.extend(["--ro-bind-try".into(), exe_str.into(), exe_str.into()]);
        bound.push(real.clone());
    }
    // Never bind-mount a symlink over an already read-only directory (e.g.
    // `~/.local/bin/claude -> ~/.local/share/claude/versions/...`): binding the
    // canonical target above lets the existing symlink resolve cleanly without
    // making bwrap fail with `Can't create file`.
    if exe.is_absolute() && exe != real && !inside_ro(exe, bound) {
        let orig_str = exe.to_str()?;
        args.extend(["--ro-bind-try".into(), orig_str.into(), orig_str.into()]);
        bound.push(exe.to_path_buf());
    }
    Some(())
}

/// The engine's command line under the sandbox: `supervisor` (this server's
/// binary) starts first in it and runs `executable` with `inner_args`.
/// The proxy sockets and optional project index are mounted read-only.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[allow(clippy::too_many_arguments)]
fn build_wrap_args(
    executable: &Path,
    inner_args: &[String],
    workspace: &Path,
    writable: bool,
    sandbox_home: &Path,
    env: &HashMap<String, String>,
    host_home: Option<&Path>,
    supervisor: &Path,
    mounts: &[(PathBuf, &str)],
) -> Option<Vec<String>> {
    let mut args = vec!["--die-with-parent".to_owned()];
    args.extend(UNSHARE.map(str::to_owned));
    for root_dir in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        push_root_entry(&mut args, root_dir);
    }
    for (link, target) in crate::sandbox::bwrap::compiler_links() {
        args.extend(["--symlink".into(), target.to_str()?.into(), link.into()]);
    }
    for etc_entry in [
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
        "/etc/passwd",
        "/etc/group",
        "/etc/localtime",
        "/etc/ld.so.cache",
        "/etc/ssl",
        "/etc/ca-certificates",
        "/etc/pki",
    ] {
        if Path::new(etc_entry).exists() {
            args.extend(["--ro-bind-try".into(), etc_entry.into(), etc_entry.into()]);
        }
    }
    args.extend([
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ]);

    let mut ro_dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = host_home.filter(|h| h.is_absolute() && *h != Path::new("/")) {
        if home.is_dir() {
            let h = home.to_str()?;
            args.extend(["--tmpfs".into(), h.into()]);
            for tool_rel in crate::sandbox::macos_tools::USER_TOOLCHAIN_DIRS {
                let candidate = home.join(tool_rel);
                if candidate.exists() {
                    if let Some(c) = candidate.to_str() {
                        args.extend(["--ro-bind-try".into(), c.into(), c.into()]);
                        ro_dirs.push(candidate);
                    }
                }
            }
        }
    }

    for key in ["MISE_DATA_DIR", "MISE_CACHE_DIR", "MISE_CONFIG_DIR"] {
        if let Some(dir) = env.get(key) {
            let p = Path::new(dir);
            if p.exists() && p.is_absolute() {
                args.extend(["--ro-bind-try".into(), dir.clone(), dir.clone()]);
                ro_dirs.push(p.to_path_buf());
            }
        }
    }

    let mut bound = Vec::new();
    bind_executable(&mut args, executable, &ro_dirs, &mut bound)?;
    bind_executable(&mut args, supervisor, &ro_dirs, &mut bound)?;
    args.extend(["--dir".into(), "/run/minarbot".into()]);
    for (source, inside) in mounts {
        args.extend([
            "--ro-bind".into(),
            source.to_str()?.to_owned(),
            (*inside).to_owned(),
        ]);
    }

    let sandbox_str = sandbox_home.to_str()?;
    args.extend(["--bind".into(), sandbox_str.into(), sandbox_str.into()]);

    let real_workspace = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let ws_flag = if writable { "--bind" } else { "--ro-bind" };
    let ws_str = real_workspace.to_str()?;
    args.extend([ws_flag.into(), ws_str.into(), ws_str.into()]);
    if workspace != real_workspace {
        if let Some(orig_ws) = workspace.to_str() {
            args.extend([ws_flag.into(), ws_str.into(), orig_ws.into()]);
        }
    }

    args.extend(["--chdir".into(), ws_str.into(), "--".into()]);
    args.extend([
        supervisor.to_str()?.to_owned(),
        supervisor::ARGUMENT.to_owned(),
        executable.to_str()?.to_owned(),
    ]);
    args.extend(inner_args.iter().cloned());

    Some(args)
}

/// A sandboxed command line ready to launch, plus an optional sanitized
/// environment override (used on macOS where there is no in-sandbox supervisor).
pub struct WrappedCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Option<HashMap<String, String>>,
}

/// The engine's command line under the sandbox, on `network`; `None` where
/// the sandbox cannot be built.
///
/// On Linux this returns the `bwrap` command and keeps the caller's `env`
/// (`None`). On macOS it returns `/usr/bin/sandbox-exec` and a sanitized
/// environment (`Some(env)`) with filtered `PATH`, `TMPDIR`, `CARGO_HOME`, and
/// any engine-specific temp directory overrides.
#[allow(clippy::too_many_arguments)]
pub fn wrap_command(
    runtime: &str,
    executable: &Path,
    inner_args: &[String],
    workspace: &Path,
    writable: bool,
    sandbox_home: &Path,
    env: &HashMap<String, String>,
    network: &network::Network,
    opencode_port: Option<u16>,
    codegraph: Option<&crate::mcp::codegraph::Server>,
) -> Option<WrappedCommand> {
    #[cfg(not(target_os = "linux"))]
    let _ = codegraph;
    if !available() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let (program, args, launch_env) = macos::wrap_command(
            runtime,
            executable,
            inner_args,
            workspace,
            writable,
            sandbox_home,
            env,
            network,
            opencode_port,
        )?;
        Some(WrappedCommand {
            program,
            args,
            env: Some(launch_env),
        })
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (runtime, opencode_port);
        let host_home = std::env::home_dir();
        let current_exe = std::env::current_exe().ok()?;
        let args = build_wrap_args(
            executable,
            inner_args,
            workspace,
            writable,
            sandbox_home,
            env,
            host_home.as_deref(),
            &current_exe,
            &network.mounts(),
        )?;
        if let Some(server) = codegraph {
            // Bubblewrap cannot open another process's /proc descriptors
            // after it changes namespaces. Open the pinned file first, just
            // as the standalone indexer does. The engine receives no fd.
            let (source, dest) = server.engine_mount();
            let mut command = vec![
                "-c".into(),
                r#"exec 3<"$1" || exit; shift; exec "$@""#.into(),
                "minarbot-sandbox".into(),
                source.to_str()?.to_owned(),
                BWRAP.into(),
                "--ro-bind-fd".into(),
                "3".into(),
                dest.into(),
            ];
            command.extend(args);
            return Some(WrappedCommand {
                program: PathBuf::from("/bin/sh"),
                args: command,
                env: None,
            });
        }
        Some(WrappedCommand {
            program: PathBuf::from(BWRAP),
            args,
            env: None,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (
            runtime,
            executable,
            inner_args,
            workspace,
            writable,
            sandbox_home,
            env,
            network,
            opencode_port,
        );
        None
    }
}
