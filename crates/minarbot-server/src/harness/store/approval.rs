//! Owner approvals for harness tools and the workspace boundary they check.

use crate::data::{agents, all, error, exists, one, string};
use crate::harness::{config, Result};
use crate::mcp::secrets::redact;
use crate::{turns, web::Failure, AppState};
use rusqlite::Connection;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermissionMode {
    Bypass,
    AutoEdits,
    Ask,
}

impl PermissionMode {
    /// The stricter of two modes: Ask over AutoEdits over Bypass.
    pub(crate) fn stricter(self, other: Self) -> Self {
        let rank = |mode| match mode {
            Self::Bypass => 0,
            Self::AutoEdits => 1,
            Self::Ask => 2,
        };
        if rank(self) >= rank(other) {
            self
        } else {
            other
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Bypass => "bypass",
            Self::AutoEdits => "auto_edits",
            Self::Ask => "ask",
        }
    }
}

pub(crate) fn parse_permission_mode(raw: &str) -> Option<PermissionMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bypass" | "turbo" => Some(PermissionMode::Bypass),
        "auto_edits" | "accept-edits" => Some(PermissionMode::AutoEdits),
        "ask" | "default" | "supervised" => Some(PermissionMode::Ask),
        "" | "inherit" => None,
        _ => None,
    }
}

fn extract_permission_mode_from_options(options: &Value) -> Option<PermissionMode> {
    options
        .get("permissionMode")
        .or_else(|| options.get("permission_mode"))
        .and_then(Value::as_str)
        .and_then(parse_permission_mode)
}

pub(crate) fn extract_profile_permission_mode(profile: &Value) -> Option<PermissionMode> {
    if let Some(opts) = profile.get("modelOptions").filter(|v| v.is_object()) {
        if let Some(mode) = extract_permission_mode_from_options(opts) {
            return Some(mode);
        }
    }
    let raw = string(profile, "model_options");
    if !raw.is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
            if let Some(mode) = extract_permission_mode_from_options(&parsed) {
                return Some(mode);
            }
        }
    }
    None
}

pub(crate) fn effective_permission_mode(
    state: &AppState,
    db: &Connection,
    turn: &Value,
    profile: &Value,
) -> Result<PermissionMode> {
    let default = if state.config.harness.test_mode {
        PermissionMode::Ask
    } else {
        PermissionMode::Bypass
    };
    resolve_permission_mode(db, string(turn, "id"), profile, default, 0)
}

/// The mode the owner chose for the workers `agent` starts: its "Subagent
/// permissions" when set, which may be looser or stricter than the agent's
/// own mode.
pub(crate) fn subagent_permission_mode(
    db: &Connection,
    agent: &str,
) -> Result<Option<PermissionMode>> {
    Ok(extract_permission_mode_from_options(
        &agents::swarm::get(db, agent)?.model_options,
    ))
}

/// The mode `turn_id` runs in. A swarm worker runs in the mode the owner set
/// for it: the starting agent's "Subagent permissions", or without them the
/// agent's own mode. The mode its tool call asked for may only tighten that,
/// and a worker another worker started never runs looser than that worker.
fn resolve_permission_mode(
    db: &Connection,
    turn_id: &str,
    profile: &Value,
    default: PermissionMode,
    depth: usize,
) -> Result<PermissionMode> {
    let own = extract_profile_permission_mode(profile).unwrap_or(default);
    let Some(worker) = crate::swarm::worker_permission_info(db, turn_id)? else {
        return Ok(own);
    };
    let mut ceiling = match subagent_permission_mode(db, &worker.agent)? {
        Some(mode) => mode,
        None if !worker.agent.is_empty() && worker.agent != string(profile, "id") => {
            match agents::read(db, &worker.agent) {
                Ok(starter) => {
                    own.stricter(extract_profile_permission_mode(&starter).unwrap_or(default))
                }
                Err(_) => own,
            }
        }
        None => own,
    };
    if let Some(spawner) = worker.spawner_turn.as_deref().filter(|_| depth < 4) {
        ceiling = ceiling.stricter(resolve_permission_mode(
            db,
            spawner,
            profile,
            default,
            depth + 1,
        )?);
    }
    Ok(extract_permission_mode_from_options(&worker.model_options)
        .map_or(ceiling, |asked| asked.stricter(ceiling)))
}

