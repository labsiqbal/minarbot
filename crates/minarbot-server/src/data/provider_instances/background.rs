//! Which provider runs Minarbot's own background work (memory extraction and
//! consolidation, compaction summaries, routing, and goal judging), plus the
//! `/api/provider-instances/background` settings endpoint.

use super::{auth, openai};
use crate::{
    data::{all, closed, error, one, string, transaction, Result},
    json_response,
    web::Failure,
    AppState,
};
use axum::{http::Method, response::Response};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

fn valid_model(value: &str) -> bool {
    value.len() <= 160 && !value.chars().any(char::is_control)
}

fn cli_installed(row: &Value, executable: &impl Fn(&str) -> Option<PathBuf>) -> bool {
    let binary = string(row, "binary_path");
    let path = if binary.is_empty() {
        executable(string(row, "kind"))
    } else {
        Some(PathBuf::from(binary))
    };
    path.is_some_and(|path| {
        path.metadata()
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    })
}

fn supports_dedicated_background_kind(kind: &str) -> bool {
    matches!(
        kind,
        "codex" | "claude" | "antigravity" | "pi" | "opencode" | "qwen" | openai::KIND
    )
}

fn supports_auto_background_kind(kind: &str) -> bool {
    matches!(
        kind,
        "codex" | "claude" | "pi" | "opencode" | "qwen" | openai::KIND
    )
}

fn instance_usable_for_background(
    row: &Value,
    executable: &impl Fn(&str) -> Option<PathBuf>,
) -> bool {
    if row["enabled"] != 1 {
        return false;
    }
    match string(row, "kind") {
        openai::KIND => openai::ready_row(row),
        "codex" | "claude" | "antigravity" | "pi" | "opencode" | "qwen" => {
            cli_installed(row, executable)
        }
        _ => false,
    }
}

pub(crate) fn status(db: &Connection) -> Result<Value> {
    let row = one(
        db,
        "SELECT enabled,provider_instance,model,revision FROM background_model_settings WHERE id=1",
        [],
    )?;
    Ok(match row {
        Some(row) => json!({
            "enabled": row["enabled"] == 1,
            "providerInstance": row["provider_instance"],
            "model": row["model"],
            "revision": row["revision"],
        }),
        None => json!({
            "enabled": false,
            "providerInstance": "",
            "model": "",
            "revision": 0,
        }),
    })
}

fn save(db: &Connection, body: &Value) -> Result<()> {
    if !closed(
        body,
        &["id", "enabled", "providerInstance", "model", "revision"],
    ) {
        return Err(error(400, "Invalid background model settings."));
    }
    let enabled = body["enabled"]
        .as_bool()
        .ok_or_else(|| error(400, "Field enabled must be a boolean."))?;
    let instance_id = body["providerInstance"]
        .as_str()
        .map(str::trim)
        .ok_or_else(|| error(400, "Field providerInstance must be a string."))?;
    let model = body["model"]
        .as_str()
        .map(str::trim)
        .filter(|m| valid_model(m))
        .ok_or_else(|| error(400, "Field model is invalid."))?;
    let revision = body["revision"]
        .as_i64()
        .filter(|r| *r >= 0)
        .ok_or_else(|| error(400, "Field revision is invalid."))?;
    let current = one(
        db,
        "SELECT revision FROM background_model_settings WHERE id=1",
        [],
    )?
    .and_then(|row| row["revision"].as_i64())
    .unwrap_or(0);
    if current != revision {
        return Err(error(
            409,
            "Background model settings changed. Reload them.",
        ));
    }
    if enabled && instance_id.is_empty() {
        return Err(error(
            400,
            "Choose a provider instance when enabling a dedicated background model.",
        ));
    }
    if !instance_id.is_empty() {
        let Some(target) = super::row(db, instance_id)? else {
            return Err(error(404, "Background provider instance not found."));
        };
        if !supports_dedicated_background_kind(string(&target, "kind")) {
            return Err(error(
                400,
                "Unsupported background provider kind. Choose Claude, Codex, Antigravity, Pi, OpenCode, Qwen Code, or an OpenAI-compatible provider.",
            ));
        }
        if enabled
            && string(&target, "kind") == openai::KIND
            && model.is_empty()
            && openai::default_model_from_row(&target).is_empty()
        {
            return Err(error(
                400,
                "Enter a model ID for this OpenAI-compatible background provider.",
            ));
        }
    }
    db.execute(
        "INSERT INTO background_model_settings(id,enabled,provider_instance,model,revision)
         VALUES(1,?,?,?,1)
         ON CONFLICT(id) DO UPDATE SET
           enabled=excluded.enabled,
           provider_instance=excluded.provider_instance,
           model=excluded.model,
           revision=background_model_settings.revision+1",
        params![enabled as i64, instance_id, model],
    )?;
    Ok(())
}

