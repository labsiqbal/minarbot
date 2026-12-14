//! Engines reach a test server the way they reach an installed one.
//!
//! An engine binary is found on `PATH` under its command name, as an
//! installed `codex` or `claude` is: [`bin_directory`] links each configured
//! fake into a folder the kit puts first on the server's `PATH`. The Codex
//! gateway is a provider instance saved through the Providers API, with a
//! Codex home whose `config.toml` names the scripted model as its provider,
//! as an owner sets up Codex with an OpenAI-compatible provider
//! ([`open_providers`]).

use super::{Gateway, Process, ServerConfig, HERMETIC_PATH};
use crate::{
    fakes::{self, Fake},
    new_id, Result,
};
use serde_json::{json, Value};
use std::{fs, path::Path, path::PathBuf};

/// Provider instance id of the Codex gateway.
pub const GATEWAY_INSTANCE: &str = "codex-test-gateway";

impl ServerConfig {
    /// The server's `PATH`: the configured engines, the test's own prefix,
    /// then the system folders without any engine installed there.
    pub(super) fn path(&self, root: &Path) -> Result<String> {
        let engines = bin_directory(root, self)?.map(|path| path.to_string_lossy().into_owned());
        let prefix = self.options.get("testPathPrefix").and_then(Value::as_str);
        Ok(engines
            .into_iter()
            .chain(prefix.map(str::to_owned))
            .chain([system_path(root)?])
            .collect::<Vec<_>>()
            .join(":"))
    }

    /// Engine binaries by runtime; a gateway is the `codex` command.
    pub(super) fn executables(&self) -> Vec<(String, PathBuf)> {
        let mut engines: Vec<(String, PathBuf)> = self
            .options
            .get("harness")
            .and_then(|harness| harness["executables"].as_object())
            .into_iter()
            .flatten()
            .filter_map(|(runtime, path)| Some((runtime.clone(), path.as_str()?.into())))
            .collect();
        if self.options.contains_key("baseURL") {
            engines.retain(|(runtime, _)| runtime != "codex");
            if let Ok(gateway) = fakes::path(Fake::Gateway) {
                engines.push(("codex".into(), gateway));
            }
        }
        engines
    }

    pub(super) fn gateway_settings(&self) -> Option<Gateway> {
        let text = |name: &str| {
            self.options
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Some(Gateway {
            base_url: text("baseURL")?,
            api_key: text("apiKey"),
            default_model: text("defaultModel"),
            provider: text("provider"),
            stream: self.options.get("stream").and_then(Value::as_bool),
            stream_termination: text("streamTermination"),
            max_tokens: self.options.get("maxTokens").and_then(Value::as_u64),
        })
    }
}

/// Every command a server looks for on `PATH` to find an engine.
const ENGINE_COMMANDS: [&str; 8] = [
    "codex",
    "claude",
    "agy",
    "antigravity",
    "pi",
    "opencode",
    "qwen",
    "qwen-code",
];

/// [`HERMETIC_PATH`] with each folder that holds an installed engine
/// replaced by the server home's `.local/bin`, which links the folder's
/// other entries, so a test server finds only the engines its test
/// configures. A sandboxed engine still finds system tools there: the
/// sandbox mounts that folder and hides the rest of the test root.
fn system_path(root: &Path) -> Result<String> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut filtered = None;
    for folder in HERMETIC_PATH.split(':').map(PathBuf::from) {
        let canonical = fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
        if !ENGINE_COMMANDS
            .iter()
            .any(|name| canonical.join(name).exists())
        {
            folders.push(folder);
            continue;
        }
        let links = filtered.get_or_insert_with(|| root.join("home/.local/bin"));
        fs::create_dir_all(&*links)?;
        for entry in fs::read_dir(&canonical)? {
            let name = entry?.file_name();
            let link = links.join(&name);
            if ENGINE_COMMANDS.iter().any(|engine| name == *engine)
                || link.symlink_metadata().is_ok()
            {
                continue;
            }
            std::os::unix::fs::symlink(canonical.join(&name), link)?;
        }
        if !folders.contains(links) {
            folders.push(links.clone());
        }
    }
    Ok(folders
        .iter()
        .map(|folder| folder.to_string_lossy())
        .collect::<Vec<_>>()
        .join(":"))
}

/// The command a server looks for on `PATH` for `runtime`.
fn command_name(runtime: &str) -> &str {
    match runtime {
        "antigravity" => "agy",
        other => other,
    }
}

