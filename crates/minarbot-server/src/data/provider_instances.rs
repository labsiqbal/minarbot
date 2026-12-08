use super::{all, closed, error, one, string, Result};
use crate::{data::provider_store, harness, json_response, web::Failure, AppState};
use axum::{http::Method, response::Response};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    collections::HashMap,
    fs::{self, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};
mod auth;
mod background;
pub(crate) mod openai;
pub(crate) use auth::default_instance;
pub(crate) use background::background_target;

const KINDS: &[&str] = &["codex", "claude", "antigravity", "openai-compatible"];
const SELECT: &str = "SELECT id,kind,display_name,enabled,binary_path,home_path,shadow_home_path,launch_args,environment,accent_color,revision,created,updated FROM provider_instances";
pub(crate) type LaunchConfig = (
    String,
    Option<PathBuf>,
    Vec<String>,
    HashMap<String, String>,
);

fn valid_slug(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_text(body: &Value, key: &str, max: usize, fallback: &str) -> Result<String> {
    match body.get(key) {
        None => Ok(fallback.to_owned()),
        Some(value) => value
            .as_str()
            .filter(|value| {
                value.encode_utf16().count() <= max && !value.chars().any(char::is_control)
            })
            .map(|value| value.trim().to_owned())
            .ok_or_else(|| error(400, format!("Field {key} is invalid."))),
    }
}

fn parse_args(value: Option<&Value>, fallback: &str) -> Result<Value> {
    let value = value.unwrap_or(&Value::Null);
    let value = if value.is_null() {
        serde_json::from_str(fallback).map_err(|_| Failure::storage())?
    } else {
        value.clone()
    };
    let args = value
        .as_array()
        .filter(|args| args.len() <= 64)
        .ok_or_else(|| error(400, "Field launchArgs must be an array."))?;
    if args.iter().any(|arg| {
        arg.as_str().is_none_or(|arg| {
            arg.encode_utf16().count() > 2048 || arg.chars().any(char::is_control)
        })
    }) {
        return Err(error(400, "Field launchArgs contains an invalid argument."));
    }
    Ok(Value::Array(args.to_vec()))
}

fn parse_environment(value: Option<&Value>, fallback: &str) -> Result<Vec<Value>> {
    let value = value.unwrap_or(&Value::Null);
    let value = if value.is_null() {
        serde_json::from_str(fallback).map_err(|_| Failure::storage())?
    } else {
        value.clone()
    };
    let entries = match value {
        Value::Object(map) => map
            .into_iter()
            .map(|(name, value)| {
                if value.is_object() {
                    let mut value = value;
                    value["name"] = json!(name);
                    value
                } else {
                    json!({"name":name,"value":value,"secret":false})
                }
            })
            .collect::<Vec<_>>(),
        Value::Array(entries) => entries,
        _ => return Err(error(400, "Field environment must be an object or array.")),
    };
    if entries.len() > 128 {
        return Err(error(400, "Field environment has too many variables."));
    }
    let mut names = BTreeSet::new();
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry["name"]
            .as_str()
            .filter(|name| {
                (1..=128).contains(&name.len())
                    && name
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
            .ok_or_else(|| error(400, "Environment variable name is invalid."))?
            .to_owned();
        if !names.insert(name.clone()) {
            return Err(error(400, "Environment variable names must be unique."));
        }
        let secret = entry["secret"] == true || entry["sensitive"] == true;
        let raw = entry["value"].as_str().unwrap_or("");
        if raw.len() > 65536 || raw.chars().any(|c| c == '\0') {
            return Err(error(400, "Environment variable value is invalid."));
        }
        result.push(json!({"name":name,"value":raw,"secret":secret,"valueRedacted":entry["valueRedacted"] == true}));
    }
    Ok(result)
}

fn secret_environment(
    state: &AppState,
    id: &str,
    values: &[Value],
    previous: Option<&str>,
) -> Result<String> {
    let previous = previous
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .unwrap_or_default();
    let mut stored = Vec::with_capacity(values.len());
    for value in values {
        let secret = value["secret"] == true;
        let raw = value["value"].as_str().unwrap_or("");
        let stored_value = if secret {
            if value["valueRedacted"] == true {
                previous
                    .iter()
                    .find(|old| old["name"] == value["name"] && old["secret"] == true)
                    .and_then(|old| old["value"].as_str())
                    .map(str::to_owned)
                    .ok_or_else(Failure::storage)?
            } else {
                provider_store::encrypt_secret(state, id, raw)?
            }
        } else {
            raw.to_owned()
        };
        stored.push(json!({"name":value["name"],"value":stored_value,"secret":secret}));
    }
    Ok(Value::Array(stored).to_string())
}

fn public_environment(raw: &str) -> Value {
    let Ok(Value::Array(values)) = serde_json::from_str(raw) else {
        return json!([]);
    };
    Value::Array(values.into_iter().map(|value| {
        let secret = value["secret"] == true;
        json!({
            "name":value["name"],
            "value":if secret { Value::String(String::new()) } else { value["value"].clone() },
            "secret":secret,
            "valueRedacted":secret
        })
    }).collect())
}

fn public(state: &AppState, row: &Value) -> Value {
    let mut value = json!({
        "id":row["id"], "instanceId":row["id"], "kind":row["kind"],
        "displayName":row["display_name"], "enabled":row["enabled"] == 1,
        "binaryPath":row["binary_path"], "homePath":row["home_path"],
        "shadowHomePath":row["shadow_home_path"],
        "launchArgs":serde_json::from_str::<Value>(string(row,"launch_args")).unwrap_or_else(|_| json!([])),
        "environment":public_environment(string(row,"environment")),
        "accentColor":row["accent_color"], "revision":row["revision"],
    });
    let is_http = string(row, "kind") == openai::KIND;
    let executable = if is_http {
        None
    } else if !string(row, "binary_path").is_empty() {
        Some(string(row, "binary_path").to_owned())
    } else {
        harness::executable(state, string(row, "kind"))
            .map(|path| path.to_string_lossy().into_owned())
    };
    let installed = is_http || executable.is_some();
    value["installed"] = json!(installed);
    value["version"] = Value::Null;
    value["status"] = json!(if row["enabled"] != 1 {
        "disabled"
    } else if installed {
        "installed"
    } else {
        "not_installed"
    });
    value["auth"] = auth::local_status(row);
    value["models"] = json!([]);
    value
}

pub(super) fn row(db: &Connection, id: &str) -> Result<Option<Value>> {
    one(db, &format!("{SELECT} WHERE id=?"), [id])
}

pub(crate) fn instance(state: &AppState, id: &str) -> Result<Option<Value>> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    instance_from_db(&guard.connection, id)
}

pub(crate) fn instance_from_db(db: &Connection, id: &str) -> Result<Option<Value>> {
    row(db, id)
}

pub(crate) fn ready(state: &AppState, instance: Option<&Value>) -> Result<()> {
    let instance = instance
        .ok_or_else(|| error(503, "Choose a provider instance before starting this task."))?;
    if instance["enabled"] != 1 {
        return Err(error(503, "This provider instance is disabled."));
    }
    if string(instance, "kind") == openai::KIND {
        if !openai::ready_row(instance) {
            return Err(error(
                503,
                "Configure a valid Base URL on this OpenAI-compatible provider.",
            ));
        }
        return Ok(());
    }
    if string(instance, "binary_path").is_empty()
        && harness::executable(state, string(instance, "kind")).is_none()
    {
        return Err(error(
            503,
            "This provider instance is not installed on this host.",
        ));
    }
    Ok(())
}

/// Decrypted values of the instance's secret environment variables.
pub(crate) fn secret_values(state: &AppState, id: &str) -> Result<Vec<String>> {
    let Some(row) = instance(state, id)? else {
        return Ok(Vec::new());
    };
    let values: Vec<Value> =
        serde_json::from_str(string(&row, "environment")).map_err(|_| Failure::storage())?;
    values
        .iter()
        .filter(|value| value["secret"] == true)
        .map(|value| {
            provider_store::decrypt_secret(state, id, string(value, "value"))
                .ok_or_else(Failure::storage)
        })
        .collect()
}

pub(crate) fn launch_config(state: &AppState, id: &str) -> Result<Option<LaunchConfig>> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    launch_config_from_db(state, &guard.connection, id)
}