pub(super) fn route(state: &AppState, method: &Method, body: &Value) -> Result<Response> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    match *method {
        Method::GET => Ok(json_response(200, status(db)?)),
        Method::POST => {
            transaction(db, || save(db, body))?;
            Ok(json_response(200, status(db)?))
        }
        _ => Err(error(405, "Use GET or POST for background model settings.")),
    }
}

/// Resolves `(provider_instance_id, model)` for background tasks (`memory_*`,
/// `compaction`, `routing`, `goal_judge`).
///
/// 1. When the owner enabled a dedicated Background model in Settings and that
///    provider instance is enabled and usable, all agents route background work
///    to it (including Antigravity when explicitly chosen).
/// 2. Otherwise, non-Antigravity agents run background work on their own
///    provider; Antigravity agents fall back to a signed-in/installed Codex,
///    Claude, Pi, OpenCode, or Qwen provider, or an enabled OpenAI-compatible
///    provider with a model.
pub(crate) fn background_target(
    db: &Connection,
    current: &Value,
    model: &str,
    executable: impl Fn(&str) -> Option<PathBuf>,
) -> Result<Option<(String, String)>> {
    if super::super::table(db, "background_model_settings")? {
        if let Some(cfg) = one(
            db,
            "SELECT provider_instance,model FROM background_model_settings WHERE id=1 AND enabled=1",
            [],
        )? {
            let target_id = string(&cfg, "provider_instance");
            if !target_id.is_empty() {
                if let Some(target_row) = super::row(db, target_id)? {
                    if instance_usable_for_background(&target_row, &executable) {
                        let chosen_model = {
                            let explicit = string(&cfg, "model");
                            if !explicit.is_empty() {
                                explicit.to_owned()
                            } else if string(&target_row, "kind") == openai::KIND {
                                openai::default_model_from_row(&target_row)
                            } else {
                                String::new()
                            }
                        };
                        if string(&target_row, "kind") != openai::KIND || !chosen_model.is_empty() {
                            return Ok(Some((target_id.to_owned(), chosen_model)));
                        }
                    }
                }
            }
        }
    }

    if supports_auto_background_kind(string(current, "kind")) {
        let chosen = if current["kind"] == openai::KIND && model.trim().is_empty() {
            openai::default_model_from_row(current)
        } else {
            model.to_owned()
        };
        return Ok(Some((string(current, "id").to_owned(), chosen)));
    }

    let mut installed = all(
        db,
        "SELECT id,kind,binary_path,home_path,environment,enabled FROM provider_instances WHERE enabled=1 AND kind IN('codex','claude','pi','opencode','qwen') ORDER BY CASE kind WHEN 'codex' THEN 0 WHEN 'claude' THEN 1 ELSE 2 END, rowid",
        [],
    )?;
    installed.retain(|provider| cli_installed(provider, &executable));
    if let Some(provider) = installed
        .iter()
        .find(|provider| auth::local_status(provider)["status"] == "authenticated")
        .or(installed.first())
    {
        return Ok(Some((string(provider, "id").to_owned(), String::new())));
    }

    let openai_rows = all(
        db,
        "SELECT id,kind,enabled,environment FROM provider_instances WHERE enabled=1 AND kind='openai-compatible' ORDER BY rowid",
        [],
    )?;
    for row in openai_rows {
        let default_model = openai::default_model_from_row(&row);
        if openai::ready_row(&row) && !default_model.is_empty() {
            return Ok(Some((string(&row, "id").to_owned(), default_model)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, harness::process::ProbeHome};

    fn home(credential: Option<&str>) -> db::Result<(ProbeHome, String)> {
        let home = ProbeHome::new()?;
        if let Some(name) = credential {
            std::fs::write(home.0.join(name), "{}")?;
        }
        let path = home.0.to_str().ok_or("home path")?.to_owned();
        Ok((home, path))
    }

    #[test]
    fn background_work_prefers_dedicated_setting_then_falls_back_cleanly() -> db::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../provider-instances.sql"))?;
        db.execute_batch(
            "CREATE TABLE background_model_settings(
                id INTEGER PRIMARY KEY CHECK(id=1),
                enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)),
                provider_instance TEXT NOT NULL DEFAULT '',
                model TEXT NOT NULL DEFAULT '',
                revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0)
            ) STRICT;",
        )?;
        let antigravity = json!({"id":"agy","kind":"antigravity"});
        let codex = json!({"id":"codex","kind":"codex"});
        let target = |provider| {
            background_target(&db, provider, "agent-model", |_| None)
                .map_err(|failure| failure.message)
        };
        assert_eq!(target(&antigravity)?, None);
        let (_signed_out, signed_out) = home(None)?;
        let (_signed_in, signed_in) = home(Some(".credentials.json"))?;
        db.execute(
            "INSERT INTO provider_instances(id,kind,display_name,enabled,binary_path,home_path,environment) VALUES
                ('disabled','claude','Disabled',0,'/bin/sh',?2,'[]'),
                ('missing','claude','Missing',1,'/does-not-exist',?2,'[]'),
                ('codex','codex','Codex',1,'/bin/sh',?1,'[]'),
                ('claude','claude','Claude',1,'/bin/sh',?2,'[]'),
                ('pi','pi','Pi',1,'/bin/sh',?1,'[]'),
                ('opencode','opencode','OpenCode',1,'/bin/sh',?1,'[]'),
                ('qwen','qwen','Qwen Code',1,'/bin/sh',?1,'[]'),
                ('agy','antigravity','Antigravity',1,'/bin/sh',?1,'[]'),
                ('local-vllm','openai-compatible','Local vLLM',1,'','','[{\"name\":\"OPENAI_BASE_URL\",\"value\":\"http://127.0.0.1:8000/v1\",\"secret\":false}]')",
            [&signed_out, &signed_in],
        )?;
        assert_eq!(
            target(&antigravity)?,
            Some(("claude".into(), String::new()))
        );
        assert_eq!(
            target(&codex)?,
            Some(("codex".into(), "agent-model".into()))
        );

        // Pi, OpenCode, Qwen Code, and Antigravity are accepted when explicitly chosen.
        let mut expected_rev = 0;
        for kind in ["pi", "opencode", "qwen"] {
            save(
                &db,
                &json!({
                    "enabled": true,
                    "providerInstance": kind,
                    "model": "",
                    "revision": expected_rev
                }),
            )
            .map_err(|e| e.message)?;
            expected_rev += 1;
            assert_eq!(target(&antigravity)?, Some((kind.into(), String::new())));
        }
        save(
            &db,
            &json!({
                "enabled": true,
                "providerInstance": "agy",
                "model": "gemini-4-hydrogen-low",
                "revision": expected_rev
            }),
        )
        .map_err(|e| e.message)?;
        expected_rev += 1;
        assert_eq!(
            target(&antigravity)?,
            Some(("agy".into(), "gemini-4-hydrogen-low".into()))
        );
        assert_eq!(
            target(&codex)?,
            Some(("agy".into(), "gemini-4-hydrogen-low".into()))
        );

        // Dedicated background model routes both Codex and Antigravity background work to vLLM.
        save(
            &db,
            &json!({
                "enabled": true,
                "providerInstance": "local-vllm",
                "model": "qwen3-32b",
                "revision": expected_rev
            }),
        )
        .map_err(|e| e.message)?;
        assert_eq!(
            target(&antigravity)?,
            Some(("local-vllm".into(), "qwen3-32b".into()))
        );
        assert_eq!(
            target(&codex)?,
            Some(("local-vllm".into(), "qwen3-32b".into()))
        );
        Ok(())
    }
}
