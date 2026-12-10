pub(crate) mod antigravity;
pub mod config;
mod fs;
pub(crate) mod model_catalog;
pub(crate) mod pdf;
pub(crate) mod process;
mod protocol;
pub(crate) mod sandbox;
mod snapshot;
pub(crate) mod store;
pub use store::steers;

use crate::{
    data::{self, error, one, string},
    web::Failure,
    AppState,
};
use axum::{extract::Request, http::Method, response::Response, routing::any, Router};
use futures_util::future::join_all;
use serde_json::{json, Value};
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    time::{Duration, Instant},
};
pub type Result<T> = std::result::Result<T, Failure>;
pub const RUNTIMES: [&str; 6] = ["codex", "claude", "antigravity", "pi", "opencode", "qwen"];
// Shared deadline for version, sign-in and protocol checks.
const CATALOG_TIMEOUT: Duration = Duration::from_secs(55);
pub fn label(runtime: &str) -> &str {
    match runtime {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        "pi" => "Pi",
        "opencode" => "OpenCode",
        "qwen" => "Qwen Code",
        "openai-compatible" => "OpenAI-Compatible",
        _ => runtime,
    }
}
pub fn capabilities(runtime: &str) -> Value {
    json!({"steer":store::steers(runtime),"interrupt":true,"resume":true,"images":false,"mcp":true,"approvals":true})
}
pub fn initialize(db: &rusqlite::Connection) -> Result<()> {
    let retired = ["hermes", "grok", "gemini", "kiro", "acp"];
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(include_str!("schema.sql"))?;
    tx.execute(
        "UPDATE agents SET provider_instance='' WHERE provider_instance IN (
            SELECT id FROM provider_instances WHERE kind IN (?1,?2,?3,?4,?5)
        )",
        retired,
    )?;
    tx.execute(
        "DELETE FROM provider_instances WHERE kind IN (?1,?2,?3,?4,?5)",
        retired,
    )?;
    for table in ["harness_catalog", "harness_sessions"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE runtime IN (?1,?2,?3,?4,?5)"),
            retired,
        )?;
    }
    tx.commit()?;
    Ok(())
}
fn standard_cli_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .filter(|p| p.is_absolute())
    {
        for rel in [
            ".local/bin",
            ".opencode/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".cargo/bin",
            ".volta/bin",
        ] {
            let dir = home.join(rel);
            if dir.is_dir() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    for sys in ["/usr/local/bin", "/opt/homebrew/bin"] {
        let dir = PathBuf::from(sys);
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}
fn merge_hydrated_path(shell_path: Option<&str>, inherited: &str) -> String {
    let mut entries: Vec<String> = Vec::new();
    for entry in shell_path
        .into_iter()
        .flat_map(|s| s.split(':'))
        .chain(inherited.split(':'))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        if !entries.iter().any(|existing| existing == entry) {
            entries.push(entry.to_owned());
        }
    }
    for dir in standard_cli_dirs() {
        if let Some(dir_str) = dir.to_str().filter(|v| !v.is_empty()) {
            if !entries.iter().any(|existing| existing == dir_str) {
                entries.push(dir_str.to_owned());
            }
        }
    }
    entries.join(":")
}
pub async fn hydrate(config: &mut config::Config) {
    let inherited = std::env::var("PATH").unwrap_or_default();
    config.environment.insert("PATH".into(), inherited.clone());
    if config.test_mode {
        return;
    }
    config
        .environment
        .insert("PATH".into(), merge_hydrated_path(None, &inherited));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let shells = [
        std::env::var("SHELL").unwrap_or_default(),
        "/bin/bash".into(),
    ];
    for shell in shells {
        let path = std::path::Path::new(&shell);
        if !path.is_absolute() {
            continue;
        }
        let budget = deadline.saturating_duration_since(tokio::time::Instant::now());
        if budget.is_zero() {
            break;
        }
        let command =
            "printf '__MINARBOT_PATH_START__\\n'; printenv PATH; printf '__MINARBOT_PATH_END__\\n'";
        if let Some(raw) = process::capture(
            path,
            &["-ilc".into(), command.into()],
            &config.environment,
            budget,
        )
        .await
        {
            if let Some(value) = raw
                .split_once("__MINARBOT_PATH_START__")
                .and_then(|(_, s)| s.split_once("__MINARBOT_PATH_END__"))
                .map(|(v, _)| v.trim())
                .filter(|v| !v.is_empty() && !v.contains('\0'))
            {
                config
                    .environment
                    .insert("PATH".into(), merge_hydrated_path(Some(value), &inherited));
                return;
            }
        }
    }
    eprintln!("[server] Login environment hydration failed; keeping inherited environment.");
}
pub fn path(state: &AppState) -> String {
    state
        .config
        .harness
        .environment
        .get("PATH")
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default())
}
pub fn executable(state: &AppState, runtime: &str) -> Option<PathBuf> {
    if !RUNTIMES.contains(&runtime) {
        return None;
    }
    if let Some(path) = state
        .config
        .harness
        .harness
        .as_ref()
        .and_then(|v| v["executables"][runtime].as_str())
    {
        return Some(path.into());
    }
    let names: &[&str] = match runtime {
        "antigravity" => &["agy", "antigravity"],
        "qwen" => &["qwen", "qwen-code"],
        _ => std::slice::from_ref(&runtime),
    };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path(state)).collect();
    if !state.config.harness.test_mode {
        for extra in standard_cli_dirs() {
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
    }
    for name in names {
        for dir in &dirs {
            let path = dir.join(name);
            if !dir.is_absolute()
                || !path.is_file()
                || !path
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            {
                continue;
            }
            if state.config.harness.test_mode
                && !path.starts_with("/dev/shm")
                && !path.starts_with("/tmp")
            {
                continue;
            }
            return Some(path);
        }
    }
    None
}
/// Lets a mise shim run its tool outside a harness launch without resolving back to itself.
pub(crate) fn mise_environment(
    executable: &std::path::Path,
    env: &mut std::collections::HashMap<String, String>,
) {
    if process::mise_shim(executable) {
        process::configure_mise(env);
    }
}
/// Whether a CLI's help text lists an `acp` subcommand.
fn lists_acp(help: &str) -> bool {
    help.lines()
        .any(|line| line.split_whitespace().next() == Some("acp"))
}
fn qwen_acp_arg(help: &str) -> Option<&'static str> {
    if help.contains("--acp") {
        Some("--acp")
    } else if help.contains("--experimental-acp") {
        Some("--experimental-acp")
    } else if lists_acp(help) {
        Some("acp")
    } else {
        None
    }
}
pub(crate) async fn resolve_acp_args(
    runtime: &str,
    executable: &std::path::Path,
    hydrated_path: &str,
) -> Vec<String> {
    match runtime {
        "qwen" => {
            let flag = process::help(executable, hydrated_path)
                .await
                .as_deref()
                .and_then(qwen_acp_arg)
                .unwrap_or("--acp");
            vec![flag.into()]
        }
        _ => vec!["acp".into()],
    }
}
async fn availability(state: &AppState, runtime: &str, deadline: tokio::time::Instant) -> Value {
    let missing = || json!({"runtime":runtime,"available":false,"version":null,"signedIn":null,"models":[],"reason":format!("{} is missing from PATH. Install it and sign in on this host.",label(runtime))});
    let Some(path) = executable(state, runtime) else {
        return missing();
    };
    let version = tokio::time::timeout_at(
        deadline,
        process::probe(&path, &["--version"], &self::path(state)),
    )
    .await
    .ok()
    .flatten()
    .map(|v| {
        v.chars()
            .map(|c| if c.is_ascii_control() { ' ' } else { c })
            .collect::<String>()
    })
    .map(|v| v.trim().chars().take(160).collect::<String>())
    .filter(|v| !v.is_empty());
    let Some(version) = version else {
        let mut v = missing();
        v["reason"] = json!(
            "Version check failed or timed out. Check the harness installation on this host."
        );
        return v;
    };
    if runtime == "antigravity"
        && tokio::time::timeout_at(deadline, process::help(&path, &self::path(state)))
            .await
            .ok()
            .flatten()
            .is_none_or(|help| !lists_acp(&help))
    {
        return json!({"runtime":runtime,"available":false,"signedIn":null,"models":[],"version":version,"reason":"Installed Antigravity command has no ACP server. Install the standalone agy ACP CLI."});
    }
    if runtime == "qwen"
        && tokio::time::timeout_at(deadline, process::help(&path, &self::path(state)))
            .await
            .ok()
            .flatten()
            .and_then(|help| qwen_acp_arg(&help))
            .is_none()
    {
        return json!({"runtime":runtime,"available":false,"signedIn":null,"models":[],"version":version,"reason":"Installed Qwen Code command has no ACP server flag (--acp). Upgrade Qwen Code on this host."});
    }
    let (available, signed, models) = if crate::data::logins::device_runtime(runtime) {
        let signed = tokio::time::timeout_at(
            deadline,
            crate::data::logins::device_signed_in(state, &path, runtime),
        )
        .await
        .ok()
        .flatten();
        (true, signed.map_or(Value::Null, Value::Bool), json!([]))
    } else {
        let (available, models) = tokio::time::timeout_at(
            deadline,
            protocol::probe(&path, runtime, &self::path(state)),
        )
        .await
        .ok()
        .flatten()
        .unwrap_or((false, json!([])));
        (available, Value::Null, models)
    };
    json!({"runtime":runtime,"available":available,"signedIn":signed,"models":models,"version":version,"reason":if available{Value::Null}else{json!("Installed command did not pass the harness protocol check. Check its ACP support and host login.")}})
}
pub async fn runtimes(state: &AppState) -> Value {
    let mut cache = state.config.harness.cache.lock().await;
    if let Some((at, value)) = &*cache {
        if at.elapsed() < Duration::from_secs(30) {
            return value.clone();
        }
    }
    let deadline = tokio::time::Instant::now() + CATALOG_TIMEOUT;
    let choices = join_all(RUNTIMES.into_iter().map(|runtime| async move {
        let mut value = availability(state, runtime, deadline).await;
        value["label"] = json!(label(runtime));
        value["enabled"] = json!(true);
        value
    }))
    .await;
    let value = json!({"defaultRuntime":if executable(state,"codex").is_some(){"codex"}else{"api"},"choices":choices});
    *cache = Some((Instant::now(), value.clone()));
    value
}
pub fn handles(path: &str, method: &Method) -> bool {
    *method == Method::GET
        && (path == "/api/runtimes"
            || path.starts_with("/api/agents/") && path.ends_with("/runtimes"))
}
pub async fn local(state: &AppState, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    let mut value = runtimes(state).await;
    if path != "/api/runtimes" {
        let id = path
            .trim_start_matches("/api/agents/")
            .trim_end_matches("/runtimes");
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let profile = data::agents::read(db, id)?;
        for choice in value["choices"]
            .as_array_mut()
            .ok_or_else(Failure::storage)?
        {
            let runtime = string(choice, "runtime").to_owned();
            if choice["models"].as_array().is_none_or(Vec::is_empty) {
                choice["models"] = one(
                    db,
                    "SELECT models FROM harness_catalog WHERE runtime=?",
                    [&runtime],
                )?
                .map(|v| data::json(&v["models"]))
                .transpose()?
                .unwrap_or(json!([]));
            }
            choice["model"] = json!("");
            choice["capabilities"] = capabilities(&runtime);
            choice["enabled"] = choice["available"].clone();
        }
        value = json!({"runtime":profile["runtime"],"revision":profile["revision"],"dispatchCapabilities":data::agents::capabilities(string(&profile,"runtime")),"choices":value["choices"]});
    }
    Ok(crate::json_response(200, value))
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/runtimes", any(crate::dispatch))
        .route("/api/agents/{id}/runtimes", any(crate::dispatch))
}
pub async fn run(
    state: &AppState,
    turn: &str,
    model: &str,
    messages: &[Value],
    phase: &str,
    private: bool,
) -> Result<Option<String>> {
    match store::run(state, turn, model, messages, phase, private).await {
        // The engine lost the saved conversation before doing any work; the
        // session is forgotten, so the turn starts a new one.
        Err(failure) if failure.code == store::SESSION_MISSING => {
            store::run(state, turn, model, messages, phase, private).await
        }
        result => result,
    }
}
pub(crate) async fn settle_process(state: &AppState, turn: &str) {
    let cleanup = state
        .config
        .harness
        .stopping_processes
        .lock()
        .ok()
        .and_then(|mut processes| processes.remove(turn));
    if let Some(cleanup) = cleanup {
        let _ = cleanup.await;
    }
}
pub async fn stop(state: &AppState) {
    if let Err(error) = crate::turns::harness::drain(state).await {
        eprintln!("Harness shutdown failed: {}", error.message);
    }
    state.config.harness.homes.lock().await.clear();
    let tasks = state
        .config
        .harness
        .revocations
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default();
    for task in tasks {
        let _ = task.await;
    }
}
pub async fn approve(
    state: &AppState,
    turn: &str,
    kind: &str,
    command: Option<&str>,
    description: &str,
    input: &Value,
    token: &str,
) -> Result<bool> {
    store::approve(state, turn, kind, command, description, input, token).await
}
pub async fn approve_sandbox_command(
    state: &AppState,
    turn: &str,
    command: &str,
    description: &str,
    input: &Value,
) -> Result<bool> {
    store::approve_sandbox_command(state, turn, command, description, input).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_text_lists_the_acp_subcommand() {
        let agy = "Usage of agy:\n  --add-dir   Add a directory\n\nAvailable subcommands:\n  acp             Start the Agent Client Protocol (ACP) stdio server\n  agent           List available agents\n";
        assert!(lists_acp(agy));
        assert!(!lists_acp(
            "Usage: antigravity [options]\n  --accept  Accept the license\n"
        ));
        assert!(!lists_acp(""));
        assert_eq!(
            qwen_acp_arg("qwen --acp --model qwen3-coder"),
            Some("--acp")
        );
        assert_eq!(
            qwen_acp_arg("qwen --experimental-acp"),
            Some("--experimental-acp")
        );
        assert_eq!(qwen_acp_arg(agy), Some("acp"));
        assert_eq!(qwen_acp_arg("Usage: qwen [options]"), None);
    }

    #[test]
    fn startup_unbinds_removed_providers_and_preserves_supported_sessions() -> crate::db::Result<()>
    {
        let home = process::ProbeHome::new()?;
        let path = home.0.join("state.sqlite");
        let supported = ["codex", "claude", "antigravity", "pi", "opencode", "qwen"];
        let removed = ["hermes", "grok", "gemini", "kiro", "acp"];
        {
            let database = crate::db::open(&path, false, 0)?;
            let db = &database.connection;
            crate::files::init(db)?;
            data::initialize(&database)?;
            db.execute_batch(include_str!("schema.sql"))?;
            db.execute("CREATE TABLE harness_models(agent TEXT NOT NULL,runtime TEXT NOT NULL,model TEXT NOT NULL,PRIMARY KEY(agent,runtime)) STRICT", [])?;
            for kind in supported.into_iter().chain(removed) {
                let instance = format!("work-{kind}");
                db.execute(
                    "INSERT INTO provider_instances(id,kind,display_name) VALUES(?1,?2,?1)",
                    [instance.as_str(), kind],
                )?;
                db.execute(
                    "INSERT INTO agents(id,name,model,instructions,provider_instance) VALUES(?1,?1,'model','Work.',?2)",
                    [kind, instance.as_str()],
                )?;
                db.execute("INSERT INTO harness_models VALUES(?1,?1,'model')", [kind])?;
                db.execute("INSERT INTO harness_catalog VALUES(?,'[]')", [kind])?;
                db.execute(
                    "INSERT INTO harness_sessions VALUES(?1,'direct',?1,'/workspace',?1)",
                    [kind],
                )?;
            }
        }

        for _ in 0..2 {
            let database = crate::db::open(&path, false, 0)?;
            data::initialize(&database)?;
            let db = &database.connection;
            initialize(db).map_err(|failure| failure.message)?;

            let dropped: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='harness_models'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(dropped, 0, "harness_models table should be dropped");
            for (table, column) in [
                ("provider_instances", "kind"),
                ("harness_catalog", "runtime"),
                ("harness_sessions", "runtime"),
            ] {
                let values = db
                    .prepare(&format!("SELECT {column} FROM {table} ORDER BY {column}"))?
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert_eq!(
                    values,
                    ["antigravity", "claude", "codex", "opencode", "pi", "qwen"],
                    "{table}"
                );
            }
            for kind in supported.into_iter().chain(removed) {
                let (binding, model, instructions): (String, String, String) = db.query_row(
                    "SELECT provider_instance,model,instructions FROM agents WHERE id=?",
                    [kind],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                if supported.contains(&kind) {
                    assert_eq!(binding, format!("work-{kind}"));
                } else {
                    assert!(binding.is_empty(), "{kind} still bound to {binding}");
                }
                assert_eq!(model, "model");
                assert_eq!(instructions, "Work.");
            }
        }
        Ok(())
    }
}
