//! OpenAI-compatible HTTP provider instances (`vLLM`, `Ollama`, `llama.cpp`,
//! `SGLang`, Colab GPU endpoints, `OpenRouter`, and custom `/v1` routers).

use crate::{
    data::{closed, error, providers, string, Result},
    harness::model_catalog::Model,
    web::Failure,
    AppState,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub(crate) const KIND: &str = "openai-compatible";
pub(crate) const ENV_BASE_URL: &str = "OPENAI_BASE_URL";
pub(crate) const ENV_API_KEY: &str = "OPENAI_API_KEY";
pub(crate) const ENV_DEFAULT_MODEL: &str = "OPENAI_DEFAULT_MODEL";
pub(crate) const ENV_STREAM: &str = "OPENAI_STREAM";

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

fn raw_entries(row: &Value) -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(string(row, "environment")).unwrap_or_default()
}

pub(crate) fn raw_env(row: &Value, key: &str) -> Option<String> {
    raw_entries(row).into_iter().find_map(|entry| {
        (string(&entry, "name") == key)
            .then(|| string(&entry, "value").trim().to_owned())
            .filter(|v| !v.is_empty())
    })
}

pub(crate) fn default_model_from_row(row: &Value) -> String {
    raw_env(row, ENV_DEFAULT_MODEL).unwrap_or_default()
}

fn has_api_key(row: &Value) -> bool {
    raw_entries(row).into_iter().any(|entry| {
        string(&entry, "name") == ENV_API_KEY
            && (entry["valueRedacted"] == true || !string(&entry, "value").trim().is_empty())
    })
}

pub(crate) fn local_status(row: &Value) -> Value {
    let Some(base) = raw_env(row, ENV_BASE_URL) else {
        return json!({
            "status": "unauthenticated",
            "reason": "Configure a Base URL in Settings > Providers."
        });
    };
    if providers::openai_address(&base).is_err() {
        return json!({
            "status": "unauthenticated",
            "reason": "Base URL must use HTTPS, or HTTP on localhost, LAN, or Tailscale."
        });
    }
    let method = if has_api_key(row) {
        "API key"
    } else {
        "HTTP endpoint"
    };
    json!({"status": "authenticated", "method": method})
}

pub(crate) fn ready_row(row: &Value) -> bool {
    row["enabled"] == 1
        && raw_env(row, ENV_BASE_URL).is_some_and(|base| providers::openai_address(&base).is_ok())
}

pub(crate) fn normalized_base(env: &HashMap<String, String>) -> Result<String> {
    let raw = env
        .get(ENV_BASE_URL)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            error(
                503,
                "Configure OPENAI_BASE_URL on this OpenAI-compatible provider.",
            )
        })?;
    let url = providers::openai_address(raw)
        .map_err(|_| error(400, "Invalid OpenAI-compatible Base URL."))?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn http_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|_| Failure::storage())
}

fn parse_models_payload(payload: &Value, default_model: Option<&str>) -> Vec<Model> {
    let items = payload["data"]
        .as_array()
        .or_else(|| payload["models"].as_array())
        .or_else(|| payload.as_array());
    let mut catalog = Vec::new();
    if let Some(items) = items {
        for item in items.iter().take(2_000) {
            let id = item
                .as_str()
                .or_else(|| item["id"].as_str())
                .map(str::trim)
                .filter(|id| {
                    !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control)
                });
            let Some(id) = id else { continue };
            let label = item["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control))
                .unwrap_or(id);
            let preferred = default_model.is_some_and(|d| d == id);
            catalog.push(Model::new(id, label, preferred));
        }
    }
    if let Some(def) = default_model.map(str::trim).filter(|d| !d.is_empty()) {
        if !catalog.iter().any(|m| m.id_str() == def) {
            catalog.insert(0, Model::new(def, def, true));
        }
    }
    catalog
}

pub(crate) async fn discover_models(env: &HashMap<String, String>) -> Result<Vec<Model>> {
    let base = normalized_base(env)?;
    let key = env
        .get(ENV_API_KEY)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let default_model = env
        .get(ENV_DEFAULT_MODEL)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let client = http_client(HTTP_TIMEOUT)?;
    let mut req = client.get(format!("{base}/models"));
    if let Some(key) = key {
        req = req.bearer_auth(key);
    }
    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(_) => {
            return Err(error(
                502,
                "Could not reach the OpenAI-compatible /models endpoint.",
            ))
        }
    };
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(error(
            502,
            "OpenAI-compatible endpoint rejected the API key (401/403).",
        ));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        if let Some(def) = default_model {
            return Ok(vec![Model::new(def, def, true)]);
        }
        return Ok(Vec::new());
    }
    if !status.is_success() {
        return Err(error(
            502,
            format!(
                "OpenAI-compatible /models returned HTTP {}.",
                status.as_u16()
            ),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|_| error(502, "Failed reading OpenAI-compatible /models response."))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(error(
            502,
            "OpenAI-compatible /models response is too large.",
        ));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| error(502, "OpenAI-compatible /models did not return valid JSON."))?;
    Ok(parse_models_payload(&value, default_model))
}

pub(crate) async fn test_connection(state: &AppState, id: &str, body: &Value) -> Result<Value> {
    if !closed(body, &["id", "instanceId", "model"]) {
        return Err(error(400, "Invalid connection test request."));
    }
    let (kind, _, _, env) = super::launch_config(state, id)?
        .ok_or_else(|| error(404, "Provider instance not found."))?;
    if kind != KIND {
        return Err(error(
            400,
            "Connection testing is supported for OpenAI-compatible providers.",
        ));
    }
    let started = Instant::now();
    let models = discover_models(&env).await?;
    let override_model = body["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.get(ENV_DEFAULT_MODEL)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        });
    if models.is_empty() {
        if let Some(model) = override_model {
            let base = normalized_base(&env)?;
            let client = http_client(HTTP_TIMEOUT)?;
            let mut req = client
                .post(format!("{base}/chat/completions"))
                .json(&json!({
                    "model": model,
                    "messages": [{"role": "user", "content": "ping"}],
                    "max_tokens": 1,
                    "stream": false
                }));
            if let Some(key) = env
                .get(ENV_API_KEY)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                req = req.bearer_auth(key);
            }
            let resp = req
                .send()
                .await
                .map_err(|_| error(502, "Could not reach OpenAI-compatible /chat/completions."))?;
            if !resp.status().is_success() {
                return Err(error(
                    502,
                    format!(
                        "OpenAI-compatible /chat/completions returned HTTP {}.",
                        resp.status().as_u16()
                    ),
                ));
            }
            return Ok(json!({
                "ok": true,
                "modelsCount": 1,
                "sampleModel": model,
                "milliseconds": started.elapsed().as_millis() as u64,
            }));
        }
    }
    let sample = models.first().map(|m| m.id_str().to_owned());
    Ok(json!({
        "ok": true,
        "modelsCount": models.len(),
        "sampleModel": sample,
        "milliseconds": started.elapsed().as_millis() as u64,
    }))
}