pub(crate) fn launch_config_from_db(
    state: &AppState,
    db: &Connection,
    id: &str,
) -> Result<Option<LaunchConfig>> {
    let Some(row) = row(db, id)? else {
        return Ok(None);
    };
    let kind = string(&row, "kind").to_owned();
    let binary = (!string(&row, "binary_path").is_empty())
        .then(|| PathBuf::from(string(&row, "binary_path")));
    let args = serde_json::from_str::<Vec<String>>(string(&row, "launch_args"))
        .map_err(|_| Failure::storage())?;
    let mut environment = HashMap::new();
    let values: Vec<Value> =
        serde_json::from_str(string(&row, "environment")).map_err(|_| Failure::storage())?;
    for value in values {
        let name = string(&value, "name").to_owned();
        let raw = string(&value, "value");
        let resolved = if value["secret"] == true {
            provider_store::decrypt_secret(state, id, raw).ok_or_else(Failure::storage)?
        } else {
            raw.to_owned()
        };
        environment.insert(name, resolved);
    }
    if !string(&row, "home_path").is_empty() {
        let home = string(&row, "home_path").to_owned();
        if kind == "codex" {
            environment.insert("CODEX_HOME".into(), home.clone());
        } else if kind == "claude" {
            environment.insert("CLAUDE_CONFIG_DIR".into(), home.clone());
        }
    }
    if kind == "codex" && !string(&row, "shadow_home_path").is_empty() {
        environment.insert(
            "CODEX_HOME".into(),
            string(&row, "shadow_home_path").to_owned(),
        );
    }
    Ok(Some((kind, binary, args, environment)))
}

