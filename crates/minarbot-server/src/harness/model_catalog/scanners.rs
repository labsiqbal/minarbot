//! Model discovery scanners for Pi (RPC + `--list-models`), OpenCode
//! (ACP + `opencode models` + `opencode.json`), and Qwen Code
//! (ACP + `~/.qwen/settings.json`).

use super::{launch_error, Model, MAX_MODELS};
use crate::{
    data::{providers, string},
    harness::{
        process::{self, Process},
        protocol, resolve_acp_args,
        store::rpc_response,
        Result,
    },
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

fn pi_thinking_options() -> Value {
    json!([{"id":"thinking","type":"string","values":["off","minimal","low","medium","high","xhigh","max"]}])
}

fn sanitize_label<'a>(candidate: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = candidate.trim();
    if !trimmed.is_empty()
        && trimmed.chars().count() <= 160
        && !trimmed.chars().any(char::is_control)
    {
        trimmed
    } else {
        fallback
    }
}

fn provider_label(name: Option<&str>, provider: &str, id: &str) -> String {
    let formatted = match name.map(str::trim).filter(|n| !n.is_empty() && *n != id) {
        Some(n) if provider.is_empty() => n.to_owned(),
        Some(n) => format!("{n} ({provider})"),
        None => id.to_owned(),
    };
    sanitize_label(&formatted, id).to_owned()
}

fn merge_model(target: &mut Vec<Model>, model: Model) {
    if let Some(existing) = target.iter_mut().find(|m| m.id == model.id) {
        if model.preferred == Some(true) && existing.preferred.is_none() {
            existing.preferred = Some(true);
        }
        if existing.label == existing.id && model.label != model.id {
            existing.label = model.label;
        }
        if existing.options.is_none() && model.options.is_some() {
            existing.options = model.options;
        }
    } else if target.len() < MAX_MODELS {
        target.push(model);
    }
}

fn merge_models(target: &mut Vec<Model>, incoming: Vec<Model>) {
    for model in incoming {
        merge_model(target, model);
    }
}

