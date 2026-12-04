//! Owner approvals for harness tools and the workspace boundary they check.

use crate::data::{agents, all, error, exists, one, string};
use crate::harness::{config, Result};
use crate::mcp::secrets::redact;
use crate::{turns, web::Failure, AppState};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) fn command_prefix(command: &str) -> Option<&str> {
    (command.len() <= 512
        && command.split(' ').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        }))
    .then_some(command)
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
        let profile = agents::read(db, string(&turn, "agent"))?;
        let binding = if kind == "craft" {
            None
        } else {
            let binding = turns::harness::workspace(state, db, &turn)?
                .ok_or_else(|| error(403, "Shell requires a workspace."))?;
            if !binding.write && turns::harness::restricted(db, &turn)? {
                return Ok(false);
            }
            Some(binding)
        };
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
        let serialized = clean(&input.to_string());
        if serialized.len() > 32000 {
            return Err(error(502, "Harness approval arguments exceed 32 KiB."));
        }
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
                    "Harness approval expired because this turn stopped.",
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
