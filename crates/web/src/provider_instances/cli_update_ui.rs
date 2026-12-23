//! Compact CLI update banner shown inside a CLI provider's Status section on
//! `Settings > Providers`.

use crate::{
    api,
    cli_updates::{CliEngine, CliUpdatesEnvelope},
    connection_ui::{Button, UiAction},
};
use leptos::{prelude::*, task::spawn_local};
use serde_json::json;

#[component]
pub(super) fn ProviderCliUpdateCard(
    engine: CliEngine,
    path: StoredValue<String>,
    reload: UiAction,
    error: RwSignal<String>,
    saved: RwSignal<String>,
    busy: RwSignal<bool>,
) -> impl IntoView {
    let runtime = engine.runtime.clone();
    let label = engine.label.clone();
    let current = engine
        .installed_version
        .clone()
        .unwrap_or_else(|| "unknown".into());
    let latest = engine.latest_version.clone();
    let can_update = engine.can_update;
    let update_available = engine.update_available;
    let running = engine.running_turns;
    let manual = engine.manual_command.clone().filter(|_| !can_update);

    let title = if update_available {
        match &latest {
            Some(lat) => format!("Update available: v{current} → v{lat}"),
            None => format!("Update available for {label}"),
        }
    } else if !can_update {
        format!("CLI v{current} · {}", engine.method_label)
    } else if let Some(last) = &engine.last_result {
        if last.status == "failed" {
            format!("Last CLI update failed · v{current}")
        } else {
            format!("CLI v{current} · Up to date")
        }
    } else if latest.is_some() {
        format!("CLI v{current} · Up to date")
    } else {
        format!("CLI v{current} · {}", engine.method_label)
    };

    let detail_note = if running > 0 && update_available {
        Some(format!(
            "Wait for {running} running {} to finish before updating.",
            if running == 1 { "turn" } else { "turns" }
        ))
    } else if let Some(reason) = engine.reason.clone() {
        Some(reason)
    } else if let Some(last) = &engine.last_result {
        last.message.clone()
    } else {
        engine.check_error.clone()
    };

    let show_button = update_available && can_update;
    let apply_click = UiAction::new(move |()| {
        if busy.get_untracked() || running > 0 {
            return;
        }
        busy.set(true);
        error.set(String::new());
        let rt = runtime.clone();
        let url = format!("{}/cli-updates/apply", path.get_value());
        spawn_local(async move {
            let result = api::command::<CliUpdatesEnvelope>(&url, json!({ "runtime": rt })).await;
            if busy.is_disposed() {
                return;
            }
            match result {
                Ok(_) => {
                    saved.set("CLI updated".into());
                    reload.run(());
                }
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    });

    view! {
        <div class="provider-cli-update" class:has-update=update_available>
            <div class="provider-cli-update__text">
                <strong>{title}</strong>
                {detail_note.map(|note| view! { <p>{note}</p> })}
                {manual.map(|cmd| view! { <code class="cli-updates-cmd">{cmd}</code> })}
            </div>
            {show_button.then(|| view! {
                <Button label="Update CLI" variant="primary" size="sm"
                    busy=busy disabled=Signal::derive(move || running > 0)
                    click=apply_click />
            })}
        </div>
    }
}
