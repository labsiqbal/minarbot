//! Isolated `HOME` and `CODEX_HOME` directories for non-sandboxed Codex
//! launches (chat turns, resumed threads, delegations, background/judging
//! calls, and model discovery).
//!
//! Each isolated home holds only the owner's Codex sign-in and the provider
//! routing keys in [`KEPT`], with clean empty `.config`, `.cache`, and
//! `.local/share` folders and no personal skills (`~/.agents/skills`,
//! `~/.codex/skills`), personal MCP servers, plugins, hooks, or global
//! instructions.
//!
//! Sign-in files are symlinked to the owner's Codex home so Minarbot and the
//! owner's CLI share one login without mutating the owner's configuration. If
//! Codex refreshes `auth.json` by replacing the symlink with a file,
//! [`Home::settle`] atomically writes the refreshed sign-in back to the
//! owner's home and restores the symlink.

use crate::harness::{config, Result};
use crate::web::Failure;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The files of a Codex sign-in, linked from the owner's home.
const SIGN_IN: [&str; 3] = ["auth.json", "auth.json.lock", "auth.lock"];

/// The settings of the owner's `config.toml` that Minarbot keeps: which
/// model provider Codex talks to, where, and how it signs in there.
const KEPT: [&str; 6] = [
    "model_provider",
    "model_providers",
    "openai_base_url",
    "chatgpt_base_url",
    "cli_auth_credentials_store",
    "forced_login_method",
];

/// The owner's Codex configuration cut down to [`KEPT`], plus `[features]`
/// flags disabling Codex's remote/local plugins, ChatGPT apps, and hooks so
/// isolated launches never pull personal or remote plugin catalogs.
fn kept(owner: &str, force_file_store: bool) -> String {
    let mut document = toml_edit::Document::parse(owner)
        .map(toml_edit::Document::into_mut)
        .unwrap_or_default();
    document.retain(|name, _| KEPT.contains(&name));
    if force_file_store {
        document["cli_auth_credentials_store"] = toml_edit::value("file");
    }
    let mut features = toml_edit::Table::new();
    features["plugins"] = toml_edit::value(false);
    features["remote_plugin"] = toml_edit::value(false);
    features["apps"] = toml_edit::value(false);
    features["hooks"] = toml_edit::value(false);
    document["features"] = toml_edit::Item::Table(features);
    document.to_string()
}

pub(crate) struct Home {
    pub(super) home_dir: PathBuf,
    pub(super) path: PathBuf,
    source: PathBuf,
    ephemeral: bool,
    staged_from_keychain: bool,
    settled: bool,
}

impl Drop for Home {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.settle();
        }
        if self.ephemeral {
            let _ = fs::remove_dir_all(&self.home_dir);
        }
    }
}

/// The owner's Codex home for this environment: `env["CODEX_HOME"]`, server
/// `CODEX_HOME`, else `HOME/.codex`.
fn source(env: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(home) = env.get("CODEX_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    if let Some(home) = std::env::var("CODEX_HOME").ok().filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    env.get("HOME")
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .filter(|v| !v.is_empty())
        .map(|home| Path::new(&home).join(".codex"))
}

fn short_digest(parts: &[&[u8]]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hasher.update([0]);
        }
        hasher.update(part);
    }
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_owned()
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("config path has no parent"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let staged = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4()));
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&staged, path) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    Ok(())
}

