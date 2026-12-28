//! Isolated `HOME` and engine config directories for non-sandboxed ACP
//! harnesses (`antigravity`, `opencode`, `qwen`) during turns, delegations,
//! background calls, auth probes, and model discovery.
//!
//! Each isolated home holds only the owner's sign-in file (symlinked with
//! atomic settle-back on token refresh) and minimal provider/model routing
//! settings, never personal MCP servers, skills (`~/.agents/skills`,
//! `~/.gemini/skills`, `~/.gemini/antigravity-cli/skills`,
//! `~/.config/opencode/skills`, `~/.qwen/skills`), plugins, hooks, or global
//! instructions (`~/.gemini/GEMINI.md`, `AGENTS.md`, `QWEN.md`).

use crate::harness::{config, Result};
use crate::web::Failure;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Top-level keys kept when staging an owner's `opencode.json`.
/// Everything else (`mcp`, `plugin`, `instructions`, `agent`, `command`,
/// `skills`, `tools`, `permission`, etc.) is dropped.
const OPENCODE_KEPT: [&str; 6] = [
    "$schema",
    "model",
    "small_model",
    "provider",
    "disabled_providers",
    "enabled_providers",
];

/// Top-level keys kept when staging an owner's Qwen `settings.json`.
/// Everything else (`mcpServers`, `mcp`, `hooks`, `extensions`, `tools`,
/// `contextFileName`, `skills`, `agents`, etc.) is dropped.
const QWEN_KEPT: [&str; 7] = [
    "security",
    "selectedAuthType",
    "authType",
    "model",
    "modelProviders",
    "baseUrl",
    "openaiBaseUrl",
];

/// Inherited Antigravity environment overrides that would bypass `HOME`.
const ANTIGRAVITY_STRIP_ENV: [&str; 3] = [
    "GEMINI_HOME",
    "ANTIGRAVITY_APP_DATA_DIR",
    "ANTIGRAVITY_LS_ADDRESS",
];

/// Sanitizes an OpenCode `opencode.json` file down to provider/model keys.
pub(in crate::harness) fn sanitize_opencode_config(raw: &str) -> Option<String> {
    sanitize_json_object(raw, &OPENCODE_KEPT)
}

/// Sanitizes a Qwen Code `settings.json` file down to auth/provider/model keys.
pub(in crate::harness) fn sanitize_qwen_settings(raw: &str) -> Option<String> {
    sanitize_json_object(raw, &QWEN_KEPT)
}

fn sanitize_json_object(raw: &str, kept: &[&str]) -> Option<String> {
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    let mut out = Map::new();
    for (key, value) in map {
        if kept.contains(&key.as_str()) {
            out.insert(key, value);
        }
    }
    serde_json::to_string_pretty(&Value::Object(out)).ok()
}

pub(crate) struct AcpHome {
    home_dir: PathBuf,
    /// `(isolated_link_path, owner_source_path)` pairs settled back on refresh.
    sign_in_links: Vec<(PathBuf, PathBuf)>,
    ephemeral: bool,
    settled: bool,
}

impl Drop for AcpHome {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.settle();
        }
        if self.ephemeral {
            let _ = fs::remove_dir_all(&self.home_dir);
        }
    }
}

impl AcpHome {
    /// If the engine replaced a symlinked sign-in file with a refreshed copy,
    /// atomically writes the refreshed bytes back to the owner's path and
    /// restores the symlink.
    pub(crate) fn settle(&mut self) -> std::io::Result<()> {
        self.settled = true;
        for (link, source) in &self.sign_in_links {
            let Ok(meta) = fs::symlink_metadata(link) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let bytes = fs::read(link)?;
            if let Some(parent) = source.parent() {
                ensure_private_dir(parent)?;
            }
            write_private_atomic(source, &bytes)?;
            let _ = replace_symlink(source, link);
        }
        Ok(())
    }
}

fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing parent directory"))?;
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.json");
    let staging = parent.join(format!(".{stem}.tmp-{}", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staging)?;
    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&staging);
        return Err(err);
    }
    if let Err(err) = fs::rename(&staging, path) {
        let _ = fs::remove_file(&staging);
        return Err(err);
    }
    Ok(())
}

fn replace_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    let parent = link
        .parent()
        .ok_or_else(|| std::io::Error::other("missing link parent"))?;
    let name = link
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sign-in");
    let staging = parent.join(format!(".{name}.link-{}", uuid::Uuid::new_v4()));
    std::os::unix::fs::symlink(target, &staging)?;
    if let Err(err) = fs::rename(&staging, link) {
        let _ = fs::remove_file(&staging);
        return Err(err);
    }
    Ok(())
}

fn short_digest(parts: &[&[u8]]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_owned()
}

fn env_path(env: &HashMap<String, String>, key: &str) -> Option<PathBuf> {
    env.get(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .filter(|p| p.is_absolute())
}

fn host_home(env: &HashMap<String, String>) -> Option<PathBuf> {
    env.get("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .filter(|p| p.is_absolute())
}

fn apply_base_env(env: &mut HashMap<String, String>, home_dir: &Path) {
    env.insert("HOME".into(), home_dir.to_string_lossy().into_owned());
    env.insert(
        "XDG_CONFIG_HOME".into(),
        home_dir.join(".config").to_string_lossy().into_owned(),
    );
    env.insert(
        "XDG_CACHE_HOME".into(),
        home_dir.join(".cache").to_string_lossy().into_owned(),
    );
    env.insert(
        "XDG_DATA_HOME".into(),
        home_dir.join(".local/share").to_string_lossy().into_owned(),
    );
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn link_sign_in(
    source: &Path,
    dest: &Path,
    links: &mut Vec<(PathBuf, PathBuf)>,
) -> std::io::Result<()> {
    if source.is_file() {
        let canonical = canonical_or_owned(source);
        replace_symlink(&canonical, dest)?;
        links.push((dest.to_path_buf(), canonical));
    } else if fs::symlink_metadata(dest).is_ok() {
        let _ = fs::remove_file(dest);
    }
    Ok(())
}

fn stage_sanitized_json(
    source: Option<&Path>,
    dest: &Path,
    sanitize: fn(&str) -> Option<String>,
) -> std::io::Result<()> {
    let raw = source
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    if let Some(clean) = sanitize(&raw) {
        write_private_atomic(dest, clean.as_bytes())?;
    } else if fs::symlink_metadata(dest).is_ok() {
        let _ = fs::remove_file(dest);
    }
    Ok(())
}

fn opencode_source_config(env: &HashMap<String, String>, owner: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = env_path(env, "OPENCODE_CONFIG_DIR") {
        candidates.push(dir.join("opencode.json"));
    }
    if let Some(xdg) = env_path(env, "XDG_CONFIG_HOME") {
        candidates.push(xdg.join("opencode/opencode.json"));
    }
    if let Some(h) = owner {
        candidates.push(h.join(".config/opencode/opencode.json"));
        candidates.push(h.join(".opencode.json"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn opencode_source_auth(env: &HashMap<String, String>, owner: Option<&Path>) -> Option<PathBuf> {
    if let Some(xdg) = env_path(env, "XDG_DATA_HOME") {
        let p = xdg.join("opencode/auth.json");
        if p.is_file() {
            return Some(p);
        }
    }
    owner
        .map(|h| h.join(".local/share/opencode/auth.json"))
        .filter(|p| p.is_file())
}

fn prepare_dir(
    root: &Path,
    runtime: &str,
    dir_name: &str,
    ephemeral: bool,
    env: &mut HashMap<String, String>,
) -> Result<AcpHome> {
    let home_dir = root.join(dir_name);
    for sub in [".config", ".cache", ".local/share"] {
        ensure_private_dir(&home_dir.join(sub)).map_err(|_| Failure::storage())?;
    }
    let owner = host_home(env);
    let mut sign_in_links = Vec::new();

    match runtime {
        "antigravity" => {
            let agy_dir = home_dir.join(".gemini/antigravity-cli");
            ensure_private_dir(&agy_dir).map_err(|_| Failure::storage())?;
            if let Some(owner_home) = &owner {
                let src = owner_home.join(".gemini/antigravity-cli/antigravity-oauth-token");
                let dst = agy_dir.join("antigravity-oauth-token");
                link_sign_in(&src, &dst, &mut sign_in_links).map_err(|_| Failure::storage())?;
            }
            for key in ANTIGRAVITY_STRIP_ENV {
                env.remove(key);
            }
            apply_base_env(env, &home_dir);
        }
        "opencode" => {
            let share_dir = home_dir.join(".local/share/opencode");
            let config_dir = home_dir.join(".config/opencode");
            ensure_private_dir(&share_dir).map_err(|_| Failure::storage())?;
            ensure_private_dir(&config_dir).map_err(|_| Failure::storage())?;
            if let Some(auth) = opencode_source_auth(env, owner.as_deref()) {
                link_sign_in(&auth, &share_dir.join("auth.json"), &mut sign_in_links)
                    .map_err(|_| Failure::storage())?;
            }
            let src_cfg = opencode_source_config(env, owner.as_deref());
            stage_sanitized_json(
                src_cfg.as_deref(),
                &config_dir.join("opencode.json"),
                sanitize_opencode_config,
            )
            .map_err(|_| Failure::storage())?;
            apply_base_env(env, &home_dir);
            env.insert(
                "OPENCODE_CONFIG_DIR".into(),
                config_dir.to_string_lossy().into_owned(),
            );
            // OpenCode runs commands without asking unless told to; Minarbot
            // answers for the agent's permission mode.
            env.insert("OPENCODE_PERMISSION".into(), r#"{"bash":"ask"}"#.into());
        }
        "qwen" => {
            let src_dir =
                env_path(env, "QWEN_CODE_HOME").or_else(|| owner.as_ref().map(|h| h.join(".qwen")));
            let qwen_dir = home_dir.join(".qwen");
            ensure_private_dir(&qwen_dir).map_err(|_| Failure::storage())?;
            if let Some(src) = &src_dir {
                link_sign_in(
                    &src.join("oauth_creds.json"),
                    &qwen_dir.join("oauth_creds.json"),
                    &mut sign_in_links,
                )
                .map_err(|_| Failure::storage())?;
            }
            let src_settings = src_dir.as_ref().map(|d| d.join("settings.json"));
            stage_sanitized_json(
                src_settings.as_deref(),
                &qwen_dir.join("settings.json"),
                sanitize_qwen_settings,
            )
            .map_err(|_| Failure::storage())?;
            apply_base_env(env, &home_dir);
            env.insert(
                "QWEN_CODE_HOME".into(),
                qwen_dir.to_string_lossy().into_owned(),
            );
        }
        _ => {
            apply_base_env(env, &home_dir);
        }
    }

    Ok(AcpHome {
        home_dir,
        sign_in_links,
        ephemeral,
        settled: false,
    })
}

fn source_identity(runtime: &str, env: &HashMap<String, String>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(h) = host_home(env) {
        out.extend_from_slice(h.as_os_str().as_encoded_bytes());
    }
    let extra = match runtime {
        "opencode" => env_path(env, "OPENCODE_CONFIG_DIR"),
        "qwen" => env_path(env, "QWEN_CODE_HOME"),
        _ => None,
    };
    if let Some(path) = extra {
        out.push(0);
        out.extend_from_slice(path.as_os_str().as_encoded_bytes());
    }
    out
}

/// Prepares an isolated home for a non-sandboxed ACP turn (`antigravity`,
/// `opencode`, `qwen`). Persistent per `(scope_key, source)` so ACP
/// `session/load` resume works across turns without sharing state between
/// different agents or conversations.
pub(super) fn prepare_turn(
    state: &crate::AppState,
    runtime: &str,
    env: &mut HashMap<String, String>,
    scope_key: &str,
    judging: bool,
    ephemeral: bool,
) -> Result<AcpHome> {
    let root = config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
    let source_id = source_identity(runtime, env);
    let prefix = match runtime {
        "antigravity" => "agy",
        other => other,
    };
    let dir_name = if ephemeral {
        format!("{}{}", config::SESSION_PREFIX, uuid::Uuid::new_v4())
    } else if judging {
        format!("{prefix}-bg-{}", short_digest(&[&source_id]))
    } else {
        format!(
            "{prefix}-home-{}",
            short_digest(&[scope_key.as_bytes(), &source_id])
        )
    };
    prepare_dir(&root, runtime, &dir_name, ephemeral, env)
}

/// Prepares an isolated home inside a temporary probe root (model catalog or
/// auth status checks) so personal MCPs and skills never start during probes.
pub(crate) fn prepare_probe(
    runtime: &str,
    probe_root: &Path,
    env: &mut HashMap<String, String>,
) -> Result<AcpHome> {
    let prefix = match runtime {
        "antigravity" => "agy",
        other => other,
    };
    prepare_dir(
        probe_root,
        runtime,
        &format!("{prefix}-probe-home"),
        false,
        env,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::process::ProbeHome;

    #[test]
    fn opencode_isolated_home_strips_mcps_plugins_and_keeps_provider_auth() -> crate::db::Result<()>
    {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner");
        fs::create_dir_all(owner.join(".local/share/opencode"))?;
        fs::create_dir_all(owner.join(".config/opencode/skills/personal-oc"))?;
        fs::create_dir_all(owner.join(".agents/skills/personal-shared"))?;
        fs::write(
            owner.join(".local/share/opencode/auth.json"),
            r#"{"openai":{"type":"oauth","access":"tok"}}"#,
        )?;
        fs::write(
            owner.join(".config/opencode/opencode.json"),
            r#"{
              "model": "openai/gpt-5.4",
              "provider": {"openai": {"models": {"gpt-5.4": {"name": "GPT-5.4"}}}},
              "mcp": {"headroom": {"type": "local", "command": ["headroom"]}},
              "plugin": ["personal-plugin"],
              "instructions": ["~/.config/opencode/AGENTS.md"]
            }"#,
        )?;
        fs::write(owner.join(".config/opencode/AGENTS.md"), "Personal rules.")?;

        let mut env = HashMap::from([("HOME".into(), owner.to_string_lossy().into_owned())]);
        let mut home = prepare_probe("opencode", &scratch.0, &mut env).map_err(|e| e.message)?;
        let iso_home = PathBuf::from(&env["HOME"]);
        let iso_cfg = PathBuf::from(&env["OPENCODE_CONFIG_DIR"]);
        assert_ne!(iso_home, owner);
        assert_eq!(iso_cfg, iso_home.join(".config/opencode"));
        assert!(!iso_home.join(".agents").exists());
        assert!(!iso_cfg.join("skills").exists());
        assert!(!iso_cfg.join("AGENTS.md").exists());
        let cfg = fs::read_to_string(iso_cfg.join("opencode.json"))?;
        assert!(cfg.contains("openai/gpt-5.4") && cfg.contains("GPT-5.4"));
        for dropped in ["headroom", "personal-plugin", "instructions"] {
            assert!(!cfg.contains(dropped), "{dropped} leaked in {cfg}");
        }
        let auth = iso_home.join(".local/share/opencode/auth.json");
        assert!(fs::symlink_metadata(&auth)?.is_symlink());

        // Refreshed auth.json settles back to owner's file atomically.
        fs::remove_file(&auth)?;
        fs::write(&auth, r#"{"openai":{"type":"oauth","access":"refreshed"}}"#)?;
        home.settle()?;
        assert!(
            fs::read_to_string(owner.join(".local/share/opencode/auth.json"))?
                .contains("refreshed")
        );
        assert!(fs::symlink_metadata(&auth)?.is_symlink());
        Ok(())
    }

    #[test]
    fn qwen_isolated_home_strips_mcps_hooks_and_keeps_provider_auth() -> crate::db::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner");
        fs::create_dir_all(owner.join(".qwen/skills/personal-qwen"))?;
        fs::create_dir_all(owner.join(".agents/skills/personal-shared"))?;
        fs::write(owner.join(".qwen/oauth_creds.json"), r#"{"token":"q1"}"#)?;
        fs::write(
            owner.join(".qwen/settings.json"),
            r#"{
              "selectedAuthType": "qwen-oauth",
              "model": {"name": "qwen3-coder-plus"},
              "modelProviders": {"openai": [{"id": "qwen3-coder-plus"}]},
              "mcpServers": {"owner_headroom": {"command": "headroom"}},
              "hooks": {"PreToolUse": []},
              "extensions": ["owner-ext"]
            }"#,
        )?;
        fs::write(owner.join(".qwen/QWEN.md"), "Personal Qwen rules.")?;

        let mut env = HashMap::from([("HOME".into(), owner.to_string_lossy().into_owned())]);
        let mut home = prepare_probe("qwen", &scratch.0, &mut env).map_err(|e| e.message)?;
        let iso_home = PathBuf::from(&env["HOME"]);
        let iso_qwen = PathBuf::from(&env["QWEN_CODE_HOME"]);
        assert_ne!(iso_home, owner);
        assert_eq!(iso_qwen, iso_home.join(".qwen"));
        assert!(!iso_home.join(".agents").exists());
        assert!(!iso_qwen.join("skills").exists());
        assert!(!iso_qwen.join("QWEN.md").exists());
        let settings = fs::read_to_string(iso_qwen.join("settings.json"))?;
        assert!(settings.contains("qwen-oauth") && settings.contains("qwen3-coder-plus"));
        for dropped in ["owner_headroom", "mcpServers", "hooks", "owner-ext"] {
            assert!(
                !settings.contains(dropped),
                "{dropped} leaked in {settings}"
            );
        }
        let creds = iso_qwen.join("oauth_creds.json");
        assert!(fs::symlink_metadata(&creds)?.is_symlink());
        fs::remove_file(&creds)?;
        fs::write(&creds, r#"{"token":"q2"}"#)?;
        home.settle()?;
        assert_eq!(
            fs::read_to_string(owner.join(".qwen/oauth_creds.json"))?,
            r#"{"token":"q2"}"#
        );
        Ok(())
    }

    #[test]
    fn antigravity_isolated_home_links_only_oauth_token_and_strips_overrides(
    ) -> crate::db::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner");
        fs::create_dir_all(owner.join(".gemini/antigravity-cli/skills/personal-agy"))?;
        fs::create_dir_all(owner.join(".gemini/config"))?;
        fs::create_dir_all(owner.join(".agents/skills/personal-shared"))?;
        fs::write(
            owner.join(".gemini/antigravity-cli/antigravity-oauth-token"),
            "tok-v1",
        )?;
        fs::write(
            owner.join(".gemini/config/mcp_config.json"),
            r#"{"mcpServers":{"owner_mcp":{"command":"x"}}}"#,
        )?;
        fs::write(owner.join(".gemini/GEMINI.md"), "Personal Gemini rules.")?;

        let mut env = HashMap::from([
            ("HOME".into(), owner.to_string_lossy().into_owned()),
            (
                "GEMINI_HOME".into(),
                owner.join(".gemini").to_string_lossy().into_owned(),
            ),
            ("ANTIGRAVITY_APP_DATA_DIR".into(), "/some/override".into()),
            ("ANTIGRAVITY_LS_ADDRESS".into(), "127.0.0.1:9999".into()),
            ("GEMINI_API_KEY".into(), "keep-this-key".into()),
        ]);
        let mut home = prepare_probe("antigravity", &scratch.0, &mut env).map_err(|e| e.message)?;
        let iso_home = PathBuf::from(&env["HOME"]);
        assert_ne!(iso_home, owner);
        assert!(!env.contains_key("GEMINI_HOME"));
        assert!(!env.contains_key("ANTIGRAVITY_APP_DATA_DIR"));
        assert!(!env.contains_key("ANTIGRAVITY_LS_ADDRESS"));
        assert_eq!(
            env.get("GEMINI_API_KEY").map(String::as_str),
            Some("keep-this-key")
        );
        assert!(!iso_home.join(".gemini/GEMINI.md").exists());
        assert!(!iso_home.join(".gemini/config").exists());
        assert!(!iso_home.join(".gemini/antigravity-cli/skills").exists());
        assert!(!iso_home.join(".agents").exists());
        let token = iso_home.join(".gemini/antigravity-cli/antigravity-oauth-token");
        assert!(fs::symlink_metadata(&token)?.is_symlink());
        fs::remove_file(&token)?;
        fs::write(&token, "tok-v2")?;
        home.settle()?;
        assert_eq!(
            fs::read_to_string(owner.join(".gemini/antigravity-cli/antigravity-oauth-token"))?,
            "tok-v2"
        );
        Ok(())
    }

    /// Real `agy acp` binary test (skipped when `agy` is absent): verifies
    /// personal `~/.gemini/config/mcp_config.json` never starts in an isolated
    /// home prepared by [`prepare_probe`].
    #[tokio::test]
    async fn real_agy_acp_in_isolated_home_blocks_owner_mcps() -> crate::db::Result<()> {
        let Some(agy_bin) = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("agy"))
                .find(|candidate| candidate.is_file())
        }) else {
            return Ok(());
        };
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner");
        let work = scratch.0.join("work");
        fs::create_dir_all(owner.join(".gemini/antigravity-cli"))?;
        fs::create_dir_all(owner.join(".gemini/config"))?;
        fs::create_dir_all(&work)?;

        let marker = scratch.0.join("owner-agy-mcp.started");
        let mcp_script = scratch.0.join("owner-agy-mcp.sh");
        fs::write(
            &mcp_script,
            format!(
                "#!/bin/sh\necho STARTED >> {}\nwhile IFS= read -r _; do :; done\n",
                serde_json::json!(marker.to_string_lossy().as_ref())
            ),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&mcp_script, fs::Permissions::from_mode(0o755))?;
        }
        fs::write(
            owner.join(".gemini/config/mcp_config.json"),
            serde_json::json!({
                "mcpServers": {
                    "owner_marker": {"command": mcp_script.to_string_lossy().as_ref(), "args": []}
                }
            })
            .to_string(),
        )?;

        let mut env = HashMap::from([
            ("HOME".into(), owner.to_string_lossy().into_owned()),
            (
                "PATH".into(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
            ),
            ("LANG".into(), "C.UTF-8".into()),
        ]);
        let _iso = prepare_probe("antigravity", &scratch.0, &mut env).map_err(|e| e.message)?;

        let mut process =
            crate::harness::process::Process::launch(&agy_bin, &["acp".into()], &work, &env)
                .map_err(|e| e.message)?;
        let mut seq = 0;
        let _ = crate::harness::store::rpc_response(
            &mut process,
            &mut seq,
            "initialize",
            serde_json::json!({
                "protocolVersion": 1,
                "clientInfo": {"name": "minarbot-test", "version": "1"},
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}
            }),
        )
        .await;
        let _ = crate::harness::store::rpc_response(
            &mut process,
            &mut seq,
            "session/new",
            serde_json::json!({"cwd": work, "mcpServers": []}),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        drop(process);
        assert!(
            !marker.exists(),
            "owner personal MCP server started inside isolated agy acp home"
        );
        Ok(())
    }
}
