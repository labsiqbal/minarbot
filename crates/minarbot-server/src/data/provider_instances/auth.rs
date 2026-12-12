use super::{instance, launch_config, public};
use crate::{
    data::{closed, error, provider_sign_in, string, Result},
    harness::{
        self,
        antigravity::{self, Account},
        process::{ProbeHome, Process},
    },
    json_response, AppState,
};
use axum::response::Response;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::{process::Command, time::timeout};

const STATUS_TIMEOUT: Duration = Duration::from_secs(3);
const STATUS_TTL: Duration = Duration::from_secs(30);

static EXPIRED_AUTH: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn is_auth_failure(err: &crate::web::Failure) -> bool {
    if err.status == 401 {
        return true;
    }
    let msg = err.message.to_ascii_lowercase();
    [
        "sign in again",
        "signed out",
        "re-authenticate",
        "reauthenticate",
        "token expired",
        "session expired",
        "auth expired",
        "authentication expired",
        "authentication failed",
        "invalid api key",
        "invalid_api_key",
        "invalid_token",
        "unauthorized",
        "not logged in",
        "login required",
        "refresh token",
        "oauth token",
        "http 401",
        "returned 401",
    ]
    .iter()
    .any(|needle| msg.contains(needle))
}

pub(crate) fn mark_auth_expired(id: &str, reason: &str) {
    if id.is_empty() {
        return;
    }
    let trimmed = reason.trim();
    let note = if trimmed.is_empty() {
        "Sign-in expired. Re-authenticate this provider instance.".to_owned()
    } else {
        trimmed.chars().take(240).collect()
    };
    if let Ok(mut map) = EXPIRED_AUTH.lock() {
        map.insert(id.to_owned(), note);
    }
}

pub(crate) fn clear_auth_expired(id: &str) {
    if id.is_empty() {
        return;
    }
    if let Ok(mut map) = EXPIRED_AUTH.lock() {
        map.remove(id);
    }
}

pub(super) fn auth_expired_reason(id: &str) -> Option<String> {
    EXPIRED_AUTH
        .lock()
        .ok()
        .and_then(|map| map.get(id).cloned())
}

pub(super) async fn hydrate_list(
    state: &AppState,
    result: &mut Value,
    refresh: Option<&str>,
    detected: bool,
) {
    if let Some(providers) = result["providers"].as_array_mut() {
        hydrate(state, providers, refresh, detected).await;
    }
}

/// Check Antigravity outside the database lock. Share recent checks across
/// Settings and setup, and let Re-check bypass the cached answer.
pub(super) async fn hydrate(
    state: &AppState,
    providers: &mut [Value],
    refresh: Option<&str>,
    detected: bool,
) {
    if !providers
        .iter()
        .any(|provider| provider["kind"] == "antigravity" && provider["installed"] == true)
    {
        return;
    }
    let mut cache = state.config.harness.antigravity_auth.lock().await;
    cache.retain(|_, (at, _)| at.elapsed() < STATUS_TTL);
    for provider in providers {
        if provider["kind"] != "antigravity" || provider["installed"] != true {
            continue;
        }
        let id = string(provider, "id");
        if refresh == Some(id) {
            clear_auth_expired(id);
        } else if let Some(reason) = auth_expired_reason(id) {
            provider["auth"] = json!({"status":"expired","reason":reason});
            continue;
        }
        let key = (
            id.to_owned(),
            provider["revision"].as_u64().unwrap_or_default(),
        );
        if let Some((_, status)) = cache.get(&key).filter(|_| refresh != Some(id)) {
            provider["auth"] = status.clone();
            continue;
        }
        // ponytail: check one instance at a time. Batch cold checks if
        // owners typically configure several Antigravity instances.
        provider["auth"] = timeout(STATUS_TIMEOUT, probe(state, &key.0, detected))
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({"status":"unknown"}));
        cache.insert(key, (Instant::now(), provider["auth"].clone()));
    }
}

async fn probe(state: &AppState, id: &str, detected: bool) -> Option<Value> {
    let (binary, configured) = if detected {
        (None, HashMap::new())
    } else {
        let (kind, binary, _, configured) = launch_config(state, id).ok()??;
        if kind != "antigravity" {
            return None;
        }
        (binary, configured)
    };
    let account = Account::from_environment(&configured);
    let binary = binary.or_else(|| harness::executable(state, "antigravity"))?;
    let scratch = ProbeHome::new().ok()?;
    let mut environment = state.config.harness.environment.clone();
    environment.extend(configured);
    harness::mise_environment(&binary, &mut environment);
    let mut process = Process::launch(&binary, &["acp".into()], &scratch.0, &environment).ok()?;
    antigravity::status(&mut process, account).await.ok()
}