/// Links each configured engine into `<root>/engine-bin` under its command
/// name and returns the folder, or `None` when no engine is configured.
fn bin_directory(root: &Path, config: &ServerConfig) -> Result<Option<PathBuf>> {
    let directory = root.join("engine-bin");
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    let engines = config.executables();
    if engines.is_empty() {
        return Ok(None);
    }
    fs::create_dir_all(&directory)?;
    for (runtime, target) in engines {
        std::os::unix::fs::symlink(target, directory.join(command_name(&runtime)))?;
    }
    Ok(Some(directory))
}

/// Opens the Providers list once, as the app does when it starts, which
/// adds the engines installed on `PATH`; then saves the gateway provider
/// instance, creating it on the first start and updating it only when the
/// gateway changed. A hosted server has no local Providers list.
pub(super) async fn open_providers(
    process: &Process,
    root: &Path,
    config: &ServerConfig,
) -> Result<()> {
    if config.options.contains_key("auth") || config.providers_unopened {
        return Ok(());
    }
    let reply = process
        .client
        .get(format!("{}/api/provider-instances", process.origin))
        .send()
        .await?;
    // A server that needs sign-in shows its providers to signed-in owners.
    if reply.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(());
    }
    let listed: Value = reply.error_for_status()?.json().await?;
    let Some(gateway) = config.gateway_settings() else {
        return Ok(());
    };
    let home = fakes::codex_provider_home(
        root.join("gateway-codex-home"),
        &gateway.base_url,
        gateway.default_model.as_deref(),
    )?;
    let mut environment = vec![json!({
        "name": "MINARBOT_PROVIDER_KEY",
        "value": gateway.api_key.clone().unwrap_or_default(),
        "secret": true,
    })];
    for (name, value) in [
        ("MINARBOT_GATEWAY_MODEL", gateway.default_model.clone()),
        ("MINARBOT_GATEWAY_PROVIDER", gateway.provider.clone()),
        (
            "MINARBOT_GATEWAY_STREAM",
            gateway.stream.map(|stream| stream.to_string()),
        ),
        (
            "MINARBOT_GATEWAY_STREAM_TERMINATION",
            gateway.stream_termination.clone(),
        ),
        (
            "MINARBOT_GATEWAY_MAX_TOKENS",
            gateway.max_tokens.map(|tokens| tokens.to_string()),
        ),
    ] {
        if let Some(value) = value {
            environment.push(json!({"name": name, "value": value, "secret": false}));
        }
    }
    let mut body = json!({
        "instanceId": GATEWAY_INSTANCE,
        "kind": "codex",
        "displayName": "Scripted model",
        "enabled": true,
        "binaryPath": fakes::path(fakes::Fake::Gateway)?,
        "homePath": home,
        "environment": environment,
    });
    let existing = listed["providers"].as_array().and_then(|providers| {
        providers
            .iter()
            .find(|provider| provider["id"] == GATEWAY_INSTANCE)
    });
    // Saving the key again counts as a changed launch and starts new engine
    // sessions, so an unchanged gateway is left as it is across restarts.
    // The record holds a digest: the settings carry the provider key.
    let record = root.join("gateway-instance.digest");
    let settings = crate::hmac::sha256_hex(b"gateway", &[body.to_string().as_bytes()]);
    // An instance a test disabled, or whose key a restore cleared (even an
    // empty key is stored sealed), is saved again.
    let as_saved = existing.is_some_and(|provider| {
        provider["enabled"] == true
            && provider["environment"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| {
                    entry["name"] == "MINARBOT_PROVIDER_KEY" && entry["valueRedacted"] == true
                })
    });
    if as_saved && fs::read_to_string(&record).ok().as_deref() == Some(&settings) {
        return Ok(());
    }
    body["id"] = json!(new_id());
    let path = match existing {
        Some(provider) => {
            body["revision"] = provider["revision"].clone();
            format!("/api/provider-instances/{GATEWAY_INSTANCE}/update")
        }
        None => "/api/provider-instances".to_owned(),
    };
    let reply = process
        .client
        .post(format!("{}{path}", process.origin))
        .header(reqwest::header::ORIGIN, &process.origin)
        .json(&body)
        .send()
        .await?;
    let status = reply.status();
    if !status.is_success() {
        let text = reply.text().await.unwrap_or_default();
        return Err(
            format!("saving the gateway provider instance failed ({status}): {text}").into(),
        );
    }
    fs::write(record, settings)?;
    Ok(())
}
