//! Per-agent subagent swarm configuration storage and validation.

use crate::data::*;
use rusqlite::{params, OptionalExtension};

pub const DEFAULT_MAX_PARALLEL: u64 = 6;
pub const MIN_MAX_PARALLEL: u64 = 1;
pub const MAX_MAX_PARALLEL: u64 = 20;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS agent_swarm_configs(
    agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)),
    provider_instance TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    model_options TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(model_options)),
    max_parallel INTEGER NOT NULL DEFAULT 6 CHECK(max_parallel BETWEEN 1 AND 20)
) STRICT;
"#;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Config {
    pub(crate) enabled: bool,
    pub(crate) provider_instance: String,
    pub(crate) model: String,
    pub(crate) model_options: Value,
    pub(crate) max_parallel: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            provider_instance: String::new(),
            model: String::new(),
            model_options: json!({}),
            max_parallel: DEFAULT_MAX_PARALLEL,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Update {
    pub(crate) enabled: Option<bool>,
    pub(crate) provider_instance: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) model_options: Option<Value>,
    pub(crate) max_parallel: Option<u64>,
}

impl Update {
    pub(crate) fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.provider_instance.is_none()
            && self.model.is_none()
            && self.model_options.is_none()
            && self.max_parallel.is_none()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    pub(crate) provider_instance: String,
    pub(crate) runtime: String,
    pub(crate) model: String,
    pub(crate) model_options: Value,
    pub(crate) effort: String,
    pub(crate) max_parallel: usize,
}

pub(crate) fn initialize(db: &Connection) -> crate::db::Result<()> {
    db.execute_batch(SCHEMA)?;
    Ok(())
}

pub(crate) fn valid_provider_instance_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

pub(crate) fn parse_provider_instance<'a>(
    v: &'a Value,
    key: &str,
    allow_empty: bool,
    message: &str,
) -> Result<Option<&'a str>> {
    v.get(key)
        .map(|value| {
            value
                .as_str()
                .filter(|s| (allow_empty && s.is_empty()) || valid_provider_instance_id(s))
                .ok_or_else(|| error(400, message))
        })
        .transpose()
}

pub(crate) fn parse_model_options(v: &Value, key: &str, message: &str) -> Result<Option<String>> {
    v.get(key)
        .map(|value| {
            if !value.is_object() || value.to_string().len() > 64 * 1024 {
                return Err(error(400, message));
            }
            Ok(value.to_string())
        })
        .transpose()
}

pub(crate) fn parse_update(db: &Connection, v: &Value) -> Result<Update> {
    let enabled = v
        .get("swarmEnabled")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| error(400, "Swarm enabled must be a boolean."))
        })
        .transpose()?;
    let provider_instance = parse_provider_instance(
        v,
        "swarmProviderInstance",
        true,
        "Invalid swarm provider instance.",
    )?
    .map(str::to_owned);
    if let Some(instance) = provider_instance.as_deref().filter(|s| !s.is_empty()) {
        if !exists(
            db,
            "SELECT 1 FROM provider_instances WHERE id=?",
            [instance],
        )? {
            return Err(error(400, "Swarm provider instance not found."));
        }
    }
    let model = v
        .get("swarmModel")
        .map(|value| {
            value
                .as_str()
                .filter(|s| {
                    s.encode_utf16().count() <= 160
                        && !s
                            .chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                })
                .map(|s| s.trim().to_owned())
                .ok_or_else(|| error(400, "Invalid swarm model."))
        })
        .transpose()?;
    let model_options = parse_model_options(
        v,
        "swarmModelOptions",
        "Swarm model options must be a JSON object.",
    )?
    .map(|raw| serde_json::from_str::<Value>(&raw).map_err(|_| Failure::storage()))
    .transpose()?;
    let max_parallel = v
        .get("swarmMaxParallel")
        .map(|value| {
            value
                .as_u64()
                .filter(|n| (MIN_MAX_PARALLEL..=MAX_MAX_PARALLEL).contains(n))
                .ok_or_else(|| error(400, "Swarm max parallel subagents must be 1 to 20."))
        })
        .transpose()?;
    Ok(Update {
        enabled,
        provider_instance,
        model,
        model_options,
        max_parallel,
    })
}