/// The model provider a Codex home's `config.toml` selects when that
/// provider needs no ChatGPT sign-in (an API-key or local provider).
fn codex_api_provider(home: &std::path::Path) -> Option<String> {
    let file = fs::File::open(home.join("config.toml")).ok()?;
    let bytes = crate::operator_file::bounded_read(file, 1024 * 1024).ok()?;
    let config = toml_edit::Document::parse(String::from_utf8(bytes).ok()?).ok()?;
    let name = config.get("model_provider")?.as_str()?;
    if name == "openai" {
        return None;
    }
    let provider = config
        .get("model_providers")
        .and_then(|providers| providers.get(name));
    let requires_openai = provider
        .and_then(|provider| provider.get("requires_openai_auth"))
        .and_then(toml_edit::Item::as_bool)
        .unwrap_or(false);
    (!requires_openai).then(|| {
        provider
            .and_then(|provider| provider.get("name"))
            .and_then(toml_edit::Item::as_str)
            .unwrap_or(name)
            .to_owned()
    })
}

pub(crate) fn default_instance(
    state: &AppState,
    db: &rusqlite::Connection,
) -> Result<Option<String>> {
    let rows = crate::data::all(
        db,
        &format!(
            "{} WHERE enabled=1 ORDER BY CASE kind WHEN 'codex' THEN 0 WHEN 'claude' THEN 1 ELSE 2 END,rowid",
            super::SELECT
        ),
        [],
    )?;
    let installed = |row: &Value| {
        let kind = string(row, "kind");
        if kind == super::openai::KIND {
            super::openai::ready_row(row)
        } else {
            !string(row, "binary_path").is_empty() || harness::executable(state, kind).is_some()
        }
    };
    let authenticated = |row: &Value| {
        (state.config.harness.test_mode && string(row, "id") == "codex-test-gateway")
            || local_status(row)["status"] == "authenticated"
    };
    Ok(rows
        .iter()
        .find(|row| installed(row) && authenticated(row))
        .or_else(|| rows.iter().find(|row| installed(row)))
        .or_else(|| rows.first())
        .map(|row| string(row, "id").to_owned()))
}

fn has_nonempty_file(path: &std::path::Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 2)
}

fn instance_has_api_key_env(row: &Value) -> bool {
    serde_json::from_str::<Vec<Value>>(string(row, "environment"))
        .ok()
        .into_iter()
        .flatten()
        .any(|entry| {
            let name = string(&entry, "name");
            let val = string(&entry, "value");
            !val.is_empty() && (name.ends_with("_API_KEY") || name.ends_with("_TOKEN"))
        })
}

fn third_party_cli_status(kind: &str, row: &Value) -> Value {
    if instance_has_api_key_env(row) {
        return json!({"status":"authenticated","method":"API key"});
    }
    let configured_home =
        (!string(row, "home_path").is_empty()).then(|| PathBuf::from(string(row, "home_path")));
    let user_home = std::env::home_dir();
    match kind {
        "pi" => {
            let dir = configured_home
                .or_else(|| std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from))
                .or_else(|| user_home.as_ref().map(|h| h.join(".pi/agent")));
            if let Some(dir) = dir {
                if has_nonempty_file(&dir.join("auth.json"))
                    || has_nonempty_file(&dir.join("models.json"))
                {
                    return json!({"status":"authenticated","method":"Pi"});
                }
            }
            json!({"status":"unknown"})
        }
        "opencode" => {
            let mut candidates = Vec::new();
            if let Some(dir) = configured_home {
                candidates.push(dir.join("opencode.json"));
                candidates.push(dir.join("auth.json"));
            }
            if let Some(dir) = std::env::var_os("OPENCODE_CONFIG_DIR").map(PathBuf::from) {
                candidates.push(dir.join("opencode.json"));
            }
            if let Some(home) = user_home.as_ref() {
                candidates.push(home.join(".local/share/opencode/auth.json"));
                candidates.push(home.join(".config/opencode/opencode.json"));
                candidates.push(home.join(".opencode.json"));
            }
            if candidates.iter().any(|p| has_nonempty_file(p)) {
                return json!({"status":"authenticated","method":"OpenCode"});
            }
            json!({"status":"unknown"})
        }
        "qwen" => {
            let dir = configured_home
                .or_else(|| std::env::var_os("QWEN_CODE_HOME").map(PathBuf::from))
                .or_else(|| user_home.as_ref().map(|h| h.join(".qwen")));
            if let Some(dir) = dir {
                if has_nonempty_file(&dir.join("oauth_creds.json")) {
                    return json!({"status":"authenticated","method":"Qwen OAuth"});
                }
                if has_nonempty_file(&dir.join("settings.json")) {
                    return json!({"status":"authenticated","method":"Qwen Code"});
                }
            }
            json!({"status":"unknown"})
        }
        _ => json!({"status":"unknown"}),
    }
}