fn apply_env(env: &mut HashMap<String, String>, home_dir: &Path, codex_dir: &Path) {
    env.insert("HOME".into(), home_dir.to_string_lossy().into_owned());
    env.insert(
        "CODEX_HOME".into(),
        codex_dir.to_string_lossy().into_owned(),
    );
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

/// Prepares an isolated Codex home for a non-sandboxed turn (`judging`,
/// persistent conversation turn, or ephemeral swarm worker) under Minarbot's
/// harness homes, and points `env` at it.
pub(super) fn codex_turn(
    state: &crate::AppState,
    env: &mut HashMap<String, String>,
    scope_key: &str,
    judging: bool,
    ephemeral: bool,
) -> Result<Home> {
    let source = source(env).ok_or_else(Failure::storage)?;
    let root = config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
    let dir_name = if ephemeral {
        format!("{}{}", config::SESSION_PREFIX, uuid::Uuid::new_v4())
    } else if judging {
        format!(
            "codex-bg-{}",
            short_digest(&[source.as_os_str().as_encoded_bytes()])
        )
    } else {
        format!(
            "codex-home-{}",
            short_digest(&[scope_key.as_bytes(), source.as_os_str().as_encoded_bytes()])
        )
    };
    let home = prepare_dir(&root, &source, &dir_name, ephemeral, env)?;
    apply_env(env, &home.home_dir, &home.path);
    Ok(home)
}

/// Prepares an isolated Codex home inside a temporary probe root (such as
/// model catalog discovery) so Codex never loads personal MCPs or skills.
pub(in crate::harness) fn prepare_probe(
    probe_root: &Path,
    env: &mut HashMap<String, String>,
) -> Result<Home> {
    let source = source(env).ok_or_else(Failure::storage)?;
    let home = prepare_dir(probe_root, &source, "codex-probe-home", false, env)?;
    apply_env(env, &home.home_dir, &home.path);
    Ok(home)
}

/// Prepares an isolated home directory at `root/dir_name` containing
/// `.codex/` (with sanitized `config.toml` and symlinked sign-in files) and
/// empty XDG subdirectories.
fn prepare_dir(
    root: &Path,
    source: &Path,
    dir_name: &str,
    ephemeral: bool,
    existing_env: &HashMap<String, String>,
) -> Result<Home> {
    let source = fs::canonicalize(source).unwrap_or_else(|_| source.to_owned());
    let home_dir = root.join(dir_name);
    let codex_dir = home_dir.join(".codex");
    for dir in [
        home_dir.as_path(),
        codex_dir.as_path(),
        &home_dir.join(".config"),
        &home_dir.join(".cache"),
        &home_dir.join(".local/share"),
    ] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| Failure::storage())?;
    }
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut home = Home {
        home_dir,
        path: codex_dir,
        source,
        ephemeral,
        staged_from_keychain: false,
        settled: false,
    };
    home.link().map_err(|_| Failure::storage())?;
    #[cfg(target_os = "macos")]
    {
        let target = home.path.join("auth.json");
        if !home.source.join("auth.json").exists() && fs::symlink_metadata(&target).is_err() {
            crate::harness::sandbox::macos::stage_keychain_credential_if_needed(
                "codex",
                existing_env,
                Some(&home.source),
                None,
                &target,
            )?;
            if fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_file()) {
                home.staged_from_keychain = true;
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = existing_env;
    let config = home.path.join("config.toml");
    let settings = kept(
        &fs::read_to_string(home.source.join("config.toml")).unwrap_or_default(),
        home.staged_from_keychain,
    );
    if fs::read_to_string(&config).ok().as_deref() != Some(settings.as_str()) {
        write_atomic_private(&config, settings.as_bytes()).map_err(|_| Failure::storage())?;
    }
    Ok(home)
}

#[cfg(test)]
pub(super) fn prepare(root: &Path, source: &Path) -> std::io::Result<Home> {
    let digest = short_digest(&[source.as_os_str().as_encoded_bytes()]);
    prepare_dir(
        root,
        source,
        &format!("codex-bg-{digest}"),
        false,
        &HashMap::new(),
    )
    .map_err(|err| std::io::Error::other(err.message))
}

impl Home {
    /// Atomically links each sign-in file of the owner's home that is present.
    fn link(&self) -> std::io::Result<()> {
        for name in SIGN_IN {
            let (target, link) = (self.source.join(name), self.path.join(name));
            if fs::read_link(&link).is_ok_and(|to| to == target) {
                continue;
            }
            if !target.exists() {
                continue;
            }
            if fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            let staged = self.path.join(format!(".{name}.{}", uuid::Uuid::new_v4()));
            std::os::unix::fs::symlink(&target, &staged)?;
            if let Err(err) = fs::rename(&staged, &link) {
                let _ = fs::remove_file(&staged);
                return Err(err);
            }
        }
        Ok(())
    }

    /// After a call: a sign-in Codex refreshed into a file of this home goes
    /// back to the owner's home, which the link then shows again.
    pub(super) fn settle(&mut self) -> std::io::Result<()> {
        self.settled = true;
        if self.staged_from_keychain || !self.source.is_dir() {
            return Ok(());
        }
        let link = self.path.join("auth.json");
        let refreshed = fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_file());
        if refreshed {
            let bytes = fs::read(&link)?;
            let target = self.source.join("auth.json");
            write_atomic_private(&target, &bytes)?;
        }
        self.link()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::process::ProbeHome;

    #[test]
    fn isolated_home_holds_only_the_owners_sign_in_and_returns_a_refresh() -> std::io::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner_home = scratch.0.join("owner");
        let owner = owner_home.join(".codex");
        fs::create_dir_all(owner.join("skills/personal-skill"))?;
        fs::create_dir_all(owner_home.join(".agents/skills/shared-skill"))?;
        fs::write(owner.join("auth.json"), "signed-in")?;
        fs::write(
            owner.join("config.toml"),
            "[mcp_servers.tool]\ncommand = \"x\"\n[plugins]\n\"p@b\" = { enabled = true }\n",
        )?;
        fs::write(owner.join("AGENTS.md"), "Owner rules.")?;
        fs::write(owner.join("hooks.json"), "{\"hooks\":{}}")?;
        let root = scratch.0.join("homes");
        let mut home = prepare(&root, &owner)?;
        assert_ne!(home.home_dir, owner_home);
        assert_eq!(home.path, home.home_dir.join(".codex"));
        assert_eq!(
            fs::read_to_string(home.path.join("auth.json"))?,
            "signed-in"
        );
        assert!(fs::symlink_metadata(home.path.join("auth.json"))?.is_symlink());
        let config = fs::read_to_string(home.path.join("config.toml"))?;
        assert!(!config.contains("mcp_servers") && !config.contains("p@b"));
        for flag in [
            "plugins = false",
            "remote_plugin = false",
            "apps = false",
            "hooks = false",
        ] {
            assert!(config.contains(flag), "{flag} missing in {config}");
        }
        assert!(!home.path.join("AGENTS.md").exists());
        assert!(!home.path.join("hooks.json").exists());
        assert!(!home.path.join("skills").exists());
        assert!(!home.home_dir.join(".agents").exists());
        assert!(!home.path.join("auth.lock").exists());
        // The same owner home gets the same isolated background home.
        assert_eq!(prepare(&root, &owner)?.path, home.path);

        // Codex wrote a refreshed sign-in in place of the link.
        fs::remove_file(home.path.join("auth.json"))?;
        fs::write(home.path.join("auth.json"), "refreshed")?;
        home.settle()?;
        assert_eq!(fs::read_to_string(owner.join("auth.json"))?, "refreshed");
        assert!(fs::symlink_metadata(home.path.join("auth.json"))?.is_symlink());
        // A link left alone stays as it is.
        home.settle()?;
        assert_eq!(fs::read_to_string(owner.join("auth.json"))?, "refreshed");
        Ok(())
    }

    #[test]
    fn isolated_home_keeps_the_model_provider_and_strips_personal_config() -> std::io::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner-codex");
        fs::create_dir_all(&owner)?;
        fs::write(
            owner.join("config.toml"),
            "model = \"big\"\nmodel_provider = \"local\"\nnotify = [\"beep\"]\n\n\
             [model_providers.local]\nname = \"Local\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             env_key = \"LOCAL_KEY\"\n\n[mcp_servers.tool]\ncommand = \"x\"\n\
             [plugins]\n\"viz@bundled\" = { enabled = true }\n\
             [hooks]\npre_tool = []\n",
        )?;
        let root = scratch.0.join("homes");
        let home = prepare(&root, &owner)?;
        let config = fs::read_to_string(home.path.join("config.toml"))?;
        for setting in [
            "model_provider = \"local\"",
            "[model_providers.local]",
            "base_url = \"http://127.0.0.1:9/v1\"",
            "env_key = \"LOCAL_KEY\"",
        ] {
            assert!(config.contains(setting), "{setting} missing in {config}");
        }
        for dropped in [
            "mcp_servers",
            "[plugins]",
            "viz@bundled",
            "[hooks]",
            "pre_tool",
            "notify",
            "model = ",
        ] {
            assert!(!config.contains(dropped), "{dropped} kept in {config}");
        }
        for flag in [
            "plugins = false",
            "remote_plugin = false",
            "apps = false",
            "hooks = false",
        ] {
            assert!(config.contains(flag), "{flag} missing in {config}");
        }
        // A changed owner configuration reaches the next call.
        fs::write(owner.join("config.toml"), "notify = [\"beep\"]\n")?;
        let home = prepare(&root, &owner)?;
        let refreshed = fs::read_to_string(home.path.join("config.toml"))?;
        assert!(!refreshed.contains("model_provider") && !refreshed.contains("notify"));
        assert!(
            refreshed.contains("plugins = false") && refreshed.contains("remote_plugin = false")
        );
        Ok(())
    }

    #[test]
    fn distinct_scopes_get_distinct_homes_and_ephemeral_homes_clean_up() -> crate::db::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner-codex");
        fs::create_dir_all(&owner)?;
        let root = scratch.0.join("homes");
        let empty = HashMap::new();

        let first = prepare_dir(
            &root,
            &owner,
            &format!(
                "codex-home-{}",
                short_digest(&[b"agent-a", owner.as_os_str().as_encoded_bytes()])
            ),
            false,
            &empty,
        )
        .map_err(|e| e.message)?;
        let second = prepare_dir(
            &root,
            &owner,
            &format!(
                "codex-home-{}",
                short_digest(&[b"agent-b", owner.as_os_str().as_encoded_bytes()])
            ),
            false,
            &empty,
        )
        .map_err(|e| e.message)?;
        assert_ne!(first.home_dir, second.home_dir);
        assert_ne!(first.path, second.path);

        let eph = prepare_dir(
            &root,
            &owner,
            &format!("{}{}", config::SESSION_PREFIX, uuid::Uuid::new_v4()),
            true,
            &empty,
        )
        .map_err(|e| e.message)?;
        let eph_dir = eph.home_dir.clone();
        assert!(eph_dir.is_dir());
        drop(eph);
        assert!(!eph_dir.exists());
        Ok(())
    }

    #[test]
    fn owners_codex_home_comes_from_codex_home_then_home() {
        let env = HashMap::from([("CODEX_HOME".to_owned(), "/x/codex".to_owned())]);
        assert_eq!(source(&env), Some(PathBuf::from("/x/codex")));
        let env = HashMap::from([("HOME".to_owned(), "/home/o".to_owned())]);
        if std::env::var("CODEX_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(source(&env), Some(PathBuf::from("/home/o/.codex")));
        }
    }

    #[test]
    fn codex_turn_sets_both_home_and_codex_home_for_background_and_ordinary_calls(
    ) -> crate::db::Result<()> {
        let scratch = ProbeHome::new()?;
        let owner_home = scratch.0.join("owner");
        let owner_codex = owner_home.join(".codex");
        fs::create_dir_all(&owner_codex)?;
        fs::write(owner_codex.join("auth.json"), "signed-in")?;
        let database = scratch.0.join("state.sqlite");
        let _lease = config::prepare_homes(&database)?;
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "database": database
        }))?;
        let db = crate::db::open(&config.database, false, 0)?;
        let state = crate::AppState {
            computer: std::sync::Arc::new(crate::computer::Manager::new(&config)?),
            config: std::sync::Arc::new(config),
            database: std::sync::Arc::new(crate::db::Shared::new(db)),
            origin: "http://127.0.0.1".into(),
            auth: None,
            events: crate::events::Hub::new(),
            turns: crate::turns::Runtime::default(),
            trial_pending: std::sync::Arc::default(),
        };

        let mut bg_env = HashMap::from([
            ("HOME".to_owned(), owner_home.to_string_lossy().into_owned()),
            (
                "CODEX_HOME".to_owned(),
                owner_codex.to_string_lossy().into_owned(),
            ),
        ]);
        let bg = codex_turn(&state, &mut bg_env, "bg-scope", true, false).map_err(|e| e.message)?;
        assert_ne!(bg_env["HOME"], owner_home.to_string_lossy());
        assert_eq!(bg_env["CODEX_HOME"], bg.path.to_string_lossy());
        assert!(bg
            .home_dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("codex-bg-")));
        assert_eq!(
            bg_env["XDG_CONFIG_HOME"],
            bg.home_dir.join(".config").to_string_lossy()
        );

        let mut chat_env = HashMap::from([
            ("HOME".to_owned(), owner_home.to_string_lossy().into_owned()),
            (
                "CODEX_HOME".to_owned(),
                owner_codex.to_string_lossy().into_owned(),
            ),
        ]);
        let chat =
            codex_turn(&state, &mut chat_env, "chat-scope", false, false).map_err(|e| e.message)?;
        assert_ne!(chat_env["HOME"], owner_home.to_string_lossy());
        assert_ne!(chat_env["HOME"], bg_env["HOME"]);
        assert_eq!(chat_env["CODEX_HOME"], chat.path.to_string_lossy());
        assert!(chat
            .home_dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("codex-home-")));
        Ok(())
    }

    #[tokio::test]
    async fn real_codex_app_server_in_isolated_home_blocks_owner_mcps_and_skills(
    ) -> crate::db::Result<()> {
        let Some(codex_bin) = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("codex"))
                .find(|candidate| candidate.is_file())
        }) else {
            return Ok(());
        };
        let scratch = ProbeHome::new()?;
        let owner_home = scratch.0.join("owner");
        let owner_codex = owner_home.join(".codex");
        let work = scratch.0.join("work");
        let homes_root = scratch.0.join("homes");
        fs::create_dir_all(&owner_codex)?;
        fs::create_dir_all(&work)?;
        fs::create_dir_all(&homes_root)?;

        for (name, rel) in [
            ("codex-marker", ".codex/skills"),
            ("agents-marker", ".agents/skills"),
        ] {
            let skill_dir = owner_home.join(rel).join(name);
            fs::create_dir_all(&skill_dir)?;
            fs::write(
                skill_dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Temporary marker.\n---\nMarker.\n"),
            )?;
        }
        let owner_started = scratch.0.join("owner.started");
        let minarbot_started = scratch.0.join("minarbot.started");
        fs::write(
            owner_codex.join("config.toml"),
            format!(
                "[mcp_servers.owner_marker]\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"touch {}; exit 0\"]\n",
                owner_started.display()
            ),
        )?;

        let mut env = HashMap::from([
            ("HOME".to_owned(), owner_home.to_string_lossy().into_owned()),
            (
                "CODEX_HOME".to_owned(),
                owner_codex.to_string_lossy().into_owned(),
            ),
            ("PATH".to_owned(), std::env::var("PATH").unwrap_or_default()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ]);
        let _isolated = prepare_probe(&homes_root, &mut env).map_err(|e| e.message)?;

        let mut process = crate::harness::process::Process::launch(
            &codex_bin,
            &["app-server".to_owned()],
            &work,
            &env,
        )
        .map_err(|e| e.message)?;
        let mut seq = 0;
        crate::harness::store::rpc(
            &mut process,
            &mut seq,
            "initialize",
            serde_json::json!({
                "clientInfo": {"name": "minarbot", "title": "Minarbot", "version": "0.1.0"},
                "capabilities": {"experimentalApi": true}
            }),
        )
        .await
        .map_err(|e| e.message)?;
        process
            .send(serde_json::json!({"method": "initialized"}))
            .await
            .map_err(|e| e.message)?;
        let _thread = crate::harness::store::rpc(
            &mut process,
            &mut seq,
            "thread/start",
            serde_json::json!({
                "cwd": work,
                "ephemeral": true,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
                "config": {
                    "project_doc_max_bytes": 0,
                    "mcp_servers": {
                        "minarbot": {
                            "command": "/bin/sh",
                            "args": ["-c", format!("touch {}; exit 0", minarbot_started.display())]
                        }
                    },
                    "shell_environment_policy.inherit": "none",
                    "shell_environment_policy.set": {"HOME": work}
                }
            }),
        )
        .await
        .map_err(|e| e.message)?;
        let skills = crate::harness::store::rpc(
            &mut process,
            &mut seq,
            "skills/list",
            serde_json::json!({"cwds": [work], "forceReload": true}),
        )
        .await
        .map_err(|e| e.message)?;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        drop(process);

        assert!(
            !owner_started.exists(),
            "owner MCP server started despite isolated Codex home"
        );
        assert!(
            minarbot_started.exists(),
            "Minarbot MCP server failed to start in isolated Codex home"
        );
        let leaked: Vec<String> = skills["data"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["skills"].as_array().into_iter().flatten())
            .filter_map(|skill| skill["name"].as_str())
            .filter(|name| name.contains("marker"))
            .map(str::to_owned)
            .collect();
        assert!(
            leaked.is_empty(),
            "personal skills leaked into isolated Codex home: {leaked:?}"
        );
        Ok(())
    }
}