fn read_json_file(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= 2 * 1024 * 1024)
        .then(|| fs::read(path).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn home_from_env(env: &HashMap<String, String>) -> Option<PathBuf> {
    env.get("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .filter(|p| p.is_absolute())
}

async fn pi_rpc_next(process: &mut Process, id: i64, command: &str) -> Option<Value> {
    loop {
        let msg = process.next().await.ok()?;
        if msg["id"] == id || (msg["type"] == "response" && msg["command"] == command) {
            return Some(msg);
        }
    }
}

async fn pi_rpc_discover(
    executable: &Path,
    configured_args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Option<(Option<String>, Vec<Model>)> {
    let args: Vec<String> = if configured_args.is_empty() {
        [
            "--mode",
            "rpc",
            "--offline",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-themes",
            "--no-context-files",
            "--no-mcp",
            "--no-approve",
            "--no-session",
        ]
        .map(str::to_owned)
        .into()
    } else {
        configured_args.to_vec()
    };
    let mut process = Process::launch(executable, &args, cwd, env).ok()?;
    timeout(Duration::from_secs(10), async move {
        process
            .send(json!({"id": 1, "type": "get_state"}))
            .await
            .ok()?;
        let state = pi_rpc_next(&mut process, 1, "get_state").await?;
        if state["success"] != true {
            return None;
        }
        let p = string(&state["data"]["model"], "provider");
        let m = string(&state["data"]["model"], "id");
        let current_default = (!p.is_empty() && !m.is_empty()).then(|| format!("{p}/{m}"));
        process
            .send(json!({"id": 2, "type": "get_available_models"}))
            .await
            .ok()?;
        let reply = pi_rpc_next(&mut process, 2, "get_available_models").await?;
        if reply["success"] != true {
            return Some((current_default, Vec::new()));
        }
        let mut catalog = Vec::new();
        for item in reply["data"]["models"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_MODELS)
        {
            let provider = string(item, "provider").trim();
            let raw_id = string(item, "id").trim();
            if raw_id.is_empty() {
                continue;
            }
            let full_id = if provider.is_empty() {
                raw_id.to_owned()
            } else {
                format!("{provider}/{raw_id}")
            };
            if !providers::valid_model_id(&full_id) {
                continue;
            }
            let label = provider_label(item["name"].as_str(), provider, &full_id);
            let preferred = current_default.as_deref() == Some(full_id.as_str());
            let opts = if item["reasoning"] == true {
                pi_thinking_options()
            } else {
                json!([])
            };
            merge_model(
                &mut catalog,
                Model::new(&full_id, &label, preferred).with_options(opts),
            );
        }
        Some((current_default, catalog))
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn parse_pi_list_models(raw: &str, current_default: Option<&str>) -> Vec<Model> {
    let mut catalog = Vec::new();
    for line in raw.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let (Some(&first), Some(&second)) = (tokens.first(), tokens.get(1)) else {
            continue;
        };
        if first.eq_ignore_ascii_case("provider") || first.starts_with('-') {
            continue;
        }
        let full_id = format!("{first}/{second}");
        if !providers::valid_model_id(&full_id) {
            continue;
        }
        let preferred = current_default == Some(full_id.as_str());
        let reasoning = tokens
            .get(4)
            .is_some_and(|col| matches!(col.to_ascii_lowercase().as_str(), "yes" | "true"));
        let opts = if reasoning {
            pi_thinking_options()
        } else {
            json!([])
        };
        merge_model(
            &mut catalog,
            Model::new(&full_id, &full_id, preferred).with_options(opts),
        );
    }
    catalog
}

pub(super) async fn pi_models(
    executable: &Path,
    configured_args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<Vec<Model>> {
    let (had_rpc, current_default) =
        match pi_rpc_discover(executable, configured_args, cwd, env).await {
            Some((_, models)) if !models.is_empty() => return Ok(models),
            Some((default_id, _)) => (true, default_id),
            None => (false, None),
        };
    if let Some(raw) = process::capture(
        executable,
        &[
            "--list-models",
            "--offline",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-themes",
            "--no-context-files",
            "--no-mcp",
        ]
        .map(str::to_owned),
        env,
        Duration::from_secs(5),
    )
    .await
    {
        return Ok(parse_pi_list_models(&raw, current_default.as_deref()));
    }
    if had_rpc {
        Ok(Vec::new())
    } else {
        Err(launch_error("pi"))
    }
}

fn models_from_acp_rows(rows: &Value) -> Vec<Model> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"]
                .as_str()
                .filter(|id| providers::valid_model_id(id))?;
            let label = row["label"]
                .as_str()
                .map(|l| sanitize_label(l, id))
                .unwrap_or(id);
            Some(Model::new(id, label, row["default"] == true))
        })
        .collect()
}

/// Standard ACP model discovery (`initialize` + `session/new`). Returns
/// `(models, errored)` so CLI/config fallbacks still merge when `session/new` errors.
async fn standard_acp_discover(
    executable: &Path,
    launch_args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> (Vec<Model>, bool) {
    let Ok(mut process) = Process::launch(executable, launch_args, cwd, env) else {
        return (Vec::new(), true);
    };
    let params = json!({
        "protocolVersion": 1,
        "clientInfo": {"name": "minarbot", "version": crate::updates::version()},
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}
    });
    let outcome = timeout(Duration::from_secs(15), async move {
        let mut seq = 0;
        let init_reply = rpc_response(&mut process, &mut seq, "initialize", params)
            .await
            .ok()?;
        if init_reply.get("error").is_some() || init_reply["result"]["protocolVersion"] != 1 {
            return None;
        }
        let mut collected = Vec::new();
        if let Ok(sess) = rpc_response(
            &mut process,
            &mut seq,
            "session/new",
            json!({"cwd": cwd, "mcpServers": []}),
        )
        .await
        {
            if sess.get("error").is_none() && sess.get("result").is_some() {
                merge_models(
                    &mut collected,
                    models_from_acp_rows(&protocol::models(&sess["result"])),
                );
            }
        }
        merge_models(
            &mut collected,
            models_from_acp_rows(&protocol::models(&init_reply["result"])),
        );
        Some(collected)
    })
    .await;
    match outcome {
        Ok(Some(models)) => (models, false),
        _ => (Vec::new(), true),
    }
}

pub(super) fn parse_opencode_models_output(raw: &str) -> Vec<Model> {
    let mut catalog = Vec::new();
    for token in raw
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        if token.contains('/') && providers::valid_model_id(token) {
            merge_model(&mut catalog, Model::new(token, token, false));
        }
    }
    catalog
}

pub(super) fn parse_opencode_config_json(value: &Value) -> Vec<Model> {
    let mut catalog = Vec::new();
    let default_model = value["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| providers::valid_model_id(s));
    if let Some(m) = default_model {
        merge_model(&mut catalog, Model::new(m, m, true));
    }
    if let Some(providers_map) = value["provider"].as_object() {
        for (provider_id, provider_obj) in providers_map {
            let Some(models_map) = provider_obj["models"].as_object() else {
                continue;
            };
            let prefix = format!("{provider_id}/");
            for (model_key, model_obj) in models_map {
                let full_id = if model_key.starts_with(&prefix) {
                    model_key.clone()
                } else {
                    format!("{provider_id}/{model_key}")
                };
                if providers::valid_model_id(&full_id) {
                    let label = provider_label(model_obj["name"].as_str(), provider_id, &full_id);
                    merge_model(
                        &mut catalog,
                        Model::new(&full_id, &label, default_model == Some(full_id.as_str())),
                    );
                }
            }
        }
    }
    catalog
}

pub(super) async fn opencode_models(
    executable: &Path,
    configured_args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
    hydrated_path: &str,
) -> Result<Vec<Model>> {
    let args = if configured_args.is_empty() {
        resolve_acp_args("opencode", executable, hydrated_path).await
    } else {
        configured_args.to_vec()
    };
    let (mut catalog, acp_errored) = standard_acp_discover(executable, &args, cwd, env).await;
    if let Some(raw) =
        process::capture(executable, &["models".into()], env, Duration::from_secs(8)).await
    {
        merge_models(&mut catalog, parse_opencode_models_output(&raw));
    }
    let mut paths = Vec::new();
    let mut push = |p: PathBuf| {
        if !paths.contains(&p) {
            paths.push(p);
        }
    };
    if let Some(dir) = env.get("OPENCODE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        push(PathBuf::from(dir).join("opencode.json"));
    }
    if let Some(xdg) = env.get("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        push(PathBuf::from(xdg).join("opencode/opencode.json"));
    }
    if let Some(home) = home_from_env(env) {
        push(home.join(".config/opencode/opencode.json"));
        push(home.join(".opencode.json"));
    }
    for cfg_path in paths {
        if let Some(val) = read_json_file(&cfg_path) {
            merge_models(&mut catalog, parse_opencode_config_json(&val));
        }
    }
    if catalog.is_empty() && acp_errored {
        return Err(launch_error("opencode"));
    }
    Ok(catalog)
}

fn push_qwen_provider_item(
    catalog: &mut Vec<Model>,
    provider_key: &str,
    item: &Value,
    default_model: Option<&str>,
) {
    if let Some(s) = item.as_str().map(str::trim) {
        if providers::valid_model_id(s) {
            merge_model(catalog, Model::new(s, s, default_model == Some(s)));
        }
        return;
    }
    let Some(id) = item["id"]
        .as_str()
        .or_else(|| item["model"].as_str())
        .or_else(|| item["name"].as_str())
        .map(str::trim)
        .filter(|id| providers::valid_model_id(id))
    else {
        return;
    };
    let label = provider_label(
        item["name"].as_str().or_else(|| item["label"].as_str()),
        provider_key,
        id,
    );
    merge_model(catalog, Model::new(id, &label, default_model == Some(id)));
}

pub(super) fn parse_qwen_settings_json(value: &Value) -> Vec<Model> {
    let mut catalog = Vec::new();
    let default_model = value["model"]
        .as_str()
        .or_else(|| value["model"]["name"].as_str())
        .or_else(|| value["model"]["id"].as_str())
        .map(str::trim)
        .filter(|s| providers::valid_model_id(s));
    if let Some(m) = default_model {
        merge_model(&mut catalog, Model::new(m, m, true));
    }
    if let Some(providers_map) = value["modelProviders"].as_object() {
        for (provider_key, entry) in providers_map {
            if let Some(arr) = entry.as_array() {
                for item in arr {
                    push_qwen_provider_item(&mut catalog, provider_key, item, default_model);
                }
            } else if entry.is_object() {
                push_qwen_provider_item(&mut catalog, provider_key, entry, default_model);
                for item in entry["models"].as_array().into_iter().flatten() {
                    push_qwen_provider_item(&mut catalog, provider_key, item, default_model);
                }
            }
        }
    }
    catalog
}

pub(super) async fn qwen_models(
    executable: &Path,
    configured_args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
    hydrated_path: &str,
) -> Result<Vec<Model>> {
    let args = if configured_args.is_empty() {
        resolve_acp_args("qwen", executable, hydrated_path).await
    } else {
        configured_args.to_vec()
    };
    let (mut catalog, acp_errored) = standard_acp_discover(executable, &args, cwd, env).await;
    let mut paths = Vec::new();
    if let Some(dir) = env.get("QWEN_CODE_HOME").filter(|s| !s.is_empty()) {
        paths.push(PathBuf::from(dir).join("settings.json"));
    }
    if let Some(home) = home_from_env(env) {
        let candidate = home.join(".qwen/settings.json");
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    for settings_path in paths {
        if let Some(val) = read_json_file(&settings_path) {
            merge_models(&mut catalog, parse_qwen_settings_json(&val));
        }
    }
    if catalog.is_empty() && acp_errored {
        return Err(launch_error("qwen"));
    }
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_list_models_table_and_assigns_thinking_options() {
        let out = "provider  model  context  max-out  thinking  images\nopenai-codex  gpt-6.2-sol  500K  128K  yes  yes\nqwen-basalt  qwen4-35b  524.3K  32.8K  no  yes\n";
        let parsed = parse_pi_list_models(out, Some("openai-codex/gpt-6.2-sol"));
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            (parsed[0].id_str(), parsed[0].preferred),
            ("openai-codex/gpt-6.2-sol", Some(true))
        );
        assert_eq!(parsed[0].options, Some(pi_thinking_options()));
        assert_eq!(
            (parsed[1].id_str(), parsed[1].preferred, &parsed[1].options),
            ("qwen-basalt/qwen4-35b", None, &Some(json!([])))
        );
    }

    #[test]
    fn parses_opencode_models_and_config_with_dedup_and_default_promotion() {
        let mut catalog =
            parse_opencode_models_output("anthropic/claude-sonnet-4-5\nopenai/gpt-5.4\ninvalid\n");
        let cfg = json!({"model":"openai/gpt-5.4","provider":{"openai":{"models":{"gpt-5.4":{"name":"GPT-5.4"},"o4-mini":{"name":"o4 Mini"}}}}});
        merge_models(&mut catalog, parse_opencode_config_json(&cfg));
        assert_eq!(catalog.len(), 3);
        assert!(catalog.iter().any(|m| m.id_str() == "openai/gpt-5.4"
            && m.preferred == Some(true)
            && m.label == "GPT-5.4 (openai)"));
        assert!(catalog.iter().any(|m| m.id_str() == "openai/o4-mini"
            && m.preferred.is_none()
            && m.label == "o4 Mini (openai)"));
    }

    #[test]
    fn parses_qwen_settings_json_model_and_model_providers() {
        let settings = json!({
            "model": { "name": "qwen3-coder-plus" },
            "modelProviders": {
                "openai": [{"id": "qwen3-coder-plus", "name": "Qwen3 Coder Plus"}, {"id": "deepseek-v3.2", "name": "DeepSeek V3.2"}],
                "dashscope": {"model": "qwen-max-latest", "name": "Qwen Max"}
            }
        });
        let catalog = parse_qwen_settings_json(&settings);
        assert_eq!(catalog.len(), 3);
        assert_eq!(
            (
                catalog[0].id_str(),
                catalog[0].preferred,
                catalog[0].label.as_str()
            ),
            ("qwen3-coder-plus", Some(true), "Qwen3 Coder Plus (openai)")
        );
        assert_eq!(catalog[1].id_str(), "deepseek-v3.2");
        assert_eq!(
            (catalog[2].id_str(), catalog[2].label.as_str()),
            ("qwen-max-latest", "Qwen Max (dashscope)")
        );
    }
}
