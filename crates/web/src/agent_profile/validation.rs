use super::*;
use journal::{bounded, command_id};

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Model {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub options: Vec<ModelOption>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelOption {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub values: Vec<String>,
}

pub(super) fn option_label(id: &str) -> String {
    match id {
        "reasoningEffort" => "Reasoning effort".into(),
        "thinking" => "Thinking level".into(),
        "serviceTier" => "Service tier".into(),
        "fastMode" => "Fast mode".into(),
        _ => id
            .chars()
            .enumerate()
            .fold(String::new(), |mut label, (index, ch)| {
                if index > 0 && ch.is_uppercase() {
                    label.push(' ');
                }
                if index == 0 {
                    label.extend(ch.to_uppercase());
                } else {
                    label.extend(ch.to_lowercase());
                }
                label
            }),
    }
}

pub(super) fn value_label(value: &str) -> String {
    match value {
        "xhigh" | "xHigh" => "Max".into(),
        _ => option_label(value),
    }
}

/// No Parallel chats limit, shown as an empty field.
pub(super) const NO_THREAD_LIMIT: u64 = 0;
pub(super) const MAX_THREAD_LIMIT: u64 = 32;

/// What the Parallel chats field shows for a saved limit.
pub(super) fn thread_limit_text(limit: u64) -> String {
    if limit == NO_THREAD_LIMIT {
        String::new()
    } else {
        limit.to_string()
    }
}

/// The limit the Parallel chats field asks for; empty is no limit.
pub(super) fn thread_limit(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(NO_THREAD_LIMIT);
    }
    text.parse()
        .ok()
        .filter(|limit| (1..=MAX_THREAD_LIMIT).contains(limit))
}

pub(super) fn valid_thread_limit(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|limit| limit <= MAX_THREAD_LIMIT)
}
pub(super) const DEFAULT_TOOL_BUDGET: u64 = 90;
pub(super) const DEFAULT_SWARM_MAX_PARALLEL: u64 = 6;
pub(super) const MIN_SWARM_MAX_PARALLEL: u64 = 1;
pub(super) const MAX_SWARM_MAX_PARALLEL: u64 = 20;

pub(super) const BACKUP_FIELDS: &[&str] = &[
    "backupProviderInstance",
    "backupModel",
    "backupModelOptions",
];

pub(super) const SWARM_FIELDS: &[&str] = &[
    "swarmEnabled",
    "swarmProviderInstance",
    "swarmModel",
    "swarmModelOptions",
    "swarmMaxParallel",
];

pub(super) const CREATION_FIELDS: &[&str] = &[
    "id",
    "name",
    "role",
    "model",
    "instructions",
    "threadLimit",
    "toolBudget",
    "providerInstance",
    "modelOptions",
    "backupProviderInstance",
    "backupModel",
    "backupModelOptions",
    "isolationMode",
    "hostShell",
    "setup",
    "swarmEnabled",
    "swarmProviderInstance",
    "swarmModel",
    "swarmModelOptions",
    "swarmMaxParallel",
];

pub(super) fn valid_swarm_max_parallel(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|n| (MIN_SWARM_MAX_PARALLEL..=MAX_SWARM_MAX_PARALLEL).contains(&n))
}

pub(super) fn valid_swarm_model_options(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() <= 32
            && map.iter().all(|(key, val)| {
                !key.is_empty()
                    && key.encode_utf16().count() <= 64
                    && (val.is_boolean() || val.is_number() || bounded(val, 64, false))
            })
    })
}

