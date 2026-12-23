//! Detects installed and upstream versions for CLI agent engines, caches
//! checks, refuses unsafe updates (read-only system packages or active turns),
//! executes each CLI's official updater, and refreshes the model catalog.

mod installer;

use crate::{
    data::{all, closed, error, string},
    harness::{self, process, RUNTIMES},
    sync::Mutex as SyncMutex,
    web::Failure,
    AppState,
};
use axum::{http::Method, response::Response};
use futures_util::future::join_all;
use reqwest::{Client, Url};
use rusqlite::params;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const INSTALLED_TTL: Duration = Duration::from_secs(5 * 60);
const UPSTREAM_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const VERSION_TIMEOUT: Duration = Duration::from_secs(3);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_NPM_REGISTRY: &str = "https://registry.npmjs.org";
const ANTIGRAVITY_GITHUB_LATEST_URL: &str =
    "https://api.github.com/repos/google-antigravity/antigravity-cli/releases/latest";
const ANTIGRAVITY_RELEASES_URL: &str = "https://antigravity.google/api/releases.json";

#[derive(Clone)]
struct CachedInstalled {
    executable: PathBuf,
    checked_at: Instant,
    semver: Option<String>,
}

#[derive(Clone)]
struct CachedUpstream {
    checked_at: Instant,
    latest: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
pub struct CliUpdateState {
    installed: Mutex<HashMap<String, CachedInstalled>>,
    upstream: Mutex<HashMap<String, CachedUpstream>>,
    last_results: SyncMutex<HashMap<String, Value>>,
    updating: std::sync::Arc<Mutex<()>>,
}

/// Extracts the first `MAJOR.MINOR.PATCH[-prerelease]` token from CLI output.
pub(crate) fn extract_semver(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = if bytes[i] == b'v'
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            i + 1
        } else if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            i
        } else {
            i += 1;
            continue;
        };
        if let Some((ver, end)) = parse_semver_at(raw, start) {
            let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if next_ok {
                return Some(ver);
            }
        }
        i += 1;
    }
    None
}

fn parse_semver_at(raw: &str, start: usize) -> Option<(String, usize)> {
    let bytes = raw.as_bytes();
    let mut pos = start;
    for part in 0..3 {
        if part > 0 {
            if bytes.get(pos) != Some(&b'.') {
                return None;
            }
            pos += 1;
        }
        let digit_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == digit_start {
            return None;
        }
    }
    if bytes.get(pos) == Some(&b'-') {
        let pre_start = pos + 1;
        let mut pre_end = pre_start;
        while pre_end < bytes.len()
            && (bytes[pre_end].is_ascii_alphanumeric() || matches!(bytes[pre_end], b'.' | b'-'))
        {
            pre_end += 1;
        }
        if pre_end > pre_start {
            pos = pre_end;
        }
    }
    Some((raw[start..pos].to_owned(), pos))
}

fn parse_semver_tuple(value: &str) -> Option<(u64, u64, u64, Option<&str>)> {
    let trimmed = value.trim().strip_prefix('v').unwrap_or(value.trim());
    let (core, pre) = match trimmed.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

pub(crate) fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(cand), Some(curr)) = (parse_semver_tuple(candidate), parse_semver_tuple(current))
    else {
        return false;
    };
    match (cand.0, cand.1, cand.2).cmp(&(curr.0, curr.1, curr.2)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (cand.3, curr.3) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(a), Some(b)) => a > b,
            (None, None) => false,
        },
    }
}

fn is_loopback_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