pub(super) fn local_status(row: &Value) -> Value {
    let id = string(row, "id");
    if let Some(reason) = auth_expired_reason(id) {
        return json!({"status":"expired","reason":reason});
    }
    let kind = string(row, "kind");
    if kind == super::openai::KIND {
        return super::openai::local_status(row);
    }
    if matches!(kind, "pi" | "opencode" | "qwen") {
        return third_party_cli_status(kind, row);
    }
    if !matches!(kind, "codex" | "claude") {
        return json!({"status":"unknown"});
    }
    let home = if !string(row, "home_path").is_empty() {
        Some(PathBuf::from(string(row, "home_path")))
    } else {
        crate::data::logins::device_folder(kind)
    };
    let Some(home) = home else {
        return json!({"status":"unauthenticated","reason":"No managed home is configured."});
    };
    let credential = home.join(if kind == "codex" {
        "auth.json"
    } else {
        ".credentials.json"
    });
    if kind == "codex" {
        if let Some(provider) = codex_api_provider(&home) {
            return json!({"status":"authenticated","method":provider});
        }
    }
    match fs::metadata(&credential) {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => json!({
            "status":"authenticated",
            "method":if kind == "codex" { "ChatGPT" } else { "Claude" }
        }),
        Ok(_) => json!({"status":"unauthenticated","reason":"Credential file is empty."}),
        Err(_) => {
            json!({"status":"unauthenticated","reason":"No sign-in found in this instance home."})
        }
    }
}

pub(super) async fn sign_in(state: &AppState, id: &str) -> Result<Response> {
    clear_auth_expired(id);
    let row = instance(state, id)?.ok_or_else(|| error(404, "Provider instance not found."))?;
    let kind = string(&row, "kind");
    if !matches!(kind, "codex" | "claude" | "antigravity") {
        return Err(error(400, "This provider does not support sign-in."));
    }
    let configured = launch_config(state, id)?;
    let executable = configured
        .as_ref()
        .and_then(|(_, binary, _, _)| binary.clone())
        .or_else(|| harness::executable(state, kind))
        .ok_or_else(|| error(503, "This provider is not installed on this host."))?;
    let mut environment = state.config.harness.environment.clone();
    let current_home = std::env::var("HOME").unwrap_or_default();
    if !current_home.is_empty() {
        environment.insert("HOME".into(), current_home);
    }
    if let Some((_, _, _, configured)) = configured {
        if kind == "antigravity"
            && matches!(Account::from_environment(&configured), Account::ApiKey)
        {
            return Err(error(
                400,
                "This Antigravity provider uses a Gemini API key.",
            ));
        }
        environment.extend(configured);
    }
    if string(&row, "home_path").is_empty() {
        if let Some((_, device_environment)) =
            crate::data::logins::device_process_environment(kind, harness::path(state))
        {
            environment.extend(device_environment);
        }
    }
    if kind != "antigravity" && !string(&row, "home_path").is_empty() {
        // Sign in the home that readiness checks, not a Codex shadow home.
        let variable = if kind == "codex" {
            "CODEX_HOME"
        } else {
            "CLAUDE_CONFIG_DIR"
        };
        environment.insert(variable.into(), string(&row, "home_path").to_owned());
    }
    let working_directory = if !string(&row, "home_path").is_empty() {
        let home = PathBuf::from(string(&row, "home_path"));
        // The CLI starts in this folder and writes its credentials there.
        // Only create folders for an explicit sign-in, never a status check.
        if !home.is_absolute() {
            return Err(error(
                400,
                "Use an absolute path for the provider home folder.",
            ));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&home)
            .map_err(|_| error(400, "Minarbot couldn't open or create the provider home folder. Check the path and folder permissions on this machine."))?;
        home
    } else {
        crate::data::logins::device_process_environment(kind, harness::path(state))
            .map(|(directory, _)| directory)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    environment.insert("PATH".into(), harness::path(state));
    // Device-code sign-in works from a browser on any machine.
    let args: &[&str] = match kind {
        "codex" => &["login", "--device-auth"],
        "claude" => &["auth", "login"],
        _ => &["acp", "--login"],
    };
    // Keep the CLI from opening a browser on this host.
    environment.insert("BROWSER".into(), "true".into());
    harness::mise_environment(&executable, &mut environment);
    let mut command = Command::new(&executable);
    command
        .args(args)
        .env_clear()
        .envs(&environment)
        .current_dir(working_directory);
    let started = provider_sign_in::start(id, kind, command).await?;
    Ok(json_response(200, started))
}

pub(super) async fn sign_in_code(state: &AppState, id: &str, body: &Value) -> Result<Response> {
    if !closed(body, &["id", "instanceId", "code"]) {
        return Err(error(400, "Invalid sign-in code request."));
    }
    let code = body["code"]
        .as_str()
        .ok_or_else(|| error(400, "Paste the code from the sign-in page."))?;
    provider_sign_in::submit(id, code).await?;
    let row = instance(state, id)?.ok_or_else(|| error(404, "Provider instance not found."))?;
    let mut value = public(state, &row);
    if row["kind"] == "antigravity" {
        // Other instances can use the same Google sign-in.
        state.config.harness.antigravity_auth.lock().await.clear();
        hydrate(state, std::slice::from_mut(&mut value), Some(id), false).await;
    }
    Ok(json_response(200, value))
}