pub(super) fn valid_swarm_fields(value: &Value) -> bool {
    let enabled = match value.get("swarmEnabled") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return false,
    };
    let provider_ok = value
        .get("swarmProviderInstance")
        .is_none_or(|instance| bounded(instance, 64, false));
    let model_ok = value
        .get("swarmModel")
        .is_none_or(|model| bounded(model, 160, false));
    let options_ok = value
        .get("swarmModelOptions")
        .is_none_or(valid_swarm_model_options);
    let max_parallel_ok = value
        .get("swarmMaxParallel")
        .is_none_or(valid_swarm_max_parallel);
    if !(provider_ok && model_ok && options_ok && max_parallel_ok) {
        return false;
    }
    if enabled {
        let primary_provider = value["providerInstance"]
            .as_str()
            .unwrap_or_default()
            .trim();
        let swarm_provider = value["swarmProviderInstance"]
            .as_str()
            .unwrap_or_default()
            .trim();
        let swarm_model = value["swarmModel"].as_str().unwrap_or_default().trim();
        if !swarm_provider.is_empty()
            && swarm_provider != primary_provider
            && swarm_model.is_empty()
        {
            return false;
        }
    }
    true
}

pub(super) fn valid_backup_fields(value: &Value) -> bool {
    value
        .get("backupProviderInstance")
        .is_none_or(|instance| bounded(instance, 64, false))
        && value
            .get("backupModel")
            .is_none_or(|model| bounded(model, 160, false))
        && value
            .get("backupModelOptions")
            .is_none_or(valid_swarm_model_options)
}

pub(super) fn valid_base(value: &Value) -> bool {
    valid_base_with(value, true)
}

fn valid_base_with(value: &Value, require_instructions: bool) -> bool {
    bounded(&value["name"], 80, true)
        && bounded(&value["model"], 160, true)
        && bounded(&value["instructions"], 8000, require_instructions)
        && value.get("role").is_none_or(|role| {
            bounded(role, 60, false)
                && role.as_str().is_some_and(|text| {
                    !text
                        .chars()
                        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
                })
        })
        && value
            .get("providerInstance")
            .is_none_or(|instance| bounded(instance, 64, false))
        && value
            .get("modelOptions")
            .is_none_or(|options| options.is_object())
        && value
            .get("isolationMode")
            .is_none_or(|mode| matches!(mode.as_str(), Some("personal" | "sandboxed")))
        && value.get("hostShell").is_none_or(Value::is_boolean)
        && valid_thread_limit(&value["threadLimit"])
        && value.get("toolBudget").is_none_or(|value| {
            value
                .as_u64()
                .is_some_and(|value| (10..=200).contains(&value))
        })
        && valid_backup_fields(value)
        && valid_swarm_fields(value)
}

pub(super) fn valid_creation(value: &Value) -> bool {
    let mut allowed = CREATION_FIELDS.to_vec();
    allowed.push("environmentId");
    fields(value, &allowed)
        && valid_base(value)
        && value.get("environmentId").map_or_else(
            || value.get("setup").is_none_or(Value::is_boolean),
            |machine| {
                command_id(machine)
                    && value.get("setup").is_none()
                    && BACKUP_FIELDS.iter().all(|key| value.get(*key).is_none())
                    && SWARM_FIELDS.iter().all(|key| value.get(*key).is_none())
                    && bounded(&value["providerInstance"], 64, true)
            },
        )
}

pub(super) fn valid_edit(value: &Value) -> bool {
    valid_edit_with(value, true)
}

pub(super) fn valid_edit_builtin(value: &Value) -> bool {
    valid_edit_with(value, false)
}

fn valid_edit_with(value: &Value, require_instructions: bool) -> bool {
    let mut allowed = CREATION_FIELDS.to_vec();
    allowed.extend([
        "revision",
        "webAccess",
        "libraryDocsAccess",
        "learnFromConversations",
        "memoryModel",
        "goalJudgeModel",
    ]);
    let pilot_change = fields(
        value,
        &["id", "revision", "name", "role", "model", "instructions"],
    ) && bounded(&value["name"], 80, true)
        && bounded(&value["role"], 80, false)
        && bounded(&value["model"], 160, true)
        && bounded(&value["instructions"], 8000, require_instructions);
    revision(&value["revision"], 1)
        && (pilot_change
            || (fields(value, &allowed)
                && valid_base_with(value, require_instructions)
                && value.get("libraryDocsAccess").is_none_or(Value::is_boolean)
                && ["webAccess", "learnFromConversations"]
                    .iter()
                    .all(|key| value[*key].is_boolean())
                && ["memoryModel", "goalJudgeModel"].iter().all(|key| {
                    value
                        .get(*key)
                        .is_none_or(|value| bounded(value, 160, false))
                })
                && value.get("setup").is_none()))
}

