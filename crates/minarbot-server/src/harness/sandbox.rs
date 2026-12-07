//! Isolated home and Linux Bubblewrap (`bwrap`) boundary for agents configured
//! with `isolationMode = "sandboxed"`.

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
    sync::OnceLock,
};

const BWRAP: &str = "/usr/bin/bwrap";

pub fn bwrap_available() -> bool {
    static USABLE: OnceLock<bool> = OnceLock::new();
    *USABLE.get_or_init(|| {
        if !crate::platform::LINUX_SANDBOX || !Path::new(BWRAP).is_file() {
            return false;
        }
        let check = if Path::new("/usr/bin/true").is_file() {
            "/usr/bin/true"
        } else {
            "/bin/true"
        };
        Command::new(BWRAP)
            .args(["--die-with-parent", "--ro-bind", "/", "/", "--", check])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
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
            .join(
                "
",
            );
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
        _ => {}
    }

    Ok(Home {
        path,
        environment,
        fingerprint,
    })
}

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

pub fn wrap_command(
    executable: &Path,
    inner_args: &[String],
    workspace: &Path,
    writable: bool,
    sandbox_home: &Path,
    env: &HashMap<String, String>,
) -> Option<(PathBuf, Vec<String>)> {
    if !bwrap_available() {
        return None;
    }
    let mut args = vec!["--die-with-parent".to_owned()];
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

    let host_home = std::env::home_dir().filter(|h| h.is_absolute() && h != Path::new("/"));
    if let Some(home) = &host_home {
        if home.is_dir() {
            let h = home.to_str()?;
            args.extend(["--tmpfs".into(), h.into()]);
            for tool_rel in [".cargo/bin", ".rustup", ".local/share/mise", ".local/bin"] {
                let candidate = home.join(tool_rel);
                if candidate.exists() {
                    if let Some(c) = candidate.to_str() {
                        args.extend(["--ro-bind-try".into(), c.into(), c.into()]);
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
            }
        }
    }

    let real_exe = fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    if !real_exe.starts_with("/usr") {
        let exe_str = real_exe.to_str()?;
        args.extend(["--ro-bind".into(), exe_str.into(), exe_str.into()]);
    }
    if executable.is_absolute() && executable != real_exe && !executable.starts_with("/usr") {
        let orig_str = executable.to_str()?;
        args.extend(["--ro-bind-try".into(), orig_str.into(), orig_str.into()]);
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
    args.push(executable.to_str()?.to_owned());
    args.extend(inner_args.iter().cloned());

    Some((PathBuf::from(BWRAP), args))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }
}
