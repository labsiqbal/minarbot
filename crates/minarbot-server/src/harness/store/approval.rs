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
        // Swarm worker threads are hidden from the UI, so no owner can ever see
        // or approve an interactive card there. Fail closed immediately instead
        // of blocking forever.
        if crate::swarm::is_worker_turn(db, turn_id)?
            || crate::swarm::is_worker_thread(db, string(&turn, "thread"))?
        {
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
}