pub(super) fn command_prefix(command: &str) -> Option<&str> {
    (command.len() <= 512
        && command.split(' ').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        }))
    .then_some(command)
}

const APPROVAL_INPUT_LIMIT: usize = 32_000;

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn format_approval_input(input: &Value, clean: &dyn Fn(&str) -> String) -> String {
    let serialized = clean(&input.to_string());
    if serialized.len() <= APPROVAL_INPUT_LIMIT {
        return serialized;
    }
    let file_path = input["file_path"]
        .as_str()
        .or_else(|| input["path"].as_str())
        .map(|path| {
            let cleaned = clean(path);
            truncate_utf8(&cleaned, 512).to_owned()
        });
    let original_bytes = serialized.len();
    let mut preview_cap = 16_000usize.min(serialized.len());
    loop {
        let preview = truncate_utf8(&serialized, preview_cap);
        let mut obj = serde_json::json!({
            "truncated": true,
            "originalBytes": original_bytes,
            "preview": preview,
        });
        if let Some(path) = &file_path {
            obj["file_path"] = Value::String(path.clone());
        }
        let out = obj.to_string();
        if out.len() <= APPROVAL_INPUT_LIMIT || preview_cap == 0 {
            return out;
        }
        preview_cap /= 2;
    }
}

pub async fn approve(
    state: &AppState,
    turn_id: &str,
    kind: &str,
    command: Option<&str>,
    description: &str,
    input: &Value,
    token: &str,
) -> Result<bool> {
    approve_inner(
        state,
        turn_id,
        kind,
        command,
        description,
        input,
        token,
        false,
    )
    .await
}

