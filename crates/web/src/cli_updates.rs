//! Shared types and helpers for CLI engine version checks and updates across
//! `Settings > Updates` and `Settings > Providers`.

use serde::Deserialize;

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliUpdatesEnvelope {
    #[serde(default)]
    pub engines: Vec<CliEngine>,
    #[serde(default)]
    pub checked_at: Option<i64>,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliUpdateReceipt {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub previous_version: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliEngine {
    pub runtime: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub can_update: bool,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub method_label: String,
    #[serde(default)]
    pub running_turns: u64,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub manual_command: Option<String>,
    #[serde(default)]
    pub check_error: Option<String>,
    #[serde(default)]
    pub last_result: Option<CliUpdateReceipt>,
}

pub(crate) fn find<'a>(engines: &'a [CliEngine], kind: &str) -> Option<&'a CliEngine> {
    engines.iter().find(|engine| engine.runtime == kind)
}

pub(crate) fn updatable_count(engines: &[CliEngine]) -> usize {
    engines
        .iter()
        .filter(|engine| {
            engine.installed
                && engine.update_available
                && engine.can_update
                && engine.running_turns == 0
        })
        .count()
}

pub(crate) fn version_badge_text(engine: &CliEngine) -> Option<String> {
    engine.update_available.then(|| {
        engine
            .latest_version
            .as_deref()
            .map(|version| format!("Update · v{version}"))
            .unwrap_or_else(|| "Update".into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(runtime: &str, update_available: bool, can_update: bool, running: u64) -> CliEngine {
        CliEngine {
            runtime: runtime.into(),
            installed: true,
            installed_version: Some("0.177.3".into()),
            latest_version: Some("0.179.0".into()),
            update_available,
            can_update,
            running_turns: running,
            ..CliEngine::default()
        }
    }

    #[test]
    fn counts_only_idle_updatable_engines() {
        let engines = vec![
            sample("codex", true, true, 0),
            sample("claude", true, false, 0),
            sample("pi", true, true, 2),
            sample("antigravity", false, true, 0),
        ];
        assert_eq!(updatable_count(&engines), 1);
        assert_eq!(
            find(&engines, "codex")
                .and_then(version_badge_text)
                .as_deref(),
            Some("Update · v0.179.0")
        );
        assert_eq!(
            find(&engines, "antigravity").and_then(version_badge_text),
            None
        );
    }
}
