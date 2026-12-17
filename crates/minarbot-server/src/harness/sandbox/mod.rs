//! Isolated home and Linux Bubblewrap (`bwrap`) boundary for agents configured
//! with `isolationMode = "sandboxed"`: a private home, and namespaces of their
//! own for the network, processes and IPC. The network reaches the public
//! internet and the turn's Minarbot tools through the server
//! ([`network`]), relayed inside by [`supervisor`].

pub(crate) mod network;
pub(crate) mod supervisor;

use crate::data;
use crate::harness::{config, store::Home, Result};
use crate::web::Failure;
use serde_json::json;
use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

const BWRAP: &str = "/usr/bin/bwrap";

/// What Sandboxed mode lacks on this host: a short reason for the agent form
/// and a message saying how to get it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Missing {
    pub reason: &'static str,
    pub message: &'static str,
}

const NOT_LINUX: Missing = Missing {
    reason: "Needs Linux",
    message: "Sandboxed mode runs only on Linux, so this agent did not start. Switch it to Personal to run it here.",
};
const NO_BWRAP: Missing = Missing {
    reason: "Needs bubblewrap",
    message: "Sandboxed mode needs bubblewrap, so this agent did not start. Install it (sudo apt install bubblewrap, or your system's bubblewrap package) and send the message again, or switch the agent to Personal.",
};
const NO_NAMESPACES: Missing = Missing {
    reason: "Host blocks bubblewrap",
    message: "Sandboxed mode needs bubblewrap to create user, network and process namespaces, which this host does not allow, so this agent did not start. Allow unprivileged user namespaces for bubblewrap and restart Minarbot, or switch the agent to Personal.",
};

/// The namespaces every Sandboxed agent gets.
const UNSHARE: [&str; 5] = [
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-net",
];

/// Why a Sandboxed agent cannot run on a host where `linux` says whether it
/// is Linux, `installed` whether bubblewrap is there and `runs` whether it
/// starts a sandbox with all of [`UNSHARE`].
fn missing_on(linux: bool, installed: bool, runs: impl FnOnce() -> bool) -> Option<Missing> {
    if !linux {
        Some(NOT_LINUX)
    } else if !installed {
        Some(NO_BWRAP)
    } else if !runs() {
        Some(NO_NAMESPACES)
    } else {
        None
    }
}

/// What Sandboxed mode lacks on this host, or `None` where it runs.
/// Once bubblewrap succeeds, the result is cached; if it was missing, re-probing
/// picks up an installation done while the server is running.
pub fn missing() -> Option<Missing> {
    static VERIFIED: AtomicBool = AtomicBool::new(false);
    if VERIFIED.load(Ordering::Acquire) {
        return None;
    }
    let result = missing_on(
        crate::platform::LINUX_SANDBOX,
        Path::new(BWRAP).is_file(),
        || {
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
        },
    );
    if result.is_none() {
        VERIFIED.store(true, Ordering::Release);
    }
    result
}

pub fn bwrap_available() -> bool {
    missing().is_none()
}

/// The launch of a Sandboxed agent: its engine wrapped in the sandbox, or
/// the refusal that says what the host lacks. It never runs unconfined.
pub fn sandboxed_launch(
    wrapped: Option<(PathBuf, Vec<String>)>,
    missing: Option<Missing>,
) -> Result<(PathBuf, Vec<String>)> {
    wrapped.ok_or_else(|| {
        Failure::new(
            503,
            "sandbox_unavailable",
            missing
                .map_or("Sandboxed mode could not start its sandbox, so this agent did not start. Switch it to Personal to run it here.", |missing| missing.message),
        )
    })
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| Failure::storage())?;
    file.write_all(bytes).map_err(|_| Failure::storage())
}