fn registry_base(state: &AppState) -> (String, bool) {
    let configured = state
        .config
        .harness
        .environment
        .get("NPM_CONFIG_REGISTRY")
        .or_else(|| state.config.harness.environment.get("npm_config_registry"))
        .cloned()
        .or_else(|| {
            std::env::var("NPM_CONFIG_REGISTRY")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("npm_config_registry")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
    if let Some(raw) = configured {
        let trimmed = raw.trim().trim_end_matches('/');
        if let Ok(url) = Url::parse(trimmed) {
            let safe = url.username().is_empty()
                && url.password().is_none()
                && (url.scheme() == "https" || url.scheme() == "http" && is_loopback_host(&url));
            if safe {
                return (trimmed.to_owned(), is_loopback_host(&url));
            }
        }
    }
    (DEFAULT_NPM_REGISTRY.to_owned(), false)
}

fn encode_npm_package(pkg: &str) -> String {
    pkg.replace('/', "%2f")
}

pub(super) fn parse_antigravity_release(body: &Value) -> Option<String> {
    body["tag_name"]
        .as_str()
        .or_else(|| body["name"].as_str())
        .or_else(|| body["latest"]["cli"]["version"].as_str())
        .and_then(extract_semver)
}

async fn http_get_json(client: &Client, url: &str) -> std::result::Result<Value, String> {
    let response = client
        .get(url)
        .header("Accept", "application/json")
        .header("User-Agent", "minarbot")
        .send()
        .await
        .map_err(|_| "Could not reach release metadata.".to_owned())?;
    if !response.status().is_success() {
        return Err(format!(
            "Registry returned HTTP {}.",
            response.status().as_u16()
        ));
    }
    response
        .json::<Value>()
        .await
        .map_err(|_| "Release metadata response was invalid.".to_owned())
}

async fn installed_version(
    state: &AppState,
    runtime: &str,
    exe: &PathBuf,
    force: bool,
) -> Option<String> {
    if !force {
        let cache = state.config.harness.cli_updates.installed.lock().await;
        if let Some(entry) = cache.get(runtime) {
            if entry.executable == *exe && entry.checked_at.elapsed() < INSTALLED_TTL {
                return entry.semver.clone();
            }
        }
    }
    let hydrated = harness::path(state);
    let raw = tokio::time::timeout(
        VERSION_TIMEOUT,
        process::probe(exe, &["--version"], &hydrated),
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    let semver = extract_semver(&raw);
    let mut cache = state.config.harness.cli_updates.installed.lock().await;
    cache.insert(
        runtime.to_owned(),
        CachedInstalled {
            executable: exe.clone(),
            checked_at: Instant::now(),
            semver: semver.clone(),
        },
    );
    semver
}

async fn upstream_version(
    state: &AppState,
    client: &Client,
    runtime: &str,
    force: bool,
) -> (Option<String>, Option<String>) {
    if !force {
        let cache = state.config.harness.cli_updates.upstream.lock().await;
        if let Some(entry) = cache.get(runtime) {
            if entry.checked_at.elapsed() < UPSTREAM_TTL {
                return (entry.latest.clone(), entry.error.clone());
            }
        }
    }
    let (base, loopback) = registry_base(state);
    let result = match installer::npm_package(runtime) {
        Some(pkg) => {
            let url = format!("{base}/{}/latest", encode_npm_package(pkg));
            http_get_json(client, &url).await.and_then(|json| {
                json["version"]
                    .as_str()
                    .and_then(extract_semver)
                    .ok_or_else(|| "Registry did not include a version.".to_owned())
            })
        }
        None if runtime == "antigravity" => {
            if loopback {
                let url = format!("{base}/@google%2fantigravity-cli/latest");
                http_get_json(client, &url).await.and_then(|json| {
                    json["version"]
                        .as_str()
                        .and_then(extract_semver)
                        .ok_or_else(|| "Registry did not include a version.".to_owned())
                })
            } else {
                let github = http_get_json(client, ANTIGRAVITY_GITHUB_LATEST_URL)
                    .await
                    .and_then(|json| {
                        parse_antigravity_release(&json)
                            .ok_or_else(|| "Release feed did not include a CLI version.".to_owned())
                    });
                match github {
                    Ok(ver) => Ok(ver),
                    Err(_) => http_get_json(client, ANTIGRAVITY_RELEASES_URL)
                        .await
                        .and_then(|json| {
                            parse_antigravity_release(&json).ok_or_else(|| {
                                "Release feed did not include a CLI version.".to_owned()
                            })
                        }),
                }
            }
        }
        None => Err("No upstream release feed configured.".to_owned()),
    };
    let (latest, err) = match result {
        Ok(version) => (Some(version), None),
        Err(message) => (None, Some(message)),
    };
    let mut cache = state.config.harness.cli_updates.upstream.lock().await;
    cache.insert(
        runtime.to_owned(),
        CachedUpstream {
            checked_at: Instant::now(),
            latest: latest.clone(),
            error: err.clone(),
        },
    );
    (latest, err)
}

fn running_turns_by_runtime(state: &AppState) -> Result<HashMap<String, u64>, Failure> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    if !crate::data::table(db, "provider_instances")? || !crate::data::table(db, "agents")? {
        return Ok(counts);
    }
    let instances: HashMap<String, String> = all(db, "SELECT id,kind FROM provider_instances", [])?
        .into_iter()
        .map(|row| {
            (
                string(&row, "id").to_owned(),
                string(&row, "kind").to_owned(),
            )
        })
        .collect();
    let default_inst = crate::data::provider_instances::default_instance(state, db)?;
    let agents = all(db, "SELECT id,provider_instance FROM agents", [])?;
    for agent in agents {
        let inst = string(&agent, "provider_instance");
        let resolved_inst = if inst.is_empty() {
            default_inst.as_deref().unwrap_or("")
        } else {
            inst
        };
        let Some(kind) = instances.get(resolved_inst) else {
            continue;
        };
        if !RUNTIMES.contains(&kind.as_str()) {
            continue;
        }
        let running: i64 = db.query_row(
            "SELECT count(*) FROM turns WHERE agent=? AND status='running'",
            [string(&agent, "id")],
            |row| row.get(0),
        )?;
        if running > 0 {
            *counts.entry(kind.clone()).or_default() += running as u64;
        }
    }
    Ok(counts)
}

/// Populates clean `version` strings on installed non-OpenAI provider rows in
/// `GET /api/provider-instances` and `/detected` using the shared cache.
pub(crate) async fn hydrate_provider_versions(state: &AppState, result: &mut Value) {
    let Some(providers) = result["providers"].as_array_mut() else {
        return;
    };
    let targets: Vec<(usize, String, PathBuf)> = providers
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            let kind = string(row, "kind");
            if row["installed"] != true || !RUNTIMES.contains(&kind) {
                return None;
            }
            let configured = string(row, "binaryPath").trim();
            let exe = if !configured.is_empty() {
                let candidate = PathBuf::from(configured);
                installer::is_executable_file(&candidate).then_some(candidate)
            } else {
                harness::executable(state, kind)
            }?;
            Some((idx, kind.to_owned(), exe))
        })
        .collect();
    let versions = join_all(targets.into_iter().map(|(idx, kind, exe)| async move {
        let ver = installed_version(state, &kind, &exe, false).await;
        (idx, ver)
    }))
    .await;
    for (idx, ver) in versions {
        if let Some(version) = ver {
            if let Some(row) = providers.get_mut(idx) {
                row["version"] = json!(version);
            }
        }
    }
}

