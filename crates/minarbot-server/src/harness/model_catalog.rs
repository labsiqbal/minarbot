use super::{
    executable, mise_environment,
    process::{ProbeHome, Process},
    store, Result,
};
use crate::{
    data::{error, providers, string},
    web::Failure,
    AppState,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path, time::Duration};
use tokio::time::timeout;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PAGES: usize = 20;
const MAX_MODELS: usize = 10_000;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Model {
    id: String,
    label: String,
    #[serde(rename = "default", skip_serializing_if = "Option::is_none")]
    preferred: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
}

impl Model {
    pub(crate) fn new(id: &str, label: &str, preferred: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            preferred: preferred.then_some(true),
            group: None,
        }
    }
}

pub(crate) fn response(catalog: Vec<Model>) -> Value {
    let mut seen = BTreeSet::new();
    let models = catalog
        .iter()
        .filter_map(|model| seen.insert(&model.id).then_some(&model.id))
        .collect::<Vec<_>>();
    json!({"models": models, "catalog": catalog})
}

pub(crate) async fn models_for_instance(
    state: &AppState,
    instance_id: &str,
    _include_custom: bool,
) -> Result<Value> {
    let config = crate::data::provider_instances::launch_config(state, instance_id)?
        .ok_or_else(|| error(404, "Provider instance not found."))?;
    let (runtime, binary, configured_args, configured_environment) = config;
    let executable = binary.unwrap_or_else(|| {
        executable(state, &runtime).unwrap_or_else(|| Path::new(&runtime).to_path_buf())
    });
    let scratch = ProbeHome::new().map_err(|_| launch_error(&runtime))?;
    let mut env = state.config.harness.environment.clone();
    env.extend(configured_environment);
    env.insert("TMPDIR".into(), scratch.0.to_string_lossy().into_owned());
    mise_environment(&executable, &mut env);
    let catalog = if matches!(runtime.as_str(), "codex" | "claude") {
        let mut launch_args = if configured_args.is_empty() {
            args(&runtime)
        } else {
            configured_args
        };
        if launch_args.is_empty() {
            launch_args = args(&runtime);
        }
        let process = Process::launch(&executable, &launch_args, &scratch.0, &env)
            .map_err(|_| launch_error(&runtime))?;
        probe_process(process, &runtime, PROBE_TIMEOUT).await?
    } else {
        if runtime == "hermes" {
            env.extend(
                super::process::HERMES_ENV.map(|(key, value)| (key.to_owned(), value.to_owned())),
            );
        }
        let launch_args = if configured_args.is_empty() {
            agent_args(&runtime, &executable)
        } else {
            configured_args
        };
        let process = Process::launch(&executable, &launch_args, &scratch.0, &env)
            .map_err(|_| launch_error(&runtime))?;
        // Hermes loads its plugins before it answers.
        let budget = if runtime == "hermes" {
            Duration::from_secs(45)
        } else {
            Duration::from_secs(20)
        };
        timeout(budget, agent_models(process, &runtime, &scratch.0))
            .await
            .map_err(|_| {
                error(
                    502,
                    format!(
                        "{} model discovery timed out. Check the engine and try again.",
                        super::label(&runtime)
                    ),
                )
            })??
    };
    let mut result = response(catalog);
    // A catalog that echoes an instance secret (for example the provider key
    // as a model id) is invalid and must not reach the browser.
    let secrets = crate::data::provider_instances::secret_values(state, instance_id)?;
    if secrets
        .iter()
        .filter(|secret| secret.len() >= 8)
        .any(|secret| result.to_string().contains(secret.as_str()))
    {
        return Err(error(
            502,
            "The provider returned an invalid model catalog. Check the /models endpoint response.",
        ));
    }
    if let Some(models) = result["catalog"].as_array_mut() {
        for model in models {
            model["options"] = match runtime.as_str() {
                "codex" => json!([
                    {"id":"reasoningEffort","type":"string","values":["minimal","low","medium","high","xhigh"]},
                    {"id":"serviceTier","type":"string","values":["auto","fast"]}
                ]),
                "claude" => json!([
                    {"id":"effort","type":"string","values":["low","medium","high"]},
                    {"id":"fastMode","type":"boolean"}
                ]),
                _ => json!([]),
            };
        }
    }
    Ok(result)
}

/// Launch arguments for agents other than Codex and Claude Code: Pi's RPC
/// mode, and ACP for the rest.
fn agent_args(runtime: &str, executable: &Path) -> Vec<String> {
    if runtime == "pi" {
        [
            "--mode",
            "rpc",
            "--offline",
            "--no-extensions",
            "--no-session",
        ]
        .map(str::to_owned)
        .into()
    } else {
        store::acp_args(runtime, executable)
    }
}

