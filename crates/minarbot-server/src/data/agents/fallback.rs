//! Per-agent fallback provider/model configuration and per-turn fallback receipts.

use super::swarm;
use crate::data::*;
use rusqlite::{params, OptionalExtension};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS agent_fallback(
    agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider_instance TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    model_options TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE TABLE IF NOT EXISTS agent_fallback_turns(
    turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
    provider_instance TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT ''
) STRICT;
"#;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Config {
    pub(crate) provider_instance: String,
    pub(crate) model: String,
    pub(crate) model_options: Value,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider_instance: String::new(),
            model: String::new(),
            model_options: json!({}),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Update {
    pub(crate) provider_instance: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) model_options: Option<Value>,
}

impl Update {
    pub(crate) fn is_empty(&self) -> bool {
        self.provider_instance.is_none() && self.model.is_none() && self.model_options.is_none()
    }
}

pub(crate) fn initialize(db: &Connection) -> crate::db::Result<()> {
    db.execute_batch(SCHEMA)?;
    Ok(())
}

fn ensure(db: &Connection) -> Result<()> {
    initialize(db).map_err(|_| Failure::storage())?;
    Ok(())
}

fn parse_optional_provider(db: &Connection, v: &Value) -> Result<Option<String>> {
    let Some(raw) = v.get("backupProviderInstance") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(String::new()));
    }
    let Some(id) = raw.as_str() else {
        return Err(error(400, "Invalid backup provider instance."));
    };
    if id.is_empty() {
        return Ok(Some(String::new()));
    }
    if !swarm::valid_provider_instance_id(id) {
        return Err(error(400, "Invalid backup provider instance."));
    }
    if !exists(db, "SELECT 1 FROM provider_instances WHERE id=?", [id])? {
        return Err(error(400, "Backup provider instance not found."));
    }
    Ok(Some(id.to_owned()))
}

fn parse_optional_model(v: &Value) -> Result<Option<String>> {
    let Some(raw) = v.get("backupModel") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(String::new()));
    }
    let Some(s) = raw.as_str() else {
        return Err(error(400, "Invalid backup model."));
    };
    let trimmed = s.trim();
    if trimmed.encode_utf16().count() > 160
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(error(400, "Invalid backup model."));
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_options(v: &Value) -> Result<Option<Value>> {
    let Some(raw) = v.get("backupModelOptions") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(json!({})));
    }
    if !raw.is_object() || raw.to_string().len() > 64 * 1024 {
        return Err(error(400, "Backup model options must be a JSON object."));
    }
    Ok(Some(raw.clone()))
}

pub(crate) fn parse_update(db: &Connection, v: &Value) -> Result<Update> {
    Ok(Update {
        provider_instance: parse_optional_provider(db, v)?,
        model: parse_optional_model(v)?,
        model_options: parse_optional_options(v)?,
    })
}

pub(crate) fn copy_request_fields(v: &Value, request: &mut Value) {
    for key in [
        "backupProviderInstance",
        "backupModel",
        "backupModelOptions",
    ] {
        if let Some(value) = v.get(key) {
            request[key] = value.clone();
        }
    }
}

pub(crate) fn get(db: &Connection, agent: &str) -> Result<Config> {
    if !table(db, "agent_fallback")? {
        return Ok(Config::default());
    }
    let row = db
        .query_row(
            "SELECT provider_instance,model,model_options FROM agent_fallback WHERE agent=?",
            [agent],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((provider_instance, model, options_raw)) = row else {
        return Ok(Config::default());
    };
    let model_options = serde_json::from_str(&options_raw)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Ok(Config {
        provider_instance,
        model,
        model_options,
    })
}

pub(crate) fn attach(db: &Connection, agent: &mut Value) -> Result<()> {
    let id = string(agent, "id").to_owned();
    let cfg = get(db, &id)?;
    agent["backupProviderInstance"] = json!(cfg.provider_instance);
    agent["backupModel"] = json!(cfg.model);
    agent["backupModelOptions"] = cfg.model_options;
    agent["backup_model"] = json!(cfg.model);
    Ok(())
}

pub(crate) fn save_update(
    db: &Connection,
    agent: &str,
    update: &Update,
    primary_provider: &str,
) -> Result<()> {
    if update.is_empty() {
        return Ok(());
    }
    ensure(db)?;
    let current = get(db, agent)?;
    let clearing = (update.provider_instance.is_none() && update.model.as_deref() == Some(""))
        || (update.provider_instance.as_deref() == Some("") && update.model.is_none());
    let (mut next_provider, next_model) = if clearing {
        (String::new(), String::new())
    } else {
        (
            update
                .provider_instance
                .clone()
                .unwrap_or(current.provider_instance),
            update.model.clone().unwrap_or(current.model),
        )
    };
    if !next_model.is_empty() && next_provider.is_empty() {
        next_provider = primary_provider.to_owned();
    }
    if next_provider.is_empty() && next_model.is_empty() {
        db.execute("DELETE FROM agent_fallback WHERE agent=?", [agent])?;
        return Ok(());
    }
    if next_provider.is_empty() {
        return Err(error(400, "Choose a backup provider instance."));
    }
    if !exists(
        db,
        "SELECT 1 FROM provider_instances WHERE id=?",
        [&next_provider],
    )? {
        return Err(error(400, "Backup provider instance not found."));
    }
    let next_options = update
        .model_options
        .clone()
        .unwrap_or(current.model_options);
    db.execute(
        "INSERT INTO agent_fallback(agent,provider_instance,model,model_options) VALUES(?,?,?,?) ON CONFLICT(agent) DO UPDATE SET provider_instance=excluded.provider_instance,model=excluded.model,model_options=excluded.model_options",
        params![agent, next_provider, next_model, next_options.to_string()],
    )?;
    Ok(())
}

pub(crate) fn active_turn(db: &Connection, turn: &str) -> Result<Option<(String, String)>> {
    if !table(db, "agent_fallback_turns")? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT provider_instance,model FROM agent_fallback_turns WHERE turn=?",
            [turn],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?)
}

pub(crate) fn record_turn(
    db: &Connection,
    turn: &str,
    provider_instance: &str,
    model: &str,
) -> Result<()> {
    ensure(db)?;
    db.execute(
        "INSERT OR REPLACE INTO agent_fallback_turns(turn,provider_instance,model) VALUES(?,?,?)",
        params![turn, provider_instance, model],
    )?;
    Ok(())
}

pub(crate) fn turn_model(db: &Connection, turn: &str) -> Result<Value> {
    if table(db, "agent_fallback_turns")? {
        if let Some(found) = one(
            db,
            "SELECT model FROM agent_fallback_turns WHERE turn=?",
            [turn],
        )? {
            return Ok(found["model"].clone());
        }
    }
    if table(db, "model_fallbacks")? {
        if let Some(found) = one(db, "SELECT model FROM model_fallbacks WHERE turn=?", [turn])? {
            return Ok(found["model"].clone());
        }
    }
    Ok(Value::Null)
}
