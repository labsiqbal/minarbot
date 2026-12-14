//! The model of Minarbot's background calls (memory, summaries, routing and
//! goal checks) when the owner chose none: the smallest model the provider
//! instance offers, from the model list Minarbot reads from the engine. An
//! instance whose list names no small model keeps the agent's own model.

use crate::{data::one, web::Failure, AppState};
use std::collections::HashMap;

/// Words that mark a small model in an engine's model IDs, smallest first.
const SMALL: [&str; 7] = ["nano", "mini", "haiku", "luna", "lite", "flash", "small"];

/// What each provider instance revision chose, so the engine's model list is
/// read once per instance revision.
pub type Chosen = HashMap<(String, i64), Option<String>>;

/// The smallest model in `models`, the engine's own order deciding between
/// two of the same size (newest first, in Codex and Claude Code).
pub(crate) fn smallest(models: &[String]) -> Option<String> {
    SMALL.iter().find_map(|word| {
        models
            .iter()
            .find(|id| {
                id.to_ascii_lowercase()
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|part| part == *word)
            })
            .cloned()
    })
}

/// The background model of `instance`: its smallest model, else `fallback`.
pub(crate) async fn choose(state: &AppState, instance: &str, fallback: &str) -> String {
    let revision = {
        let Ok(guard) = state.database.lock().map_err(|_| Failure::storage()) else {
            return fallback.to_owned();
        };
        one(
            &guard.connection,
            "SELECT revision FROM provider_instances WHERE id=?",
            [instance],
        )
        .ok()
        .flatten()
        .and_then(|row| row["revision"].as_i64())
        .unwrap_or(0)
    };
    let key = (instance.to_owned(), revision);
    let cached = state
        .config
        .harness
        .background_models
        .lock()
        .await
        .get(&key)
        .cloned();
    let chosen = match cached {
        Some(chosen) => chosen,
        None => {
            let models = super::model_catalog::models_for_instance(state, instance, true)
                .await
                .ok()
                .and_then(|list| {
                    list["models"].as_array().map(|ids| {
                        ids.iter()
                            .filter_map(|id| id.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default();
            let chosen = smallest(&models);
            state
                .config
                .harness
                .background_models
                .lock()
                .await
                .insert(key, chosen.clone());
            chosen
        }
    };
    chosen.unwrap_or_else(|| fallback.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn the_smallest_listed_model_runs_background_work() {
        // The model lists Codex and Claude Code give on this machine, in order.
        let codex = ids(&[
            "gpt-6.3-astra",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gpt-6-luna",
            "gpt-5.6-luna",
        ]);
        assert_eq!(smallest(&codex).as_deref(), Some("gpt-6-luna"));
        let claude = ids(&[
            "default",
            "opus",
            "fable",
            "sonnet",
            "haiku",
            "claude-haiku-4-5-20251001",
        ]);
        assert_eq!(smallest(&claude).as_deref(), Some("haiku"));
        assert_eq!(
            smallest(&ids(&["gpt-5", "gpt-5-mini", "gpt-5-nano"])).as_deref(),
            Some("gpt-5-nano")
        );
        // A word inside another word does not count.
        assert_eq!(smallest(&ids(&["gemini-4-neon", "fixture"])), None);
    }
}