/// The models an agent other than Codex and Claude Code offers: Pi through
/// `get_available_models`, ACP agents in `initialize` or, as most report
/// them, in the result of `session/new`.
async fn agent_models(mut process: Process, runtime: &str, cwd: &Path) -> Result<Vec<Model>> {
    async fn reply(process: &mut Process, id: i64, runtime: &str) -> Result<Value> {
        loop {
            let value = process.next().await.map_err(|_| launch_error(runtime))?;
            if value["id"] == id {
                if value.get("error").is_some() || value["success"] == false {
                    return Err(launch_error(runtime));
                }
                return Ok(value);
            }
        }
    }
    let rows = if runtime == "pi" {
        process
            .send(json!({"id":1,"type":"get_available_models"}))
            .await
            .map_err(|_| launch_error(runtime))?;
        let value = reply(&mut process, 1, runtime).await?;
        Value::Array(
            value["data"]["models"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|model| json!({"id":format!("{}/{}", string(model, "provider"), string(model, "id")),"label":model["name"]}))
                .collect(),
        )
    } else {
        process
            .send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"minarbot","version":"0.1.0"},"clientCapabilities":{"terminal":false}}}))
            .await
            .map_err(|_| launch_error(runtime))?;
        let initialized = reply(&mut process, 1, runtime).await?;
        let listed = super::protocol::models(&initialized["result"]);
        if listed.as_array().is_some_and(|rows| !rows.is_empty()) {
            listed
        } else {
            process
                .send(json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":cwd,"mcpServers":[]}}))
                .await
                .map_err(|_| launch_error(runtime))?;
            let session = reply(&mut process, 2, runtime).await?;
            super::protocol::models(&session["result"])
        }
    };
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"]
                .as_str()
                .filter(|id| providers::valid_model_id(id))?;
            let label = row["label"]
                .as_str()
                .filter(|label| {
                    !label.is_empty()
                        && label.chars().count() <= 160
                        && !label.chars().any(char::is_control)
                })
                .unwrap_or(id);
            Some(Model::new(id, label, false))
        })
        .collect())
}

fn launch_error(runtime: &str) -> Failure {
    error(
        502,
        format!(
            "{} model discovery failed. Check the engine installation and sign-in.",
            super::label(runtime)
        ),
    )
}

fn args(runtime: &str) -> Vec<String> {
    if runtime == "codex" {
        vec!["app-server".into()]
    } else {
        [
            "--print",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--verbose",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--no-session-persistence",
        ]
        .map(str::to_owned)
        .into()
    }
}

async fn probe_process(
    mut process: Process,
    runtime: &str,
    budget: Duration,
) -> Result<Vec<Model>> {
    timeout(budget, async move {
        if runtime == "codex" {
            codex_models(&mut process).await
        } else {
            claude_models(&mut process).await
        }
    })
    .await
    .map_err(|_| {
        error(
            502,
            format!(
                "{} model discovery timed out. Check the engine and try again.",
                super::label(runtime)
            ),
        )
    })?
}

async fn codex_models(process: &mut Process) -> Result<Vec<Model>> {
    let mut seq = 0;
    store::rpc(
        process,
        &mut seq,
        "initialize",
        json!({"clientInfo":{"name":"minarbot","version":"0.1.0"}}),
    )
    .await
    .map_err(|_| launch_error("codex"))?;
    process
        .send(json!({"jsonrpc":"2.0","method":"initialized"}))
        .await
        .map_err(|_| launch_error("codex"))?;
    let mut catalog = Vec::new();
    let mut cursors = BTreeSet::new();
    let mut params = json!({});
    for _ in 0..MAX_PAGES {
        let result = store::rpc(process, &mut seq, "model/list", params)
            .await
            .map_err(|_| launch_error("codex"))?;
        let (models, cursor) = codex_page(&result)?;
        catalog.extend(models);
        if catalog.len() > MAX_MODELS {
            break;
        }
        let Some(cursor) = cursor else {
            process.close_stdin();
            return Ok(catalog);
        };
        if !cursors.insert(cursor.to_owned()) {
            break;
        }
        params = json!({"cursor":cursor});
    }
    Err(error(
        502,
        "Codex model catalog exceeded its pagination limit.",
    ))
}

async fn claude_models(process: &mut Process) -> Result<Vec<Model>> {
    process.send(json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}))
        .await.map_err(|_| launch_error("claude"))?;
    process.close_stdin();
    loop {
        let value = process.next().await.map_err(|_| launch_error("claude"))?;
        if value["type"] == "control_response" && value["response"]["request_id"] == "init" {
            return claude_catalog(&value["response"]);
        }
    }
}

fn model_rows<'a>(value: &'a Value, runtime: &str) -> Result<&'a Vec<Value>> {
    value
        .as_array()
        .filter(|rows| rows.len() <= MAX_MODELS)
        .ok_or_else(|| {
            error(
                502,
                format!(
                    "{} returned an invalid model catalog.",
                    super::label(runtime)
                ),
            )
        })
}

fn model(row: &Value, key: &str, preferred: bool, runtime: &str) -> Result<Model> {
    let id = row[key]
        .as_str()
        .filter(|id| providers::valid_model_id(id))
        .ok_or_else(|| {
            error(
                502,
                format!("{} returned an invalid model ID.", super::label(runtime)),
            )
        })?;
    let label = row["displayName"]
        .as_str()
        .filter(|label| {
            !label.is_empty()
                && label.chars().count() <= 160
                && !label.chars().any(char::is_control)
        })
        .unwrap_or(id);
    Ok(Model::new(id, label, preferred))
}

fn codex_page(result: &Value) -> Result<(Vec<Model>, Option<&str>)> {
    let models = model_rows(&result["data"], "codex")?
        .iter()
        .filter(|row| row["hidden"] != true)
        .map(|row| model(row, "id", row["isDefault"] == true, "codex"))
        .collect::<Result<Vec<_>>>()?;
    let cursor = match &result["nextCursor"] {
        Value::Null => None,
        Value::String(cursor) if cursor.is_empty() => None,
        Value::String(cursor) if cursor.len() <= 2000 => Some(cursor.as_str()),
        _ => {
            return Err(error(
                502,
                "Codex returned an invalid model catalog cursor.",
            ))
        }
    };
    Ok((models, cursor))
}

fn claude_catalog(response: &Value) -> Result<Vec<Model>> {
    if response["subtype"] != "success" {
        return Err(launch_error("claude"));
    }
    model_rows(&response["response"]["models"], "claude")?
        .iter()
        .map(|row| model(row, "value", row["value"] == "default", "claude"))
        .collect()
}

#[cfg(test)]
mod tests;