/// Approves a workspace `run_shell` command that will execute inside the Linux
/// `bwrap` sandbox (mounted `--ro-bind` for read-only bindings).
pub async fn approve_sandbox_command(
    state: &AppState,
    turn_id: &str,
    command: &str,
    description: &str,
    input: &Value,
) -> Result<bool> {
    approve_inner(
        state,
        turn_id,
        "command",
        Some(command),
        description,
        input,
        "",
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn approve_inner(
    state: &AppState,
    turn_id: &str,
    kind: &str,
    command: Option<&str>,
    description: &str,
    input: &Value,
    token: &str,
    sandboxed: bool,
) -> Result<bool> {
    let id = uuid::Uuid::new_v4().to_string();
    let mut changes = state.events.subscribe();
    let _wait = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let turn = one(
            db,
            "SELECT * FROM turns WHERE id=? AND status='running'",
            [turn_id],
        )?
        .ok_or_else(|| error(409, "Task has stopped."))?;
        if turn["agent"] == crate::mcp::guide::ID {
            return Ok(false);
        }
        let is_swarm_worker = crate::swarm::is_worker_turn(db, turn_id)?
            || crate::swarm::is_worker_thread(db, string(&turn, "thread"))?;
        if is_swarm_worker && crate::swarm::is_worker_read_only(db, turn_id)? {
            return Ok(false);
        }
        let profile = agents::read(db, string(&turn, "agent"))?;
        let binding = if kind == "craft" {
            None
        } else {
            let binding = turns::harness::workspace(state, db, &turn)?
                .ok_or_else(|| error(403, "Shell requires a workspace."))?;
            if !binding.write
                && turns::harness::restricted(db, &turn)?
                && !(sandboxed && crate::platform::LINUX_SANDBOX)
            {
                return Ok(false);
            }
            Some(binding)
        };
        let mode = effective_permission_mode(state, db, &turn, &profile)?;
        if mode == PermissionMode::Bypass && binding.as_ref().is_none_or(|b| b.write) {
            return Ok(true);
        }
        if mode == PermissionMode::AutoEdits
            && kind == "file"
            && binding.as_ref().is_some_and(|b| {
                b.write
                    && input["file_path"]
                        .as_str()
                        .or_else(|| input["path"].as_str())
                        .is_none_or(|p| inside(&b.directory, p))
            })
        {
            return Ok(true);
        }
        if is_swarm_worker {
            // Hidden worker threads cannot display interactive approval cards.
            return Ok(false);
        }
        let workspace = match &binding {
            Some(binding) => binding.directory.to_str(),
            None => Some(""),
        };
        let mut secrets = vec![token.to_owned()];
        secrets.extend(state.computer.hub.meter.secret(turn_id));
        if let Some(instance) = crate::data::provider_instances::launch_config_from_db(
            state,
            db,
            string(&profile, "provider_instance"),
        )? {
            secrets.extend(instance.3.into_values().filter(|value| !value.is_empty()));
        }
        let prefix = command
            .filter(|_| kind == "command")
            .filter(|c| !secrets.iter().any(|s| c.contains(s)))
            .and_then(command_prefix);
        if !turns::harness::peer(db, turn_id)? {
            if let Some(prefix) = prefix {
                for row in all(db,"SELECT prefix FROM harness_policies WHERE agent=? AND runtime=? AND workspace=?",rusqlite::params![turn["agent"].as_str(),profile["runtime"].as_str(),workspace])?{let saved=string(&row,"prefix");if prefix==saved||prefix.starts_with(&format!("{saved} ")){return Ok(true);}}
            }
        }
        let clean = |v: &str| {
            redact(
                &if token.is_empty() {
                    v.to_owned()
                } else {
                    v.replace(token, "[redacted]")
                },
                &secrets,
                false,
            )
        };
        let serialized = format_approval_input(input, &clean);
        let wait = config::CardWait::start(state, turn_id)?;
        db.execute("INSERT INTO harness_approvals(id,turn,agent,runtime,workspace,kind,description,command,prefix,input,state) VALUES(?,?,?,?,?,?,?,?,?,?,'approval')",rusqlite::params![id,turn_id,turn["agent"].as_str(),profile["runtime"].as_str(),workspace,kind,clean(description),command.map(clean),prefix,serialized])?;
        wait
    };
    loop {
        {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let row = one(
                &guard.connection,
                "SELECT state,decision FROM harness_approvals WHERE id=?",
                [&id],
            )?
            .ok_or_else(Failure::storage)?;
            if row["state"] == "decided" {
                return Ok(row["decision"] != "deny");
            }
            if row["state"] != "approval"
                || !exists(
                    &guard.connection,
                    "SELECT 1 FROM turns WHERE id=? AND status='running'",
                    [turn_id],
                )?
            {
                return Err(error(
                    409,
                    "Tool approval expired because this turn stopped.",
                ));
            }
        }
        tokio::select! {_=changes.recv()=>(),_=tokio::time::sleep(Duration::from_millis(100))=>()}
    }
}
pub fn inside(workspace: &Path, path: &str) -> bool {
    if path.is_empty() || path.contains('\0') {
        return false;
    }
    let Ok(root) = workspace.canonicalize() else {
        return false;
    };
    let target = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    if target
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let mut current = target.as_path();
    while !current.exists() {
        let Some(parent) = current.parent() else {
            return false;
        };
        current = parent;
    }
    target.starts_with(&root) && current.canonicalize().is_ok_and(|p| p.starts_with(&root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn approval_input_truncates_large_utf8_payloads_to_valid_json() -> crate::db::Result<()> {
        let clean = |s: &str| s.to_owned();
        let small = json!({"file_path": "index.html", "content": "<h1>Hi</h1>"});
        assert_eq!(format_approval_input(&small, &clean), small.to_string());

        let large_html = "<div>✨日本語テスト</div>".repeat(3_000);
        let large = json!({"file_path": "index.html", "content": large_html});
        let formatted = format_approval_input(&large, &clean);
        assert!(formatted.len() <= APPROVAL_INPUT_LIMIT);
        let parsed: Value = serde_json::from_str(&formatted)?;
        assert_eq!(parsed["truncated"], json!(true));
        assert_eq!(parsed["file_path"], json!("index.html"));
        assert!(parsed["originalBytes"].as_u64().unwrap_or(0) > APPROVAL_INPUT_LIMIT as u64);
        assert!(!parsed["preview"].as_str().unwrap_or("").is_empty());

        // Heavy JSON-escape expansion still fits under the byte cap.
        let control = json!({"path": "blob.bin", "content": "\u{0001}".repeat(20_000)});
        let escaped = format_approval_input(&control, &clean);
        assert!(escaped.len() <= APPROVAL_INPUT_LIMIT);
        let parsed_escaped: Value = serde_json::from_str(&escaped)?;
        assert_eq!(parsed_escaped["truncated"], json!(true));
        assert_eq!(parsed_escaped["file_path"], json!("blob.bin"));
        Ok(())
    }

    fn make_approval_test_state(
        scratch: &crate::harness::process::ProbeHome,
        workspace: &Path,
        write: bool,
        test_mode: bool,
    ) -> crate::db::Result<AppState> {
        use std::sync::Arc;
        let mut config: crate::config::Config = serde_json::from_value(json!({
            "database": scratch.0.join(format!("state-{}-{}.sqlite", write, test_mode)),
            "workspaces": [{"agent": "kira", "directory": workspace, "write": write}]
        }))?;
        config.harness.test_mode = test_mode;
        let database = crate::db::open(&config.database, false, 0)?;
        crate::files::init(&database.connection)?;
        crate::data::initialize(&database)?;
        crate::turns::initialize(&database.connection).map_err(|e| e.message)?;
        crate::swarm::initialize(&database.connection)?;
        database.connection.execute_batch(
            "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES('claude','claude','Claude Code',1);
             INSERT INTO agents(id,name,model,instructions,provider_instance,model_options)
                 VALUES('kira','Kira','claude-sonnet-4-6','','claude','{}');",
        )?;
        Ok(AppState {
            computer: Arc::new(crate::computer::Manager::new(&config)?),
            config: Arc::new(config),
            database: Arc::new(crate::db::Shared::new(database)),
            origin: "http://127.0.0.1".into(),
            auth: None,
            events: crate::events::Hub::new(),
            turns: turns::Runtime::default(),
            trial_pending: Arc::default(),
        })
    }

    #[tokio::test]
    async fn permission_modes_enforce_defaults_auto_edits_swarm_inheritance_and_readonly_safety(
    ) -> crate::db::Result<()> {
        let scratch = crate::harness::process::ProbeHome::new()?;
        let workspace = scratch.0.join("work");
        std::fs::create_dir(&workspace)?;

        // 1. Production mode (`test_mode = false`) defaults to Bypass with 0 harness_approvals rows.
        let prod_state = make_approval_test_state(&scratch, &workspace, true, false)?;
        {
            let guard = prod_state.database.lock().map_err(|_| "lock poisoned")?;
            guard.connection.execute(
                "INSERT INTO turns(id,agent,text,status,created) VALUES('t-prod','kira','Build','running','')",
                [],
            )?;
            let profile = agents::read(&guard.connection, "kira").map_err(|e| e.message)?;
            let turn = json!({"id": "t-prod", "agent": "kira"});
            assert_eq!(
                effective_permission_mode(&prod_state, &guard.connection, &turn, &profile)
                    .map_err(|e| e.message)?,
                PermissionMode::Bypass
            );
        }
        let ok = approve(
            &prod_state,
            "t-prod",
            "command",
            Some("chmod +x build.sh"),
            "Run command?",
            &json!({"command": "chmod +x build.sh"}),
            "",
        )
        .await
        .map_err(|e| e.message)?;
        assert!(ok);
        {
            let guard = prod_state.database.lock().map_err(|_| "lock poisoned")?;
            let count: i64 =
                guard
                    .connection
                    .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
            assert_eq!(count, 0);
        }

        // 2. Test mode (`test_mode = true`) defaults to Ask when permissionMode is unset,
        //    and respects Turbo / AutoEdits / Swarm inheritance / read-only worker safety.
        let test_state = make_approval_test_state(&scratch, &workspace, true, true)?;
        {
            let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
            let db = &guard.connection;
            db.execute_batch(&format!(
                "INSERT INTO turns(id,agent,text,status,created) VALUES
                    ('t-default','kira','Run','running',''),
                    ('t-auto','kira','Edit','running','');
                 INSERT INTO threads(id,agent,name,archived) VALUES
                    ('thr-w-write','kira','Swarm write',1),
                    ('thr-w-ro','kira','Swarm ro',1),
                    ('thr-w-ask','kira','Swarm ask',1);
                 INSERT INTO turns(id,agent,thread,text,status,created) VALUES
                    ('wt-write','kira','thr-w-write','','running',''),
                    ('wt-ro','kira','thr-w-ro','','running',''),
                    ('wt-ask','kira','thr-w-ask','','running','');
                 INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,workspace_root,state,created_at,updated_at)
                    VALUES('sw-1','t-default','kira','Nebula','Synth','{}','running',1,1);
                 INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,model_options,worker_turn,worker_thread,read_only,state,created_at,updated_at) VALUES
                    ('w-write','sw-1','dsp-lead','Build synth','claude','haiku','{{}}','wt-write','thr-w-write',0,'working',1,1),
                    ('w-ro','sw-1','qa-lead','Audit','claude','haiku','{{\"permissionMode\":\"bypass\"}}','wt-ro','thr-w-ro',1,'working',1,1),
                    ('w-ask','sw-1','strict-sub','Strict','claude','haiku','{{\"permissionMode\":\"ask\"}}','wt-ask','thr-w-ask',0,'working',1,1);",
                workspace.display()
            ))?;
            let profile = agents::read(db, "kira").map_err(|e| e.message)?;
            assert_eq!(
                effective_permission_mode(
                    &test_state,
                    db,
                    &json!({"id": "t-default", "agent": "kira"}),
                    &profile
                )
                .map_err(|e| e.message)?,
                PermissionMode::Ask
            );

            // Set orchestrator to `"turbo"` -> maps to Bypass and writable worker inherits it!
            db.execute(
                "UPDATE agents SET model_options='{\"permissionMode\":\"turbo\"}' WHERE id='kira'",
                [],
            )?;
            let turbo_profile = agents::read(db, "kira").map_err(|e| e.message)?;
            assert_eq!(
                effective_permission_mode(
                    &test_state,
                    db,
                    &json!({"id": "wt-write", "agent": "kira"}),
                    &turbo_profile
                )
                .map_err(|e| e.message)?,
                PermissionMode::Bypass
            );
            // Worker with explicit `"ask"` override resolves to Ask even when orchestrator is Turbo.
            assert_eq!(
                effective_permission_mode(
                    &test_state,
                    db,
                    &json!({"id": "wt-ask", "agent": "kira"}),
                    &turbo_profile
                )
                .map_err(|e| e.message)?,
                PermissionMode::Ask
            );
            // A worker's own request never loosens what the owner set: under
            // an Ask or AutoEdits agent, the worker that asked for Bypass
            // runs in the agent's mode, as does the one that asked nothing.
            for (mode, expected) in [
                ("ask", PermissionMode::Ask),
                ("auto_edits", PermissionMode::AutoEdits),
            ] {
                db.execute(
                    "UPDATE agents SET model_options=json_object('permissionMode',?) WHERE id='kira'",
                    [mode],
                )?;
                let capped = agents::read(db, "kira").map_err(|e| e.message)?;
                let run = |worker: &str| {
                    effective_permission_mode(
                        &test_state,
                        db,
                        &json!({"id": worker, "agent": "kira"}),
                        &capped,
                    )
                    .map_err(|e| e.message)
                };
                for worker in ["wt-ro", "wt-write"] {
                    assert_eq!(run(worker)?, expected, "{worker} under {mode}");
                }
                // "Subagent permissions" is the owner's own choice for
                // workers and holds in either direction; a worker's request
                // still only tightens it.
                db.execute(
                    "INSERT INTO agent_swarm_configs(agent,model_options) VALUES('kira','{\"permissionMode\":\"bypass\"}')",
                    [],
                )?;
                for (worker, expected) in [
                    ("wt-write", PermissionMode::Bypass),
                    ("wt-ro", PermissionMode::Bypass),
                    ("wt-ask", PermissionMode::Ask),
                ] {
                    assert_eq!(run(worker)?, expected, "{worker} with Bypass subagents");
                }
                db.execute("DELETE FROM agent_swarm_configs WHERE agent='kira'", [])?;
            }
            db.execute(
                "UPDATE agents SET model_options='{\"permissionMode\":\"turbo\"}' WHERE id='kira'",
                [],
            )?;
        }

        // Writable swarm worker inheriting Turbo auto-approves immediately with 0 rows.
        assert!(approve(
            &test_state,
            "wt-write",
            "command",
            Some("node --check synth.js"),
            "Check?",
            &json!({}),
            "",
        )
        .await
        .map_err(|e| e.message)?);

        // Read-only swarm worker NEVER auto-approves even with explicit `"permissionMode":"bypass"`.
        assert!(!approve_sandbox_command(
            &test_state,
            "wt-ro",
            "ls -la",
            "Run shell?",
            &json!({"command": "ls -la"}),
        )
        .await
        .map_err(|e| e.message)?);

        // Swarm worker with `"ask"` override fails closed without blocking on hidden thread.
        assert!(!approve(
            &test_state,
            "wt-ask",
            "command",
            Some("rm -rf dist"),
            "Remove?",
            &json!({}),
            "",
        )
        .await
        .map_err(|e| e.message)?);

        // Switch orchestrator to `auto_edits`: file edits inside workspace auto-approve,
        // while outside-workspace paths and non-file actions do not auto-approve.
        {
            let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
            guard.connection.execute(
                "UPDATE agents SET model_options='{\"permissionMode\":\"auto_edits\"}' WHERE id='kira'",
                [],
            )?;
        }
        assert!(approve(
            &test_state,
            "t-auto",
            "file",
            None,
            "Write synth.js",
            &json!({"path": "synth.js"}),
            "",
        )
        .await
        .map_err(|e| e.message)?);
        // Writable worker inheriting `auto_edits` auto-approves workspace file edit,
        // but fails closed for command approval and outside-workspace file paths.
        assert!(approve(
            &test_state,
            "wt-write",
            "file",
            None,
            "Write tokens.css",
            &json!({"file_path": "tokens.css"}),
            "",
        )
        .await
        .map_err(|e| e.message)?);
        assert!(!approve(
            &test_state,
            "wt-write",
            "file",
            None,
            "Write /etc/passwd",
            &json!({"file_path": "/etc/passwd"}),
            "",
        )
        .await
        .map_err(|e| e.message)?);
        assert!(!approve(
            &test_state,
            "wt-write",
            "network",
            None,
            "Fetch URL",
            &json!({}),
            "",
        )
        .await
        .map_err(|e| e.message)?);

        // Zero pending approval cards were created across all auto-approved and worker checks.
        {
            let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
            let count: i64 =
                guard
                    .connection
                    .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
            assert_eq!(count, 0);
        }

        // 3. Read-only workspace binding (`binding.write == false`) on a non-worker turn
        //    never auto-bypasses even when `effective_permission_mode` is `Bypass`.
        let ro_state = make_approval_test_state(&scratch, &workspace, false, false)?;
        {
            let guard = ro_state.database.lock().map_err(|_| "lock poisoned")?;
            guard.connection.execute(
                "INSERT INTO turns(id,agent,text,status,created) VALUES('t-ro-ws','kira','Inspect','running','')",
                [],
            )?;
        }
        let ro_clone = ro_state.clone();
        let decider = crate::supervisor::spawn("harness approval", async move {
            for _ in 0..50 {
                let decided = {
                    if let Ok(guard) = ro_clone.database.lock() {
                        guard.connection.execute(
                            "UPDATE harness_approvals SET state='decided',decision='deny' WHERE turn='t-ro-ws' AND state='approval'",
                            [],
                        ).unwrap_or(0) > 0
                    } else {
                        false
                    }
                };
                if decided {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let ro_allowed = approve_sandbox_command(
            &ro_state,
            "t-ro-ws",
            "rm -rf .",
            "Run shell?",
            &json!({"command": "rm -rf ."}),
        )
        .await
        .map_err(|e| e.message)?;
        let _ = decider.await;
        assert!(!ro_allowed);
        Ok(())
    }
}