const AGENT_NAMES: &[&str] = &[
    "Nova", "Atlas", "Lyra", "Orion", "Vega", "Milo", "Sora", "Koda", "Nora", "Echo", "Cyrus",
    "Cleo", "Juno", "Zane", "Luma", "Arlo", "Mira", "Theo", "Rhea", "Ezra", "Kira", "Finn", "Iris",
    "Sage",
];

pub(super) fn random_agent_name(existing: &[String]) -> String {
    let available: Vec<&str> = AGENT_NAMES
        .iter()
        .copied()
        .filter(|candidate| {
            !existing
                .iter()
                .any(|used| used.trim().eq_ignore_ascii_case(candidate))
        })
        .collect();
    let pool = if available.is_empty() {
        AGENT_NAMES
    } else {
        available.as_slice()
    };
    #[cfg(target_arch = "wasm32")]
    let index = (js_sys::Math::random() * pool.len() as f64).floor() as usize;
    #[cfg(not(target_arch = "wasm32"))]
    let index = 0;
    pool.get(index)
        .or_else(|| pool.first())
        .copied()
        .unwrap_or("Nova")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::swarm_fields::has_effort_option;
    use super::*;

    fn base_create_payload() -> Value {
        json!({
            "id": "00000000-0000-4000-8000-000000000001",
            "name": "Kira",
            "role": "Frontend Builder",
            "model": "claude-sonnet-4-5",
            "instructions": "Build clean interfaces.",
            "threadLimit": 2,
            "toolBudget": 90,
            "providerInstance": "claude-main",
            "modelOptions": {},
            "swarmEnabled": true,
            "swarmProviderInstance": "",
            "swarmModel": "",
            "swarmModelOptions": {"effort": "high"},
            "swarmMaxParallel": 6
        })
    }

    fn base_edit_payload() -> Value {
        let mut value = base_create_payload();
        value["revision"] = json!(2);
        value["webAccess"] = json!(true);
        value["learnFromConversations"] = json!(true);
        value["isolationMode"] = json!("personal");
        value["memoryModel"] = json!("");
        value
    }

    #[test]
    fn parallel_chats_are_a_number_or_empty_for_no_limit() {
        for (text, limit) in [
            ("", Some(0)),
            (" ", Some(0)),
            ("1", Some(1)),
            ("32", Some(32)),
        ] {
            assert_eq!(thread_limit(text), limit, "{text:?}");
        }
        for text in ["0", "33", "-1", "1.5", "many"] {
            assert_eq!(thread_limit(text), None, "{text:?}");
        }
        assert_eq!(thread_limit_text(0), "");
        assert_eq!(thread_limit_text(5), "5");
        for (limit, valid) in [
            (json!(0), true),
            (json!(32), true),
            (json!(33), false),
            (Value::Null, false),
        ] {
            let mut create = base_create_payload();
            create["threadLimit"] = limit;
            assert_eq!(valid_creation(&create), valid, "{create}");
        }
    }

    #[test]
    fn swarm_max_parallel_bounds_in_create_and_edit() -> Result<(), String> {
        for valid in [1u64, 6, 20] {
            let mut create = base_create_payload();
            create["swarmMaxParallel"] = json!(valid);
            if !valid_creation(&create) {
                return Err(format!(
                    "expected creation valid for swarmMaxParallel={valid}"
                ));
            }
            let mut edit = base_edit_payload();
            edit["swarmMaxParallel"] = json!(valid);
            if !valid_edit(&edit) {
                return Err(format!("expected edit valid for swarmMaxParallel={valid}"));
            }
        }
        for invalid in [json!(0), json!(21), json!(-1), json!("6")] {
            let mut create = base_create_payload();
            create["swarmMaxParallel"] = invalid.clone();
            if valid_creation(&create) {
                return Err(format!(
                    "expected creation rejected for swarmMaxParallel={invalid}"
                ));
            }
            let mut edit = base_edit_payload();
            edit["swarmMaxParallel"] = invalid.clone();
            if valid_edit(&edit) {
                return Err(format!(
                    "expected edit rejected for swarmMaxParallel={invalid}"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn swarm_enabled_and_provider_model_contract() -> Result<(), String> {
        let mut same_provider = base_create_payload();
        same_provider["swarmProviderInstance"] = json!("claude-main");
        same_provider["swarmModel"] = json!("");
        if !valid_creation(&same_provider) {
            return Err("same provider with empty swarmModel should be valid".into());
        }

        let mut cross_provider_missing_model = base_create_payload();
        cross_provider_missing_model["swarmProviderInstance"] = json!("codex-main");
        cross_provider_missing_model["swarmModel"] = json!("");
        if valid_creation(&cross_provider_missing_model) {
            return Err("different swarm provider without swarmModel should be rejected".into());
        }

        let mut cross_provider_with_model = cross_provider_missing_model.clone();
        cross_provider_with_model["swarmModel"] = json!("gpt-5.3-codex");
        if !valid_creation(&cross_provider_with_model) {
            return Err("different swarm provider with explicit swarmModel should be valid".into());
        }

        let mut disabled_cross_provider = cross_provider_missing_model;
        disabled_cross_provider["swarmEnabled"] = json!(false);
        if !valid_creation(&disabled_cross_provider) {
            return Err("disabled swarm should not require swarmModel".into());
        }

        let mut invalid_flag = base_create_payload();
        invalid_flag["swarmEnabled"] = json!("yes");
        if valid_creation(&invalid_flag) {
            return Err("non-boolean swarmEnabled should be rejected".into());
        }
        Ok(())
    }

    #[test]
    fn swarm_model_options_validation() -> Result<(), String> {
        for valid in [
            json!({}),
            json!({"effort": "medium"}),
            json!({"reasoningEffort": "xhigh", "fastMode": true}),
        ] {
            let mut payload = base_edit_payload();
            payload["swarmModelOptions"] = valid.clone();
            if !valid_edit(&payload) {
                return Err(format!("expected valid swarmModelOptions={valid}"));
            }
        }
        for invalid in [
            json!(["high"]),
            json!("high"),
            json!({"": "high"}),
            json!({"nested": {"effort": "high"}}),
            json!({"effort": "x".repeat(65)}),
        ] {
            let mut payload = base_edit_payload();
            payload["swarmModelOptions"] = invalid.clone();
            if valid_edit(&payload) {
                return Err(format!("expected rejected swarmModelOptions={invalid}"));
            }
        }
        Ok(())
    }

    #[test]
    fn profile_deserializes_swarm_fields_and_defaults() -> Result<(), String> {
        let enabled_json = json!({
            "model": "claude-sonnet-4-5",
            "providerInstance": "claude-main",
            "swarmEnabled": true,
            "swarmProviderInstance": "codex-main",
            "swarmModel": "gpt-5.3-codex",
            "swarmModelOptions": {"reasoningEffort": "high"},
            "swarmMaxParallel": 20
        });
        let profile: Profile =
            serde_json::from_value(enabled_json).map_err(|err| err.to_string())?;
        if !profile.swarm_enabled
            || profile.swarm_provider_instance != "codex-main"
            || profile.swarm_model != "gpt-5.3-codex"
            || profile.swarm_model_options["reasoningEffort"].as_str() != Some("high")
            || profile.swarm_max_parallel != Some(20)
        {
            return Err("parsed enabled swarm profile fields did not match".into());
        }

        let nullable_json = json!({
            "swarmEnabled": 1,
            "swarmProviderInstance": null,
            "swarmModel": null
        });
        let fallback: Profile =
            serde_json::from_value(nullable_json).map_err(|err| err.to_string())?;
        if !fallback.swarm_enabled
            || !fallback.swarm_provider_instance.is_empty()
            || !fallback.swarm_model.is_empty()
            || fallback.swarm_max_parallel.is_some()
        {
            return Err("parsed nullable/int swarm profile fields did not match".into());
        }
        Ok(())
    }

    #[test]
    fn effort_labels_and_detection() -> Result<(), String> {
        if value_label("xhigh") != "Max" {
            return Err(format!("expected Max, got {}", value_label("xhigh")));
        }
        if option_label("thinking") != "Thinking level" {
            return Err(format!(
                "expected Thinking level, got {}",
                option_label("thinking")
            ));
        }
        let with_reasoning = vec![ModelOption {
            id: "reasoningEffort".into(),
            kind: "enum".into(),
            values: vec!["low".into(), "high".into()],
        }];
        let with_thinking = vec![ModelOption {
            id: "thinking".into(),
            kind: "enum".into(),
            values: vec!["low".into(), "high".into()],
        }];
        let without_effort = vec![ModelOption {
            id: "fastMode".into(),
            kind: "boolean".into(),
            values: Vec::new(),
        }];
        if !has_effort_option(&with_reasoning) {
            return Err("expected reasoningEffort to count as an effort option".into());
        }
        if !has_effort_option(&with_thinking) {
            return Err("expected thinking to count as an effort option".into());
        }
        if has_effort_option(&without_effort) {
            return Err("expected fastMode alone not to count as an effort option".into());
        }
        Ok(())
    }

    #[test]
    fn backup_fields_validation_and_deserialization() -> Result<(), String> {
        let mut create = base_create_payload();
        create["backupProviderInstance"] = json!("codex-main");
        create["backupModel"] = json!("gpt-5.3-codex");
        create["backupModelOptions"] = json!({"effort": "high"});
        if !valid_creation(&create) {
            return Err("expected creation valid with backup fields".into());
        }
        let mut edit = base_edit_payload();
        edit["backupProviderInstance"] = json!("");
        edit["backupModel"] = json!("");
        edit["backupModelOptions"] = json!({});
        if !valid_edit(&edit) {
            return Err("expected edit valid when clearing backup fields".into());
        }
        let mut bad = base_edit_payload();
        bad["backupModelOptions"] = json!(["invalid"]);
        if valid_edit(&bad) {
            return Err("expected array backupModelOptions to be rejected".into());
        }
        let parsed: Profile = serde_json::from_value(json!({
            "backupProviderInstance": null,
            "backupModel": "fallback-1",
            "backup_model": "fallback-1",
            "backupModelOptions": {"reasoningEffort": "medium"}
        }))
        .map_err(|err| err.to_string())?;
        if !parsed.backup_provider_instance.is_empty()
            || parsed.backup_model != "fallback-1"
            || parsed.backup_model_options["reasoningEffort"].as_str() != Some("medium")
        {
            return Err("parsed backup profile fields did not match".into());
        }
        let dir: crate::shell::Directory = serde_json::from_value(json!({
            "agents": [{
                "id": "a1",
                "name": "Agent 1",
                "backupProviderInstance": "",
                "backupModel": "",
                "backup_model": "",
                "backupModelOptions": {}
            }],
            "guide": null,
            "configured": true
        }))
        .map_err(|err| err.to_string())?;
        if dir.agents.len() != 1 || dir.agents[0].id != "a1" {
            return Err(
                "expected Directory to deserialize with both backupModel and backup_model".into(),
            );
        }
        let mut builtin_empty = base_edit_payload();
        builtin_empty["name"] = json!("Vulp");
        builtin_empty["instructions"] = json!("");
        if valid_edit(&builtin_empty) || !valid_edit_builtin(&builtin_empty) {
            return Err("builtin edit must allow empty custom instructions".into());
        }
        builtin_empty["instructions"] = json!("Be concise and route to Kira.");
        if !valid_edit_builtin(&builtin_empty) {
            return Err("builtin edit must allow custom instructions".into());
        }
        Ok(())
    }
}
