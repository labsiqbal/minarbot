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
pub enum ApprovalOutcome {
    Allowed,
    DeclinedByOwner,
    BlockedByRule(&'static str),
}

impl ApprovalOutcome {
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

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
    db: &Connection,
    turn: &Value,
    profile: &Value,
) -> Result<PermissionMode> {
    resolve_permission_mode(db, string(turn, "id"), profile, 0)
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
    depth: usize,
) -> Result<PermissionMode> {
    let own = extract_profile_permission_mode(profile).unwrap_or(PermissionMode::Bypass);
    let Some(worker) = crate::swarm::worker_permission_info(db, turn_id)? else {
        return Ok(own);
    };
    let mut ceiling = match subagent_permission_mode(db, &worker.agent)? {
        Some(mode) => mode,
        None if !worker.agent.is_empty() && worker.agent != string(profile, "id") => {
            match agents::read(db, &worker.agent) {
                Ok(starter) => own.stricter(
                    extract_profile_permission_mode(&starter).unwrap_or(PermissionMode::Bypass),
                ),
                Err(_) => own,
            }
        }
        None => own,
    };
    if let Some(spawner) = worker.spawner_turn.as_deref().filter(|_| depth < 4) {
        ceiling = ceiling.stricter(resolve_permission_mode(db, spawner, profile, depth + 1)?);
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
) -> Result<ApprovalOutcome> {
    approve_inner(
        state,
        turn_id,
        kind,
        command,
        description,
        input,
        token,
        // An engine's own shell is not in Minarbot's sandbox.
        if kind == "command" {
            Reach::Machine
        } else {
            Reach::Engine
        },
    )
    .await
}

/// Where an approved action runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// In the engine: a file, network or other tool.
    Engine,
    /// In `run_shell`'s sandbox.
    Sandbox,
    /// On this machine, outside every sandbox.
    Machine,
}

const OUTSIDE: &str = "Runs on this machine, outside the sandbox.";
const WORKER_OUTSIDE: &str = "Commands outside the sandbox need the owner's approval, and background swarm workers cannot ask for it. Use run_shell instead.";

/// Whether the owner lets this turn's shell use this machine. A swarm worker
/// needs the starting agent's switch too.
pub(crate) fn host_shell(db: &Connection, turn: &Value) -> Result<bool> {
    if !agents::isolation::host_shell(db, string(turn, "agent"))?
        || agents::isolation::project_sandbox(db, turn)?
    {
        return Ok(false);
    }
    match crate::swarm::worker_permission_info(db, string(turn, "id"))? {
        Some(worker) if !worker.agent.is_empty() => {
            agents::isolation::host_shell(db, &worker.agent)
        }
        _ => Ok(true),
    }
}

/// The mode this turn's shell uses this machine in, or `None` while the
/// switch is off.
pub(super) fn host_shell_mode(
    state: &AppState,
    turn: &Value,
    profile: &Value,
) -> Result<Option<PermissionMode>> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    host_shell(db, turn)?
        .then(|| effective_permission_mode(db, turn, profile))
        .transpose()
}

/// Approves something that runs on this machine or lets later commands do so.
/// The owner is asked in every permission mode, unless they turned on "Shell
/// uses this machine" for the agent.
pub async fn approve_machine(
    state: &AppState,
    turn_id: &str,
    kind: &str,
    command: Option<&str>,
    description: &str,
    input: &Value,
    token: &str,
) -> Result<ApprovalOutcome> {
    approve_inner(
        state,
        turn_id,
        kind,
        command,
        description,
        input,
        token,
        Reach::Machine,
    )
    .await
}

