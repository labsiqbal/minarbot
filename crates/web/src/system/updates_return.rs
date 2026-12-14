//! Going back to the release the last update replaced.

#[cfg(feature = "workspace")]
use super::{api, uuid};
#[cfg(feature = "workspace")]
use crate::system::kit::{ask, Button, Confirm};
use leptos::prelude::*;
use serde::Deserialize;
#[cfg(feature = "workspace")]
use serde_json::json;

/// The launcher's record of the last time Minarbot went back.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Return {
    id: String,
    status: String,
    version: String,
    #[serde(default)]
    started: String,
    #[serde(default)]
    automatic: bool,
    reason: Option<String>,
    failure: Option<String>,
    data: Option<String>,
    set_aside: Option<String>,
}

impl Return {
    /// Whether this return happened after the update that started at `started`.
    pub(super) fn after(&self, started: Option<&str>) -> bool {
        started.is_none_or(|started| self.started.as_str() >= started)
    }

    /// Tone, title and lines that tell the owner what happened.
    pub(super) fn summary(&self) -> (&'static str, String, Vec<String>) {
        let version = &self.version;
        match self.status.as_str() {
            "returning" => ("info", format!("Going back to Minarbot {version}"), vec![]),
            "failed" => (
                "warn",
                format!("Could not go back to Minarbot {version}"),
                self.failure.iter().cloned().collect(),
            ),
            _ => {
                let restored = self.data.as_deref() == Some("restored");
                let mut lines: Vec<String> = self
                    .reason
                    .iter()
                    .filter(|_| self.automatic)
                    .cloned()
                    .collect();
                lines.push(match (restored, &self.set_aside) {
                    (true, Some(path)) => format!(
                        "Data from before the update was restored. The newer data is kept in {path}."
                    ),
                    (true, None) => "Data from before the update was restored.".into(),
                    (false, _) => "Data was kept as it was.".into(),
                });
                (
                    if restored { "warn" } else { "info" },
                    format!("Back on Minarbot {version}"),
                    lines,
                )
            }
        }
    }
}

/// Clears `pending` once the launcher reports how the requested return ended.
pub(super) fn settle(pending: RwSignal<Option<String>>, last: Option<&Return>) {
    let finished = last.is_some_and(|last| {
        last.status != "returning" && pending.with_untracked(|id| id.as_ref() == Some(&last.id))
    });
    if finished {
        pending.set(None);
    }
}

/// "Go back" for the previous release: confirms once, then asks the launcher.
#[cfg(feature = "workspace")]
pub(super) fn go_back(
    version: String,
    disabled: Signal<bool>,
    issue: RwSignal<String>,
    pending: RwSignal<Option<String>>,
) -> impl IntoView {
    let confirm = use_context::<Confirm>();
    let busy = Signal::derive(move || pending.with(Option::is_some));
    let ask_back = move || {
        let request = match uuid() {
            Ok(id) => id,
            Err(error) => return issue.set(error),
        };
        ask(
            confirm,
            format!("Go back to Minarbot {version}?"),
            "Minarbot restarts on this version. Running turns are interrupted and can resume after the restart.",
            "Go back",
            false,
            move || {
                let request = request.clone();
                issue.set(String::new());
                pending.set(Some(request.clone()));
                leptos::task::spawn_local(async move {
                    let sent: Result<serde_json::Value, String> =
                        api::post("/api/updates/return", &json!({"id": request})).await;
                    if let Err(error) = sent {
                        pending.set(None);
                        issue.set(error);
                    }
                });
            },
        );
    };
    view! { <Button label=Signal::derive(|| "Go back".to_owned()) size="sm" disabled busy on_click=ask_back /> }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(value: serde_json::Value) -> Result<Return, String> {
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    #[test]
    fn summary_says_which_data_the_owner_is_on() -> Result<(), String> {
        let kept = record(json!({"id": "a", "status": "done", "version": "1.0.0",
            "started": "2026-12-14T10:00:00Z", "automatic": true, "data": "kept",
            "reason": "Minarbot 1.1.0 stopped 3 seconds after the update: panic"}))?;
        let (tone, title, lines) = kept.summary();
        assert_eq!((tone, title.as_str()), ("info", "Back on Minarbot 1.0.0"));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("stopped 3 seconds"));
        let restored = record(json!({"id": "b", "status": "done", "version": "1.0.0",
            "data": "restored", "setAside": "/data/.updates/x-newer.sqlite"}))?;
        let (tone, _, lines) = restored.summary();
        assert_eq!(tone, "warn");
        assert!(lines[0].ends_with("kept in /data/.updates/x-newer.sqlite."));
        let failed = record(json!({"id": "c", "status": "failed", "version": "1.0.0",
            "failure": "Minarbot 1.0.0 did not start: port in use"}))?;
        assert_eq!(failed.summary().1, "Could not go back to Minarbot 1.0.0");
        assert!(kept.after(Some("2026-12-14T09:00:00Z")));
        assert!(!kept.after(Some("2026-12-14T11:00:00Z")));
        Ok(())
    }
}
