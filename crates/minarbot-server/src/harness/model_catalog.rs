use super::{
    antigravity::{self, Account},
    executable, mise_environment,
    process::{ProbeHome, Process},
    store, Result,
};
use crate::{
    data::{error, providers},
    web::Failure,
    AppState,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path, time::Duration};
use tokio::time::timeout;

mod scanners;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Value>,
}

impl Model {
    pub(crate) fn id_str(&self) -> &str {
        &self.id
    }

    pub(crate) fn new(id: &str, label: &str, preferred: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            preferred: preferred.then_some(true),
            group: None,
            options: None,
        }
    }

    pub(crate) fn with_options(mut self, options: Value) -> Self {
        self.options = Some(options);
        self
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
    if runtime == crate::data::provider_instances::openai::KIND {
        let catalog =
            crate::data::provider_instances::openai::discover_models(&configured_environment)
                .await?;
        let mut result = response(catalog);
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
                model["options"] = json!([
                    {"id":"reasoningEffort","type":"string","values":["none","minimal","low","medium","high"]}
                ]);
            }
        }
        return Ok(result);
    }
    let account = Account::from_environment(&configured_environment);
    let executable = binary.unwrap_or_else(|| {
        executable(state, &runtime).unwrap_or_else(|| Path::new(&runtime).to_path_buf())
    });
    let scratch = ProbeHome::new().map_err(|_| launch_error(&runtime))?;
    let mut env = state.config.harness.environment.clone();
    for key in [
        "PI_CODING_AGENT_DIR",
        "OPENCODE_CONFIG_DIR",
        "QWEN_CODE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
    ] {
        if !env.contains_key(key) {
            if let Ok(value) = std::env::var(key) {
                if !value.is_empty() {
                    env.insert(key.into(), value);
                }
            }
        }
    }
    env.extend(configured_environment);
    env.insert("TMPDIR".into(), scratch.0.to_string_lossy().into_owned());
    let _codex_home = (runtime == "codex")
        .then(|| store::prepare_codex_probe(&scratch.0, &mut env))
        .transpose()
        .map_err(|_| launch_error(&runtime))?;
    let _acp_home = matches!(runtime.as_str(), "antigravity" | "opencode" | "qwen")
        .then(|| store::prepare_acp_probe(&runtime, &scratch.0, &mut env))
        .transpose()
        .map_err(|_| launch_error(&runtime))?;
    mise_environment(&executable, &mut env);
    let hydrated_path = super::path(state);
    let catalog = match runtime.as_str() {
        "codex" | "claude" => {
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
        }
        "pi" => scanners::pi_models(&executable, &configured_args, &scratch.0, &env).await?,
        "opencode" => {
            scanners::opencode_models(
                &executable,
                &configured_args,
                &scratch.0,
                &env,
                &hydrated_path,
            )
            .await?
        }
        "qwen" => {
            scanners::qwen_models(
                &executable,
                &configured_args,
                &scratch.0,
                &env,
                &hydrated_path,
            )
            .await?
        }
        _ => {
            let launch_args = if configured_args.is_empty() {
                store::acp_args()
            } else {
                configured_args
            };
            let process = Process::launch(&executable, &launch_args, &scratch.0, &env)
                .map_err(|_| launch_error(&runtime))?;
            timeout(
                Duration::from_secs(20),
                acp_models(process, account, &scratch.0),
            )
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
        }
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
            if model.get("options").is_some() {
                continue;
            }
            model["options"] = match runtime.as_str() {
                "codex" => json!([
                    {"id":"reasoningEffort","type":"string","values":["minimal","low","medium","high","xhigh"]},
                    {"id":"serviceTier","type":"string","values":["auto","fast"]}
                ]),
                "claude" => json!([
                    {"id":"effort","type":"string","values":["low","medium","high"]},
                    {"id":"fastMode","type":"boolean"}
                ]),
                "openai-compatible" => json!([
                    {"id":"reasoningEffort","type":"string","values":["none","minimal","low","medium","high"]}
                ]),
                _ => json!([]),
            };
        }
    }
    Ok(result)
}

/// Antigravity can advertise models during initialization or session setup.
async fn acp_models(mut process: Process, account: Account, cwd: &Path) -> Result<Vec<Model>> {
    let mut seq = 0;
    let initialized = antigravity::initialize(&mut process, &mut seq, false).await?;
    let session = antigravity::session(
        &mut process,
        &mut seq,
        account,
        "session/new",
        json!({"cwd":cwd,"mcpServers":[]}),
    )
    .await?;
    let mut rows = super::protocol::models(&session);
    if rows.as_array().is_none_or(Vec::is_empty) {
        rows = super::protocol::models(&initialized);
    }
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