/// Approves a workspace `run_shell` command that will execute inside the host
/// sandbox (mounted `--ro-bind` on Linux or denied writes on macOS for
/// read-only bindings).
pub async fn approve_sandbox_command(
    state: &AppState,
    turn_id: &str,
    command: &str,
    description: &str,
    input: &Value,
) -> Result<ApprovalOutcome> {
    approve_inner(
        state,
        turn_id,
        "command",
        Some(command),
        description,
        input,
        "",
        Reach::Sandbox,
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
    reach: Reach,
) -> Result<ApprovalOutcome> {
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
        let is_swarm_worker = crate::swarm::is_worker_turn(db, turn_id)?
            || crate::swarm::is_worker_thread(db, string(&turn, "thread"))?;
        if is_swarm_worker && crate::swarm::is_worker_read_only(db, turn_id)? {
            let reason = if kind == "command" {
                "Read-only swarm workers cannot run shell commands; use Read, Glob, or Grep instead."
            } else {
                "Read-only swarm workers cannot modify files or request extra permissions."
            };
            return Ok(ApprovalOutcome::BlockedByRule(reason));
        }
        let profile = agents::isolation::profile(db, &turn)?;
        let binding = if kind == "craft" {
            None
        } else {
            let binding = turns::harness::workspace(state, db, &turn)?
                .ok_or_else(|| error(403, "Shell requires a workspace."))?;
            if !binding.write
                && turns::harness::restricted(db, &turn)?
                && !(reach == Reach::Sandbox && crate::sandbox::SUPPORTED)
            {
                return Ok(ApprovalOutcome::BlockedByRule(
                    "This agent has read-only access to the project workspace.",
                ));
            }
            Some(binding)
        };
        // A Sandboxed agent's engine is itself confined.
        let must_ask = reach == Reach::Machine
            && profile["isolationMode"] == agents::isolation::PERSONAL
            && !host_shell(db, &turn)?;
        if must_ask && is_swarm_worker {
            return Ok(ApprovalOutcome::BlockedByRule(WORKER_OUTSIDE));
        }
        let mode = effective_permission_mode(db, &turn, &profile)?;
        if !must_ask && mode == PermissionMode::Bypass && binding.as_ref().is_none_or(|b| b.write) {
            return Ok(ApprovalOutcome::Allowed);
        }
        if !must_ask
            && mode == PermissionMode::AutoEdits
            && kind == "file"
            && binding.as_ref().is_some_and(|b| {
                b.write
                    && input["file_path"]
                        .as_str()
                        .or_else(|| input["path"].as_str())
                        .is_none_or(|p| inside(&b.directory, p))
            })
        {
            return Ok(ApprovalOutcome::Allowed);
        }
        if is_swarm_worker {
            // Hidden worker threads cannot display interactive approval cards.
            return Ok(ApprovalOutcome::BlockedByRule(
                "Background swarm workers cannot ask the owner for interactive approval.",
            ));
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
            .filter(|_| kind == "command" && !must_ask)
            .filter(|c| !secrets.iter().any(|s| c.contains(s)))
            .and_then(command_prefix);
        if !turns::harness::peer(db, turn_id)? {
            if let Some(prefix) = prefix {
                for row in all(db,"SELECT prefix FROM harness_policies WHERE agent=? AND runtime=? AND workspace=?",rusqlite::params![turn["agent"].as_str(),profile["runtime"].as_str(),workspace])?{let saved=string(&row,"prefix");if prefix==saved||prefix.starts_with(&format!("{saved} ")){return Ok(ApprovalOutcome::Allowed);}}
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
        let description = if must_ask {
            format!("{}\n{OUTSIDE}", clean(description))
        } else {
            clean(description)
        };
        let serialized = format_approval_input(input, &clean);
        let wait = config::CardWait::start(state, turn_id)?;
        db.execute("INSERT INTO harness_approvals(id,turn,agent,runtime,workspace,kind,description,command,prefix,input,state) VALUES(?,?,?,?,?,?,?,?,?,?,'approval')",rusqlite::params![id,turn_id,turn["agent"].as_str(),profile["runtime"].as_str(),workspace,kind,description,command.map(clean),prefix,serialized])?;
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
                return Ok(if row["decision"] == "deny" {
                    ApprovalOutcome::DeclinedByOwner
                } else {
                    ApprovalOutcome::Allowed
                });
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
#[path = "approval_tests.rs"]
mod tests;