pub(crate) fn secret_environment_values(
    state: &AppState,
    db: &Connection,
    id: &str,
) -> Result<Vec<String>> {
    let Some(row) = row(db, id)? else {
        return Ok(Vec::new());
    };
    let values: Vec<Value> =
        serde_json::from_str(string(&row, "environment")).map_err(|_| Failure::storage())?;
    values
        .into_iter()
        .filter(|value| value["secret"] == true)
        .map(|value| {
            provider_store::decrypt_secret(state, id, string(&value, "value"))
                .ok_or_else(Failure::storage)
        })
        .collect()
}

/// Seed one provider instance from `harness.testGateway` in test mode; production
/// config never reaches this path. The API key still uses the provider-instance
/// encryption path so the gateway process receives only the decrypted launch environment.
pub(crate) fn configure_test_gateway(state: &AppState) -> Result<()> {
    if !state.config.harness.test_mode {
        return Ok(());
    }
    let gateway = state
        .config
        .harness
        .harness
        .as_ref()
        .and_then(|value| value.get("testGateway"))
        .cloned()
        .map(serde_json::from_value::<crate::harness::config::TestGateway>)
        .transpose()
        .map_err(|_| Failure::storage())?;
    let Some(gateway) = gateway.as_ref() else {
        return Ok(());
    };
    crate::data::providers::address(&gateway.base_url)
        .map_err(|_| error(400, "Invalid provider address."))?;
    let key = gateway.api_key.as_deref().unwrap_or("");
    let encrypted = provider_store::encrypt_secret(state, "codex-test-gateway", key)?;
    let mut environment = vec![
        json!({"name":"MINARBOT_GATEWAY_BASE_URL","value":gateway.base_url.trim_end_matches('/'),"secret":false}),
        json!({"name":"MINARBOT_PROVIDER_KEY","value":encrypted,"secret":true}),
    ];
    for (name, value) in [
        (
            "MINARBOT_GATEWAY_MODEL",
            gateway.default_model.as_deref().unwrap_or(""),
        ),
        (
            "MINARBOT_GATEWAY_PROVIDER",
            gateway.provider.as_deref().unwrap_or("openai-compatible"),
        ),
        (
            "MINARBOT_GATEWAY_STREAM",
            if gateway.stream == Some(true) {
                "true"
            } else {
                "false"
            },
        ),
        (
            "MINARBOT_GATEWAY_STREAM_TERMINATION",
            gateway.stream_termination.as_deref().unwrap_or("marker"),
        ),
    ] {
        environment.push(json!({"name":name,"value":value,"secret":false}));
    }
    if let Some(max_tokens) = gateway.max_tokens {
        environment.push(json!({"name":"MINARBOT_GATEWAY_MAX_TOKENS","value":max_tokens.to_string(),"secret":false}));
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    guard.connection.execute(
        "INSERT INTO provider_instances(id,kind,display_name,enabled,binary_path,environment,created,updated) VALUES('codex-test-gateway','codex','Test gateway',1,?,?,?,?) ON CONFLICT(id) DO UPDATE SET binary_path=excluded.binary_path,environment=excluded.environment,enabled=1",
        params![gateway.binary, Value::Array(environment).to_string(), state.config.now().to_string(), state.config.now().to_string()],
    )?;
    Ok(())
}

pub(crate) fn migrate_legacy(db: &Connection) -> crate::db::Result<()> {
    let table = |name: &str| -> rusqlite::Result<bool> {
        Ok(db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    let database = db
        .query_row("PRAGMA database_list", [], |row| row.get::<_, String>(2))
        .map(PathBuf::from)
        .map_err(|_| "Cannot read database path")?;
    if database.as_os_str().is_empty() {
        return Ok(());
    }
    let data_root = database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or("Cannot resolve database directory")?;
    let has_runtime = all(db, "PRAGMA table_info(agents)", [])
        .map_err(|_| "Cannot read agent columns")?
        .iter()
        .any(|column| column["name"] == "runtime");
    if table("engine_logins")? {
        let logins = all(
            db,
            "SELECT id,runtime,name,created FROM engine_logins WHERE runtime IN('codex','claude')",
            [],
        )
        .map_err(|_| "Cannot read legacy engine logins")?;
        for login in logins {
            let id = string(&login, "id");
            let runtime = string(&login, "runtime");
            let instance_id = format!("{runtime}-{id}");
            let home = data_root.join("engine-logins").join(runtime).join(id);
            db.execute(
                "INSERT OR IGNORE INTO provider_instances(id,kind,display_name,home_path,created,updated) VALUES(?,?,?,?,?,?)",
                params![instance_id, runtime, string(&login, "name"), home.to_string_lossy(), string(&login, "created"), string(&login, "created")],
            )?;
            // Older partial migrations created this row without its managed
            // home. Repair it in place so the login account is never lost.
            db.execute(
                "UPDATE provider_instances SET home_path=? WHERE id=? AND home_path=''",
                params![home.to_string_lossy(), instance_id],
            )?;
        }
    }
    if table("provider_accounts")? {
        let accounts = all(
            db,
            "SELECT id,name,family,base_url,key_ciphertext,default_model FROM provider_accounts WHERE family IN('openai-compatible','anthropic')",
            [],
        )
        .map_err(|_| "Cannot read legacy provider accounts")?;
        let managed_root = data_root.join("provider-instances");
        fs::create_dir_all(&managed_root)?;
        fs::set_permissions(&managed_root, fs::Permissions::from_mode(0o700))?;
        for account in accounts {
            let account_id = string(&account, "id");
            let family = string(&account, "family");
            let runtime = if family == "anthropic" {
                "claude"
            } else {
                "codex"
            };
            let instance_id = format!("{runtime}-api-{account_id}");
            if !valid_slug(&instance_id) {
                continue;
            }
            let home = managed_root.join(&instance_id);
            fs::create_dir_all(&home)?;
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
            let (environment, config) = if let Some(secret) =
                provider_store::reencrypt_legacy_secret(
                    &database,
                    account_id,
                    &instance_id,
                    string(&account, "key_ciphertext"),
                ) {
                if runtime == "codex" {
                    let key_name = "MINARBOT_CODEX_PROVIDER_KEY";
                    let config = format!(
                        "model = {}\nmodel_provider = \"minarbot\"\n[model_providers.minarbot]\nname = \"Minarbot provider\"\nbase_url = {}\nwire_api = \"responses\"\nenv_key = \"{key_name}\"\nrequires_openai_auth = false\nsupports_websockets = false\n",
                        json!(string(&account, "default_model")),
                        json!(string(&account, "base_url").trim_end_matches('/')),
                    );
                    (
                        json!([{"name":key_name,"value":secret,"secret":true}]),
                        Some(config),
                    )
                } else {
                    let base = string(&account, "base_url")
                        .trim_end_matches('/')
                        .trim_end_matches("/v1");
                    (
                        json!([
                            {"name":"ANTHROPIC_BASE_URL","value":base,"secret":false},
                            {"name":"ANTHROPIC_API_KEY","value":secret,"secret":true},
                        ]),
                        None,
                    )
                }
            } else {
                (json!([]), None)
            };
            db.execute(
                "INSERT OR IGNORE INTO provider_instances(id,kind,display_name,home_path,environment,created,updated) VALUES(?,?,?,?,?,?,?)",
                params![instance_id, runtime, string(&account, "name"), home.to_string_lossy(), environment.to_string(), "", ""],
            )?;
            if environment != json!([]) {
                db.execute(
                    "UPDATE provider_instances SET home_path=?,environment=? WHERE id=? AND (home_path='' OR environment='[]' OR environment LIKE '%legacyAccountId%')",
                    params![home.to_string_lossy(), environment.to_string(), instance_id],
                )?;
            } else {
                db.execute(
                    "UPDATE provider_instances SET home_path=? WHERE id=? AND home_path=''",
                    params![home.to_string_lossy(), instance_id],
                )?;
            }
            if let Some(config) = config {
                let path = home.join("config.toml");
                if !path.exists() {
                    let mut file = OpenOptions::new()
                        .create(true)
                        .truncate(true)
                        .write(true)
                        .mode(0o600)
                        .open(path)?;
                    std::io::Write::write_all(&mut file, config.as_bytes())?;
                }
            }
        }
        if has_runtime {
            db.execute(
                "UPDATE agents SET provider_instance=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude-api-' ELSE 'codex-api-' END||provider_account ELSE provider_instance END, runtime=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude' ELSE 'codex' END ELSE runtime END, model=CASE WHEN model='' AND provider_account<>'' THEN coalesce((SELECT default_model FROM provider_accounts p WHERE p.id=agents.provider_account),'') ELSE model END WHERE provider_instance=''",
                [],
            )?;
            // Gemini API accounts have no CLI instance in this wave. Keep the
            // agent profile and model, but make it visibly unconfigured.
            db.execute(
                "UPDATE agents SET runtime='codex',provider_instance='' WHERE runtime='api' AND provider_account IN(SELECT id FROM provider_accounts WHERE family='gemini')",
                [],
            )?;
        } else {
            db.execute(
                "UPDATE agents SET provider_instance=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude-api-' ELSE 'codex-api-' END||provider_account ELSE provider_instance END, model=CASE WHEN model='' AND provider_account<>'' THEN coalesce((SELECT default_model FROM provider_accounts p WHERE p.id=agents.provider_account),'') ELSE model END WHERE provider_instance=''",
                [],
            )?;
        }
    }
    if table("engine_logins")? && has_runtime {
        db.execute(
            "UPDATE agents SET provider_instance=CASE WHEN provider_account='device' AND runtime IN('codex','claude') THEN runtime WHEN provider_account LIKE 'login:%' AND runtime IN('codex','claude') THEN runtime||'-'||substr(provider_account,7) ELSE provider_instance END WHERE provider_instance=''",
            [],
        )?;
    }
    // Legacy bindings have been copied into provider instances. Remove the
    // old storage so new callers cannot accidentally depend on it. SQLite
    // preserves all remaining agent columns and values while dropping each
    // obsolete column, and rerunning this block is harmless.
    for column in ["runtime", "provider_account", "backup_model"] {
        let present = all(db, "PRAGMA table_info(agents)", [])
            .map_err(|error| error.message)?
            .iter()
            .any(|row| row["name"] == column);
        if present {
            db.execute(&format!("ALTER TABLE agents DROP COLUMN {column}"), [])?;
        }
    }
    if table("provider_accounts")? {
        db.execute_batch("DROP TABLE provider_accounts")?;
    }
    if table("engine_logins")? {
        db.execute_batch("DROP TABLE engine_logins")?;
    }
    Ok(())
}

fn body_instance_id(body: &Value) -> Result<String> {
    let id = body
        .get("instanceId")
        .or_else(|| body.get("providerInstance"))
        .and_then(Value::as_str)
        .ok_or_else(|| error(400, "Field instanceId is required."))?;
    if !valid_slug(id) {
        return Err(error(400, "Field instanceId is invalid."));
    }
    Ok(id.to_owned())
}

async fn save(
    state: &AppState,
    body: &Value,
    id: &str,
    previous: Option<Value>,
) -> Result<Response> {
    let kind = parse_text(
        body,
        "kind",
        64,
        previous.as_ref().map_or("", |v| string(v, "kind")),
    )?;
    if !KINDS.contains(&kind.as_str()) {
        return Err(error(400, "Field kind is not supported."));
    }
    let default_display_name = previous.as_ref().map_or_else(
        || harness::label(&kind).to_owned(),
        |v| string(v, "display_name").to_owned(),
    );
    let name = parse_text(body, "displayName", 80, &default_display_name)?;
    if name.is_empty() {
        return Err(error(400, "Field displayName is required."));
    }
    let enabled = body
        .get("enabled")
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| error(400, "Field enabled is invalid."))
        })
        .transpose()?
        .unwrap_or_else(|| previous.as_ref().is_none_or(|v| v["enabled"] == 1));
    let binary = parse_text(
        body,
        "binaryPath",
        4096,
        previous.as_ref().map_or("", |v| string(v, "binary_path")),
    )?;
    let home = parse_text(
        body,
        "homePath",
        4096,
        previous.as_ref().map_or("", |v| string(v, "home_path")),
    )?;
    let shadow = parse_text(
        body,
        "shadowHomePath",
        4096,
        previous
            .as_ref()
            .map_or("", |v| string(v, "shadow_home_path")),
    )?;
    let accent = parse_text(
        body,
        "accentColor",
        32,
        previous.as_ref().map_or("", |v| string(v, "accent_color")),
    )?;
    let args = parse_args(
        body.get("launchArgs"),
        previous.as_ref().map_or("[]", |v| string(v, "launch_args")),
    )?;
    let env = parse_environment(
        body.get("environment"),
        previous.as_ref().map_or("[]", |v| string(v, "environment")),
    )?;
    // Validate OpenAI-compatible Base URL scheme and host before persisting
    // the provider instance environment.
    openai::validate_environment(&kind, &env)?;
    let env = secret_environment(
        state,
        id,
        &env,
        previous.as_ref().map(|row| string(row, "environment")),
    )?;
    let now = state.config.now().to_string();
    let revision = previous.as_ref().and_then(|v| v["revision"].as_i64());
    if revision.is_some() && body["revision"].as_i64() != revision {
        return Err(error(
            409,
            "Provider instance changed. Reopen it before saving.",
        ));
    }
    let mut saved = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let changed = if let Some(revision) = revision {
            db.execute(
                "UPDATE provider_instances SET kind=?,display_name=?,enabled=?,binary_path=?,home_path=?,shadow_home_path=?,launch_args=?,environment=?,accent_color=?,revision=revision+1,updated=? WHERE id=? AND revision=?",
                params![kind,name,enabled as i64,binary,home,shadow,args.to_string(),env,accent,now,id,revision],
            )?
        } else {
            db.execute(
                "INSERT INTO provider_instances(id,kind,display_name,enabled,binary_path,home_path,shadow_home_path,launch_args,environment,accent_color,created,updated) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![id,kind,name,enabled as i64,binary,home,shadow,args.to_string(),env,accent,now,now],
            )?
        };
        if changed == 0 {
            return Err(error(
                409,
                "Provider instance changed. Reopen it before saving.",
            ));
        }
        let saved = row(db, id)?.ok_or_else(Failure::storage)?;
        public(state, &saved)
    };
    auth::hydrate(state, std::slice::from_mut(&mut saved), Some(id), false).await;
    Ok(json_response(
        if revision.is_some() { 200 } else { 201 },
        saved,
    ))
}