pub(crate) async fn status(state: &AppState, force: bool) -> Result<Value, Failure> {
    let hydrated = harness::path(state);
    let running = running_turns_by_runtime(state)?;
    let client = Client::builder()
        .timeout(HTTP_TIMEOUT)
        .no_proxy()
        .build()
        .map_err(|_| Failure::storage())?;
    let last_results = state.config.harness.cli_updates.last_results.lock().clone();
    let engines = join_all(RUNTIMES.into_iter().map(|runtime| {
        let hydrated = hydrated.clone();
        let client = client.clone();
        let running_turns = running.get(runtime).copied().unwrap_or(0);
        let last_result = last_results.get(runtime).cloned();
        async move {
            let Some(exe) = installer::active_executable(state, runtime) else {
                return json!({
                    "runtime": runtime,
                    "label": harness::label(runtime),
                    "installed": false,
                    "installedVersion": Value::Null,
                    "latestVersion": Value::Null,
                    "updateAvailable": false,
                    "canUpdate": false,
                    "method": "missing",
                    "methodLabel": "Not installed",
                    "runningTurns": running_turns,
                    "reason": Value::Null,
                    "manualCommand": Value::Null,
                    "checkError": Value::Null,
                    "lastResult": last_result,
                });
            };
            let plan = installer::inspect_install(runtime, &exe, &hydrated);
            let (installed_ver, (latest_ver, check_error)) = tokio::join!(
                installed_version(state, runtime, &exe, force),
                upstream_version(state, &client, runtime, force),
            );
            let update_available = installed_ver
                .as_deref()
                .zip(latest_ver.as_deref())
                .is_some_and(|(cur, lat)| is_newer(lat, cur));
            json!({
                "runtime": runtime,
                "label": harness::label(runtime),
                "installed": true,
                "installedVersion": installed_ver,
                "latestVersion": latest_ver,
                "updateAvailable": update_available,
                "canUpdate": plan.can_update,
                "method": plan.method,
                "methodLabel": plan.method_label,
                "runningTurns": running_turns,
                "reason": plan.reason,
                "manualCommand": plan.manual_command,
                "checkError": check_error,
                "lastResult": last_result,
            })
        }
    }))
    .await;
    Ok(json!({
        "engines": engines,
        "checkedAt": state.config.now(),
    }))
}

