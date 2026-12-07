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
    option_label(value)
}

pub(super) const DEFAULT_THREAD_LIMIT: u64 = 2;
pub(super) const DEFAULT_TOOL_BUDGET: u64 = 90;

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
    "isolationMode",
    "setup",
];

pub(super) fn valid_base(value: &Value) -> bool {
    bounded(&value["name"], 80, true)
        && bounded(&value["model"], 160, true)
        && bounded(&value["instructions"], 8000, true)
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
        && value["threadLimit"]
            .as_u64()
            .is_some_and(|value| (1..=32).contains(&value))
        && value.get("toolBudget").is_none_or(|value| {
            value
                .as_u64()
                .is_some_and(|value| (10..=200).contains(&value))
        })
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
                    && bounded(&value["providerInstance"], 64, true)
            },
        )
}

pub(super) fn valid_edit(value: &Value) -> bool {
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
        && bounded(&value["instructions"], 8000, true);
    revision(&value["revision"], 1)
        && (pilot_change
            || (fields(value, &allowed)
                && valid_base(value)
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