pub(crate) fn copy_request_fields(v: &Value, request: &mut Value) {
    for key in [
        "swarmEnabled",
        "swarmProviderInstance",
        "swarmModel",
        "swarmModelOptions",
        "swarmMaxParallel",
    ] {
        if let Some(value) = v.get(key) {
            request[key] = value.clone();
        }
    }
}

pub(crate) fn get(db: &Connection, agent: &str) -> Result<Config> {
    if !table(db, "agent_swarm_configs")? {
        return Ok(Config::default());
    }
    let row = db
        .query_row(
            "SELECT enabled,provider_instance,model,model_options,max_parallel FROM agent_swarm_configs WHERE agent=?",
            [agent],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((enabled, provider_instance, model, options_raw, max_parallel)) = row else {
        return Ok(Config::default());
    };
    let model_options = serde_json::from_str(&options_raw)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Ok(Config {
        enabled: enabled == 1,
        provider_instance,
        model,
        model_options,
        max_parallel: (max_parallel as u64).clamp(MIN_MAX_PARALLEL, MAX_MAX_PARALLEL),
    })
}

pub(crate) fn is_enabled(db: &Connection, agent: &str) -> Result<bool> {
    Ok(get(db, agent)?.enabled)
}

pub(crate) fn attach(db: &Connection, agent: &mut Value) -> Result<()> {
    let id = string(agent, "id").to_owned();
    let cfg = get(db, &id)?;
    agent["swarmEnabled"] = json!(cfg.enabled);
    agent["swarmProviderInstance"] = json!(cfg.provider_instance);
    agent["swarmModel"] = json!(cfg.model);
    agent["swarmModelOptions"] = cfg.model_options;
    agent["swarmMaxParallel"] = json!(cfg.max_parallel);
    Ok(())
}

pub(crate) fn save_update(db: &Connection, agent: &str, update: &Update) -> Result<()> {
    if update.is_empty() || !table(db, "agent_swarm_configs")? {
        return Ok(());
    }
    let current = get(db, agent)?;
    let enabled = update.enabled.unwrap_or(current.enabled);
    let provider_instance = update
        .provider_instance
        .clone()
        .unwrap_or(current.provider_instance);
    let model = update.model.clone().unwrap_or(current.model);
    let model_options = update
        .model_options
        .clone()
        .unwrap_or(current.model_options);
    let max_parallel = update
        .max_parallel
        .unwrap_or(current.max_parallel)
        .clamp(MIN_MAX_PARALLEL, MAX_MAX_PARALLEL);
    db.execute(
        "INSERT INTO agent_swarm_configs(agent,enabled,provider_instance,model,model_options,max_parallel)
         VALUES(?,?,?,?,?,?)
         ON CONFLICT(agent) DO UPDATE SET
            enabled=excluded.enabled,
            provider_instance=excluded.provider_instance,
            model=excluded.model,
            model_options=excluded.model_options,
            max_parallel=excluded.max_parallel",
        params![
            agent,
            i64::from(enabled),
            provider_instance,
            model,
            model_options.to_string(),
            max_parallel as i64
        ],
    )?;
    Ok(())
}

pub(crate) fn extract_effort(options: &Value) -> String {
    for key in ["effort", "reasoningEffort", "reasoning_effort", "thinking"] {
        if let Some(value) = options.get(key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    String::new()
}

pub(crate) fn resolve_effective(db: &Connection, agent_id: &str) -> Result<Resolved> {
    let profile = agents::read(db, agent_id)?;
    let cfg = get(db, agent_id)?;
    let primary_instance = string(&profile, "provider_instance").to_owned();
    let same_provider =
        cfg.provider_instance.is_empty() || cfg.provider_instance == primary_instance;
    let provider_instance = if cfg.provider_instance.is_empty() {
        primary_instance
    } else {
        cfg.provider_instance
    };
    let runtime = if provider_instance.is_empty() || !table(db, "provider_instances")? {
        String::new()
    } else {
        one(
            db,
            "SELECT kind FROM provider_instances WHERE id=?",
            [provider_instance.as_str()],
        )?
        .map(|row| string(&row, "kind").to_owned())
        .unwrap_or_default()
    };
    let model = if !cfg.model.is_empty() {
        cfg.model
    } else if same_provider {
        string(&profile, "model").to_owned()
    } else {
        String::new()
    };
    let has_custom_opts = cfg
        .model_options
        .as_object()
        .is_some_and(|map| !map.is_empty());
    let model_options = if has_custom_opts {
        cfg.model_options
    } else if same_provider {
        profile["modelOptions"].clone()
    } else {
        json!({})
    };
    let effort = extract_effort(&model_options);
    Ok(Resolved {
        provider_instance,
        runtime,
        model,
        model_options,
        effort,
        max_parallel: cfg.max_parallel.clamp(MIN_MAX_PARALLEL, MAX_MAX_PARALLEL) as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,kind TEXT NOT NULL,display_name TEXT NOT NULL DEFAULT '',enabled INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL,role TEXT NOT NULL DEFAULT '',model TEXT NOT NULL,instructions TEXT NOT NULL,thread_limit INTEGER NOT NULL DEFAULT 2,tool_budget INTEGER NOT NULL DEFAULT 90,provider_instance TEXT NOT NULL DEFAULT '',model_options TEXT NOT NULL DEFAULT '{}',revision INTEGER NOT NULL DEFAULT 1);
             INSERT INTO provider_instances VALUES('claude','claude','Claude Code',1),('codex','codex','Codex',1);
             INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('kira','Kira','claude-sonnet-4-6','Build UI','claude','{\"effort\":\"medium\"}');",
        )?;
        initialize(&db).map_err(|_| Failure::storage())?;
        Ok(db)
    }

    #[test]
    fn validates_max_parallel_bounds_and_persists_config() -> Result<()> {
        let db = setup_db()?;
        assert_eq!(
            parse_update(&db, &json!({"swarmMaxParallel": 0}))
                .err()
                .map(|e| e.status),
            Some(400)
        );
        assert_eq!(
            parse_update(&db, &json!({"swarmMaxParallel": 21}))
                .err()
                .map(|e| e.status),
            Some(400)
        );
        assert_eq!(
            parse_update(&db, &json!({"swarmProviderInstance": "missing"}))
                .err()
                .map(|e| e.status),
            Some(400)
        );
        assert_eq!(
            parse_update(&db, &json!({"swarmModelOptions": "not-an-object"}))
                .err()
                .map(|e| e.status),
            Some(400)
        );

        let update = parse_update(
            &db,
            &json!({
                "swarmEnabled": true,
                "swarmProviderInstance": "codex",
                "swarmModel": "gpt-5.4-mini",
                "swarmModelOptions": {"reasoningEffort": "high"},
                "swarmMaxParallel": 20
            }),
        )?;
        save_update(&db, "kira", &update)?;
        let loaded = get(&db, "kira")?;
        assert!(loaded.enabled);
        assert_eq!(loaded.provider_instance, "codex");
        assert_eq!(loaded.model, "gpt-5.4-mini");
        assert_eq!(loaded.model_options, json!({"reasoningEffort": "high"}));
        assert_eq!(loaded.max_parallel, 20);

        let resolved = resolve_effective(&db, "kira")?;
        assert_eq!(resolved.provider_instance, "codex");
        assert_eq!(resolved.runtime, "codex");
        assert_eq!(resolved.model, "gpt-5.4-mini");
        assert_eq!(resolved.effort, "high");
        assert_eq!(resolved.max_parallel, 20);
        Ok(())
    }

    #[test]
    fn empty_swarm_provider_and_model_fall_back_to_agent_primary() -> Result<()> {
        let db = setup_db()?;
        let update = parse_update(
            &db,
            &json!({
                "swarmEnabled": true,
                "swarmProviderInstance": "",
                "swarmModel": "",
                "swarmMaxParallel": 1
            }),
        )?;
        save_update(&db, "kira", &update)?;
        let resolved = resolve_effective(&db, "kira")?;
        assert_eq!(resolved.provider_instance, "claude");
        assert_eq!(resolved.runtime, "claude");
        assert_eq!(resolved.model, "claude-sonnet-4-6");
        assert_eq!(resolved.effort, "medium");
        assert_eq!(resolved.max_parallel, 1);
        Ok(())
    }
}