async fn refresh_runtime_catalog(state: &AppState, runtime: &str) {
    let instance_id = state.database.lock().ok().and_then(|guard| {
        all(
            &guard.connection,
            "SELECT id FROM provider_instances WHERE kind=? AND enabled=1 ORDER BY rowid LIMIT 1",
            [runtime],
        )
        .ok()
        .and_then(|rows| rows.first().map(|r| string(r, "id").to_owned()))
    });
    let Some(instance_id) = instance_id else {
        return;
    };
    let Ok(catalog) = harness::model_catalog::models_for_instance(state, &instance_id, false).await
    else {
        return;
    };
    if catalog["models"]
        .as_array()
        .is_some_and(|models| !models.is_empty())
    {
        if let Ok(guard) = state.database.lock() {
            let _ = guard.connection.execute(
                "INSERT INTO harness_catalog VALUES(?,?) ON CONFLICT(runtime) DO UPDATE SET models=excluded.models",
                params![runtime, catalog["models"].to_string()],
            );
        }
    }
}

async fn apply_one(state: &AppState, runtime: &str) -> std::result::Result<Value, (u16, String)> {
    let hydrated = harness::path(state);
    let exe = installer::active_executable(state, runtime).ok_or_else(|| {
        (
            404,
            format!("{} is not installed on this host.", harness::label(runtime)),
        )
    })?;
    let plan = installer::inspect_install(runtime, &exe, &hydrated);
    if !plan.can_update {
        return Err((
            409,
            plan.reason
                .unwrap_or_else(|| "Automatic update is unavailable for this installation.".into()),
        ));
    }
    let running = running_turns_by_runtime(state)
        .map_err(|err| (err.status, err.message))?
        .get(runtime)
        .copied()
        .unwrap_or(0);
    if running > 0 {
        return Err((
            409,
            format!(
                "Wait for running {} turns to finish before updating.",
                harness::label(runtime)
            ),
        ));
    }
    let previous = installed_version(state, runtime, &exe, true).await;
    match installer::run_installer(state, &plan).await {
        Ok(message) => {
            {
                let mut cache = state.config.harness.cli_updates.installed.lock().await;
                cache.remove(runtime);
            }
            let updated_exe = installer::active_executable(state, runtime).unwrap_or(exe);
            let next = installed_version(state, runtime, &updated_exe, true).await;
            let receipt = json!({
                "runtime": runtime,
                "status": "updated",
                "previousVersion": previous,
                "version": next,
                "message": message,
            });
            state
                .config
                .harness
                .cli_updates
                .last_results
                .lock()
                .insert(runtime.to_owned(), receipt.clone());
            Ok(receipt)
        }
        Err(message) => {
            let receipt = json!({
                "runtime": runtime,
                "status": "failed",
                "previousVersion": previous,
                "version": previous,
                "message": message,
            });
            state
                .config
                .harness
                .cli_updates
                .last_results
                .lock()
                .insert(runtime.to_owned(), receipt);
            Err((502, message))
        }
    }
}