fn remove(state: &AppState, id: &str) -> Result<Response> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    if db.execute("DELETE FROM provider_instances WHERE id=?", [id])? == 0 {
        return Err(error(404, "Provider instance not found."));
    }
    Ok(json_response(200, json!({"deleted":true})))
}

/// Agent CLIs installed on this host that have no instance of their kind
/// yet, with the sign-in state of their default homes, so setup and
/// Settings can offer them before anything is configured. Each carries a
/// free instance ID (the kind, or the kind with a number).
fn detected(state: &AppState) -> Result<Value> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let rows = all(db, &format!("{SELECT} ORDER BY rowid"), [])?;
    let taken = |id: &str| rows.iter().any(|row| string(row, "id") == id);
    let mut found = Vec::new();
    // Claude and Codex first: setup picks the first usable provider.
    let kinds = ["claude", "codex"].into_iter().chain(
        KINDS
            .iter()
            .copied()
            .filter(|kind| !matches!(*kind, "claude" | "codex")),
    );
    for kind in kinds {
        if rows.iter().any(|row| string(row, "kind") == kind)
            || harness::executable(state, kind).is_none()
        {
            continue;
        }
        let id = (1..)
            .map(|n| {
                if n == 1 {
                    kind.to_owned()
                } else {
                    format!("{kind}-{n}")
                }
            })
            .find(|id| !taken(id))
            .unwrap_or_else(|| kind.to_owned());
        let virtual_row = json!({
            "id":id, "kind":kind, "display_name":kind_name(kind), "enabled":1,
            "binary_path":"", "home_path":"", "shadow_home_path":"", "launch_args":"[]",
            "environment":"[]", "accent_color":"", "revision":0,
        });
        found.push(public(state, &virtual_row));
    }
    Ok(json!({"providers":found}))
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "codex" => "Codex",
        "claude" => "Claude",
        "antigravity" => "Antigravity",
        "openai-compatible" => "OpenAI-Compatible",
        _ => "Provider",
    }
}