fn copy_credential_if_present(source: &Path, target: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(source) {
        if meta.is_file() && meta.len() <= 1024 * 1024 {
            if let Ok(bytes) = fs::read(source) {
                write_private(target, &bytes)?;
            }
        }
    }
    Ok(())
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

    let host_home = existing_env
        .get("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .filter(|p| p.is_absolute());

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
            if let Some(src) = source_home {
                let cred = data::logins::credential_name("codex");
                copy_credential_if_present(&src.join(cred), &codex.join(cred))?;
            }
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
            let source_home = existing_env
                .get("CLAUDE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| data::logins::device_folder("claude"));
            let claude = path.join(".claude");
            DirBuilder::new()
                .mode(0o700)
                .create(&claude)
                .map_err(|_| Failure::storage())?;
            if let Some(src) = source_home {
                let cred = data::logins::credential_name("claude");
                copy_credential_if_present(&src.join(cred), &claude.join(cred))?;
            }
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
                copy_credential_if_present(
                    &src.join("opencode.json"),
                    &config_dir.join("opencode.json"),
                )?;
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
                copy_credential_if_present(
                    &src.join("settings.json"),
                    &qwen_dir.join("settings.json"),
                )?;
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
/// `sockets` are mounted read-only, each at its path inside.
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
    sockets: &[(PathBuf, &str)],
) -> Option<Vec<String>> {
    let mut args = vec!["--die-with-parent".to_owned()];
    args.extend(UNSHARE.map(str::to_owned));
    for root_dir in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        push_root_entry(&mut args, root_dir);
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
    for (socket, inside) in sockets {
        args.extend([
            "--ro-bind".into(),
            socket.to_str()?.to_owned(),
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

/// The engine's command line under the sandbox, on `network`; `None` where
/// the sandbox cannot be built.
pub fn wrap_command(
    executable: &Path,
    inner_args: &[String],
    workspace: &Path,
    writable: bool,
    sandbox_home: &Path,
    env: &HashMap<String, String>,
    network: &network::Network,
) -> Option<(PathBuf, Vec<String>)> {
    if !bwrap_available() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (
            executable,
            inner_args,
            workspace,
            writable,
            sandbox_home,
            env,
            network,
        );
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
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
        Some((PathBuf::from(BWRAP), args))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandboxed_agent_never_runs_without_its_sandbox() {
        let wrapped = (PathBuf::from(BWRAP), vec!["--".to_owned()]);
        assert_eq!(
            sandboxed_launch(Some(wrapped.clone()), None).ok(),
            Some(wrapped)
        );
        for missing in [NOT_LINUX, NO_BWRAP, NO_NAMESPACES] {
            let refused = sandboxed_launch(None, Some(missing)).err();
            assert_eq!(
                refused.map(|failure| (failure.status, failure.message)),
                Some((503, missing.message.to_owned()))
            );
        }
        assert!(sandboxed_launch(None, None).is_err());
    }

    #[test]
    fn the_refusal_names_what_the_host_lacks() {
        assert_eq!(missing_on(false, true, || true), Some(NOT_LINUX));
        assert_eq!(missing_on(true, false, || true), Some(NO_BWRAP));
        assert_eq!(missing_on(true, true, || false), Some(NO_NAMESPACES));
        assert_eq!(missing_on(true, true, || true), None);
        assert!(NO_BWRAP.message.contains("apt install bubblewrap"));
    }

    #[test]
    fn prepare_home_isolates_home_and_copies_only_auth_credentials(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp =
            std::env::temp_dir().join(format!("minarbot-sandbox-test-{}", uuid::Uuid::new_v4()));
        let owner_codex = temp.join("owner-codex");
        fs::create_dir_all(&owner_codex)?;
        fs::write(owner_codex.join("auth.json"), r#"{"token":"ok"}"#)?;
        fs::write(
            owner_codex.join("AGENTS.md"),
            "PERSONAL SECRET INSTRUCTIONS",
        )?;

        let homes_root = temp.join("homes");
        fs::create_dir_all(&homes_root)?;
        let mut env = HashMap::new();
        env.insert(
            "CODEX_HOME".into(),
            owner_codex.to_string_lossy().into_owned(),
        );

        let isolated =
            prepare_home(&homes_root, "codex", &env, "fp1".into()).map_err(|e| e.message)?;
        let new_codex = PathBuf::from(
            isolated
                .environment
                .get("CODEX_HOME")
                .ok_or("missing CODEX_HOME")?,
        );
        assert!(new_codex.starts_with(&isolated.path));
        assert!(new_codex.join("auth.json").is_file());
        assert!(!new_codex.join("AGENTS.md").exists());

        // Pi, OpenCode, and Qwen Code isolate credentials without copying personal prompts.
        let owner_home = temp.join("owner-home");
        let owner_pi = owner_home.join(".pi/agent");
        let owner_oc_share = owner_home.join(".local/share/opencode");
        let owner_oc_cfg = owner_home.join(".config/opencode");
        let owner_qwen = owner_home.join(".qwen");
        for dir in [&owner_pi, &owner_oc_share, &owner_oc_cfg, &owner_qwen] {
            fs::create_dir_all(dir)?;
        }
        fs::write(owner_pi.join("auth.json"), "{}")?;
        fs::write(owner_pi.join("models.json"), "{}")?;
        fs::write(owner_pi.join("AGENTS.md"), "secret")?;
        fs::write(owner_oc_share.join("auth.json"), "{}")?;
        fs::write(owner_oc_cfg.join("opencode.json"), "{}")?;
        fs::write(owner_oc_cfg.join("AGENTS.md"), "secret")?;
        fs::write(owner_qwen.join("oauth_creds.json"), "{}")?;
        fs::write(owner_qwen.join("settings.json"), "{}")?;
        fs::write(owner_qwen.join("QWEN.md"), "secret")?;

        let mut host_env = HashMap::new();
        host_env.insert("HOME".into(), owner_home.to_string_lossy().into_owned());

        let pi_iso =
            prepare_home(&homes_root, "pi", &host_env, "fp-pi".into()).map_err(|e| e.message)?;
        assert!(pi_iso.path.join(".pi/agent/auth.json").is_file());
        assert!(pi_iso.path.join(".pi/agent/models.json").is_file());
        assert!(!pi_iso.path.join(".pi/agent/AGENTS.md").exists());

        let oc_iso = prepare_home(&homes_root, "opencode", &host_env, "fp-oc".into())
            .map_err(|e| e.message)?;
        assert!(oc_iso
            .path
            .join(".local/share/opencode/auth.json")
            .is_file());
        assert!(oc_iso.path.join(".config/opencode/opencode.json").is_file());
        assert!(!oc_iso.path.join(".config/opencode/AGENTS.md").exists());

        // Antigravity gets its sign-in, and nothing else of the owner's folder.
        let owner_agy = owner_home.join(".gemini/antigravity-cli");
        fs::create_dir_all(owner_agy.join("skills"))?;
        fs::write(owner_agy.join("antigravity-oauth-token"), "{}")?;
        fs::write(owner_home.join(".gemini/GEMINI.md"), "secret")?;
        let agy_iso = prepare_home(&homes_root, "antigravity", &host_env, "fp-agy".into())
            .map_err(|e| e.message)?;
        let agy = agy_iso.path.join(".gemini/antigravity-cli");
        assert!(agy.join("antigravity-oauth-token").is_file());
        assert!(!agy.join("skills").exists());
        assert!(!agy_iso.path.join(".gemini/GEMINI.md").exists());

        let qw_iso =
            prepare_home(&homes_root, "qwen", &host_env, "fp-qw".into()).map_err(|e| e.message)?;
        assert!(qw_iso.path.join(".qwen/oauth_creds.json").is_file());
        assert!(qw_iso.path.join(".qwen/settings.json").is_file());
        assert!(!qw_iso.path.join(".qwen/QWEN.md").exists());

        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }

    #[test]
    fn wrap_args_skips_symlink_mount_in_ro_bin_and_binds_current_exe(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let temp =
            std::env::temp_dir().join(format!("minarbot-bwrap-test-{}", uuid::Uuid::new_v4()));
        let fake_home = temp.join("home");
        let local_bin = fake_home.join(".local/bin");
        let version_dir = fake_home.join(".local/share/claude/versions");
        let server_dir = fake_home.join(".local/share/minarbot/bin");
        let workspace = temp.join("workspace");
        let sandbox_home = temp.join("sandbox-home");
        for dir in [
            &local_bin,
            &version_dir,
            &server_dir,
            &workspace,
            &sandbox_home,
        ] {
            fs::create_dir_all(dir)?;
        }
        let target_cli = version_dir.join("2.1.99");
        // The engine reports what it sees: its network interfaces and the
        // first process of its process namespace.
        fs::write(
            &target_cli,
            "#!/bin/sh\necho sandbox-ok $(grep -c : /proc/net/dev) $(cat /proc/1/comm)\n",
        )?;
        fs::set_permissions(&target_cli, fs::Permissions::from_mode(0o755))?;
        let symlink_cli = local_bin.join("claude");
        symlink(&target_cli, &symlink_cli)?;

        // The supervisor runs the engine it is given.
        let fake_server = server_dir.join("minarbot-server");
        fs::write(&fake_server, "#!/bin/sh\nshift\nexec \"$@\"\n")?;
        let socket = temp.join("proxy.sock");
        fs::write(&socket, "")?;
        fs::set_permissions(&fake_server, fs::Permissions::from_mode(0o755))?;

        let args = build_wrap_args(
            &symlink_cli,
            &[],
            &workspace,
            true,
            &sandbox_home,
            &HashMap::new(),
            Some(&fake_home),
            &fake_server,
            &[(socket.clone(), network::PROXY_SOCKET)],
        )
        .ok_or("expected wrap args")?;
        for flag in UNSHARE {
            assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
        }
        let socket_str = socket.to_string_lossy().into_owned();
        assert!(args
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == socket_str && w[2] == network::PROXY_SOCKET));
        let command = &args[args
            .iter()
            .position(|arg| arg == "--")
            .ok_or("no command")?
            + 1..];
        assert_eq!(command[1], supervisor::ARGUMENT);

        let symlink_str = symlink_cli.to_string_lossy().into_owned();
        let target_str = fs::canonicalize(&target_cli)?
            .to_string_lossy()
            .into_owned();
        let server_str = fs::canonicalize(&fake_server)?
            .to_string_lossy()
            .into_owned();

        // Must NOT bind-mount the symlink over the already read-only ~/.local/bin.
        assert!(
            !args
                .windows(3)
                .any(|w| (w[0] == "--ro-bind" || w[0] == "--ro-bind-try") && w[1] == symlink_str),
            "unexpected bind over symlink inside ro dir: {args:?}"
        );
        // Must bind canonical target CLI and current_exe (minarbot-server).
        assert!(args
            .windows(3)
            .any(|w| w[0] == "--ro-bind-try" && w[1] == target_str && w[2] == target_str));
        assert!(args
            .windows(3)
            .any(|w| w[0] == "--ro-bind-try" && w[1] == server_str && w[2] == server_str));

        // On Linux with bwrap available, verify actual execution succeeds with EXIT=0.
        if bwrap_available() {
            let output = Command::new(BWRAP).args(&args).output()?;
            assert!(
                output.status.success(),
                "bwrap failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            // Only the loopback interface, and bubblewrap as process 1.
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                "sandbox-ok 1 bwrap"
            );
        }

        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }
}