pub(crate) async fn route(
    state: &AppState,
    peer: Option<&crate::computer::Forwarded>,
    rest: &[&str],
    method: &Method,
    query: &[(String, String)],
    body: &Value,
) -> Result<Response, Failure> {
    if !query.is_empty() {
        return Err(error(400, "Invalid CLI update parameters."));
    }
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        crate::computer::require_owner_review(
            peer,
            &guard.connection,
            state.config.now(),
            "CLI engine updates require an owner-paired machine.",
        )?;
    }
    match (method, rest) {
        (&Method::GET, []) => status(state, false)
            .await
            .map(|value| crate::json_response(200, value)),
        (&Method::POST, ["check"]) => {
            if !closed(body, &["id"]) {
                return Err(error(400, "Invalid CLI update check request."));
            }
            state
                .config
                .harness
                .cli_updates
                .installed
                .lock()
                .await
                .clear();
            state
                .config
                .harness
                .cli_updates
                .upstream
                .lock()
                .await
                .clear();
            status(state, true)
                .await
                .map(|value| crate::json_response(200, value))
        }
        (&Method::POST, ["apply"]) => {
            if !closed(body, &["id", "runtime", "all"]) {
                return Err(error(400, "Invalid CLI update request."));
            }
            let apply_all = body["all"] == true;
            let requested_runtime = if apply_all {
                if body.get("runtime").is_some() {
                    return Err(error(400, "Specify either runtime or all."));
                }
                None
            } else {
                let runtime = body["runtime"]
                    .as_str()
                    .filter(|r| RUNTIMES.contains(r))
                    .ok_or_else(|| error(400, "Choose a supported CLI runtime to update."))?;
                Some(runtime.to_owned())
            };
            let guard = state
                .config
                .harness
                .cli_updates
                .updating
                .clone()
                .try_lock_owned()
                .map_err(|_| {
                    error(
                        409,
                        "Another CLI update is already running on this machine.",
                    )
                })?;
            let state = state.clone();
            let job = crate::supervisor::spawn("cli update apply", async move {
                let _guard = guard;
                let targets: Vec<String> = if apply_all {
                    let snapshot = status(&state, false).await?;
                    let candidates: Vec<&Value> = snapshot["engines"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|engine| {
                            engine["installed"] == true
                                && engine["updateAvailable"] == true
                                && engine["canUpdate"] == true
                        })
                        .collect();
                    let idle: Vec<String> = candidates
                        .iter()
                        .filter(|engine| engine["runningTurns"].as_u64().unwrap_or(0) == 0)
                        .map(|engine| string(engine, "runtime").to_owned())
                        .collect();
                    if idle.is_empty() && !candidates.is_empty() {
                        return Err(error(
                            409,
                            "Wait for running turns to finish before updating CLI engines.",
                        ));
                    }
                    idle
                } else {
                    requested_runtime.into_iter().collect()
                };

                let mut results = Vec::new();
                let mut updated = Vec::new();
                if apply_all {
                    for runtime in targets {
                        match apply_one(&state, &runtime).await {
                            Ok(receipt) => {
                                updated.push(runtime);
                                results.push(receipt);
                            }
                            Err((_, message)) => {
                                results.push(json!({
                                    "runtime": runtime,
                                    "status": "failed",
                                    "message": message,
                                }));
                            }
                        }
                    }
                } else if let Some(runtime) = targets.first() {
                    match apply_one(&state, runtime).await {
                        Ok(receipt) => {
                            updated.push(runtime.clone());
                            results.push(receipt);
                        }
                        Err((status_code, message)) => return Err(error(status_code, message)),
                    }
                }

                if !updated.is_empty() {
                    *state.config.harness.cache.lock().await = None;
                    let refresh_state = state.clone();
                    let refresh_runtimes = updated.clone();
                    crate::supervisor::spawn("cli catalog refresh", async move {
                        for runtime in &refresh_runtimes {
                            refresh_runtime_catalog(&refresh_state, runtime).await;
                        }
                    });
                }
                let mut fresh = status(&state, false).await?;
                fresh["results"] = json!(results);
                Ok::<Response, Failure>(crate::json_response(200, fresh))
            });
            job.await.map_err(|_| Failure::storage())?
        }
        (&Method::GET, ["check" | "apply"]) => Err(error(405, "Use POST for CLI update actions.")),
        _ => Err(error(404, "Route not found.")),
    }
}

#[cfg(test)]
mod tests;