pub fn list(state: &AppState) -> Result<Value> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    list_from_db(state, &guard.connection)
}

pub(crate) fn list_from_db(state: &AppState, db: &Connection) -> Result<Value> {
    Ok(
        json!({"providers":all(db, &format!("{SELECT} ORDER BY rowid"), [])?.iter().map(|row| public(state, row)).collect::<Vec<_>>() }),
    )
}

pub async fn route(
    state: &AppState,
    parts: &[&str],
    method: &Method,
    query: &[(String, String)],
    body: &Value,
) -> Result<Response> {
    if !query.is_empty() {
        return Err(error(400, "Invalid provider instance parameters."));
    }
    if *method == Method::GET && parts.len() == 2 {
        let mut result = list(state)?;
        auth::hydrate_list(state, &mut result, None, false).await;
        return Ok(json_response(200, result));
    }
    if *method == Method::GET && parts == ["api", "provider-instances", "detected"] {
        let mut result = detected(state)?;
        auth::hydrate_list(state, &mut result, None, true).await;
        return Ok(json_response(200, result));
    }
    if parts == ["api", "provider-instances", "background"] {
        return background::route(state, method, body);
    }
    if let ["api", "provider-instances", id, "models"] = parts {
        let requested = if *method == Method::GET {
            true
        } else if *method == Method::POST {
            body_instance_id(body)? == *id
        } else {
            false
        };
        if requested {
            return crate::harness::model_catalog::models_for_instance(state, id, true)
                .await
                .map(|catalog| json_response(200, catalog));
        }
    }
    if *method != Method::POST {
        return Err(error(405, "Use GET or POST for provider instances."));
    }
    let id = body_instance_id(body)?;
    let previous = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        row(&guard.connection, &id)?
    };
    match parts {
        ["api", "provider-instances"] if previous.is_none() => save(state, body, &id, None).await,
        ["api", "provider-instances", instance, action] if *instance == id => match *action {
            "edit" | "update" => {
                save(
                    state,
                    body,
                    &id,
                    Some(previous.ok_or_else(|| error(404, "Provider instance not found."))?),
                )
                .await
            }
            "delete" if closed(body, &["id", "instanceId", "revision"]) => remove(state, &id),
            "sign-in-code" => auth::sign_in_code(state, &id, body).await,
            "test" => openai::test_connection(state, &id, body)
                .await
                .map(|v| json_response(200, v)),
            "refresh" | "sign-in" | "signin" => {
                if *action == "sign-in" || *action == "signin" {
                    return auth::sign_in(state, &id).await;
                }
                let mut result = list(state)?;
                auth::hydrate_list(state, &mut result, Some(&id), false).await;
                let provider = result["providers"].as_array_mut().and_then(|providers| {
                    providers.iter_mut().find(|provider| provider["id"] == id)
                });
                if let Some(provider) =
                    provider.filter(|provider| provider["kind"] != "antigravity")
                {
                    let catalog =
                        crate::harness::model_catalog::models_for_instance(state, &id, true)
                            .await
                            .unwrap_or_else(|_| json!({"models":[],"catalog":[]}));
                    provider["models"] = catalog["catalog"].clone();
                    provider["modelIds"] = catalog["models"].clone();
                }
                Ok(json_response(200, result))
            }
            _ => Err(error(404, "Route not found.")),
        },
        ["api", "provider-instances"] => {
            save(
                state,
                body,
                &id,
                Some(previous.ok_or_else(|| error(404, "Provider instance not found."))?),
            )
            .await
        }
        _ => Err(error(404, "Route not found.")),
    }
}

#[cfg(test)]
mod tests;
