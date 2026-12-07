//! The private home folder a harness runs in.

#[cfg(test)]
use crate::data::{self, error};
#[cfg(test)]
use crate::harness::{config, Result};
#[cfg(test)]
use crate::web::Failure;
#[cfg(test)]
use serde_json::json;
use std::{collections::HashMap, path::PathBuf};
#[cfg(test)]
use std::{
    fs::{DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
};

pub struct Home {
    pub path: PathBuf,
    pub environment: HashMap<String, String>,
    pub fingerprint: String,
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
#[cfg(test)]
fn private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| Failure::storage())?;
    file.write_all(bytes).map_err(|_| Failure::storage())
}
#[cfg(test)]
pub(in crate::harness) fn home(
    root: &Path,
    runtime: &str,
    account: Option<&data::providers::Account>,
    login: Option<(&str, &[u8])>,
    device: Option<&Path>,
    model: &str,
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
    let mut h = Home {
        path: path.clone(),
        environment: HashMap::from([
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
        ]),
        fingerprint,
    };
    if let (Some(folder), "codex") = (device, runtime) {
        // The device sign-in lives in Codex's own folder. Point Codex at it and
        // write nothing there; the CLI's own config and rules apply.
        h.environment
            .insert("CODEX_HOME".into(), folder.to_string_lossy().into_owned());
    } else if runtime == "codex" {
        let codex = path.join(".codex");
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(codex.join("rules"))
            .map_err(|_| Failure::storage())?;
        h.environment
            .insert("CODEX_HOME".into(), codex.to_string_lossy().into_owned());
        if let Some((_, bytes)) = login {
            private(&codex.join(data::logins::credential_name(runtime)), bytes)?;
            private(&codex.join("config.toml"), data::logins::CODEX_CONFIG)?;
        } else {
            let account = account
                .filter(|account| account.family == "openai-compatible" && !account.base.is_empty())
                .ok_or_else(|| {
                    error(
                        502,
                        "Codex requires an OpenAI-compatible provider in Settings.",
                    )
                })?;
            data::providers::address(&account.base)
                .map_err(|_| error(502, "Invalid Codex provider URL."))?;
            h.environment.insert(
                "MINARBOT_PROVIDER_KEY".into(),
                account
                    .key
                    .clone()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "minarbot-no-key".into()),
            );
            private(&codex.join("config.toml"),format!("model = {}\nmodel_provider = \"minarbot\"\n[model_providers.minarbot]\nname = \"Minarbot provider\"\nbase_url = {}\nwire_api = \"responses\"\nenv_key = \"MINARBOT_PROVIDER_KEY\"\nrequires_openai_auth = false\nsupports_websockets = false\n",json!(model),json!(account.base.trim_end_matches('/'))).as_bytes())?;
        }
        let mut rules = [
            "rm", "rmdir", "shred", "dd", "mkfs", "sudo", "su", "mount", "umount", "chmod",
            "chown", "kill", "pkill", "killall",
        ]
        .iter()
        .map(|s| vec![*s])
        .collect::<Vec<_>>();
        rules.extend([
            vec!["git", "push"],
            vec!["git", "reset"],
            vec!["git", "clean"],
            vec!["npm", "publish"],
            vec!["npm", "unpublish"],
            vec!["npm", "login"],
        ]);
        private(
            &codex.join("rules/default.rules"),
            rules
                .iter()
                .map(|v| format!("prefix_rule(pattern={}, decision=\"prompt\")", json!(v)))
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
        )?;
    } else if runtime == "claude" {
        if let Some((_, bytes)) = login {
            let claude = path.join(".claude");
            DirBuilder::new()
                .mode(0o700)
                .create(&claude)
                .map_err(|_| Failure::storage())?;
            private(&claude.join(data::logins::credential_name(runtime)), bytes)?;
            h.environment.insert(
                "CLAUDE_CONFIG_DIR".into(),
                claude.to_string_lossy().into_owned(),
            );
        } else if let Some(account) = account.filter(|account| !account.base.is_empty()) {
            h.environment.insert(
                "ANTHROPIC_BASE_URL".into(),
                account
                    .base
                    .trim_end_matches('/')
                    .trim_end_matches("/v1")
                    .into(),
            );
            h.environment.insert(
                "ANTHROPIC_API_KEY".into(),
                account
                    .key
                    .clone()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "minarbot-no-key".into()),
            );
            h.environment.insert(
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
                "1".into(),
            );
        }
    }
    Ok(h)
}
