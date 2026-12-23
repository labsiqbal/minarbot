//! `CLI engines` section inside `Settings > Updates`, showing installed and
//! available versions across `This device` and owner-paired (`sameOwner`)
//! machines.

use crate::system::kit::{
    badge, content, icon, icons, skeleton, text, Alert, Button, Card, Row, Section,
};
use crate::{
    api,
    cli_updates::{updatable_count, CliEngine, CliUpdatesEnvelope},
    shell::Machines,
};
use leptos::{prelude::*, task::spawn_local};
use serde_json::json;

const LOCAL_BASE: &str = "/api/provider-instances/cli-updates";

pub(super) fn section() -> impl IntoView {
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    view! {
        <Section title="CLI engines">
            <MachineCliCard title="This device".to_owned() base_path=LOCAL_BASE.to_owned() subtitle="Local CLI harnesses".to_owned() />
            {move || {
                let paired: Vec<_> = machines
                    .map(|signal| {
                        signal.with(|state| {
                            state
                                .as_ref()
                                .and_then(|res| res.as_ref().ok())
                                .into_iter()
                                .flat_map(|list| list.machines.iter().cloned())
                                .filter(|machine| machine.same_owner)
                                .collect::<Vec<_>>()
                        })
                    })
                    .unwrap_or_default();
                paired
                    .into_iter()
                    .map(|machine| {
                        let online = machine.status == "online";
                        if online && machine.agent_access {
                            let base = format!(
                                "/api/machines/{}/forward/provider-instances/cli-updates",
                                machine.id
                            );
                            view! {
                                <MachineCliCard title=machine.name base_path=base subtitle="Paired machine".to_owned() />
                            }
                            .into_any()
                        } else {
                            let reason = if !online {
                                "Machine is offline. CLI updates will return when it reconnects."
                            } else {
                                "Turn on Agent access in Settings → Machines to manage CLI engines remotely."
                            };
                            view! {
                                <div class="cli-updates-machine">
                                    <Card>
                                        <Row leading=icons().monitor title=text(machine.name)
                                            meta=content(move || reason.into_view())
                                            trailing=content(move || badge("neutral", if online { "Access off" } else { "Offline" }).into_any()) />
                                    </Card>
                                </div>
                            }
                            .into_any()
                        }
                    })
                    .collect_view()
            }}
        </Section>
    }
}

#[component]
fn MachineCliCard(title: String, base_path: String, subtitle: String) -> impl IntoView {
    let base = StoredValue::new(base_path);
    let data = RwSignal::new(None::<CliUpdatesEnvelope>);
    let loading = RwSignal::new(true);
    let busy_key = RwSignal::new(None::<String>);
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());

    let fetch = move || {
        loading.set(true);
        error.set(String::new());
        let url = base.get_value();
        spawn_local(async move {
            let result = api::read::<CliUpdatesEnvelope>(&url).await;
            if loading.is_disposed() {
                return;
            }
            match result {
                Ok(envelope) => data.set(Some(envelope)),
                Err(message) => error.set(message),
            }
            loading.set(false);
        });
    };

    let check = move || {
        if busy_key.with_untracked(Option::is_some) {
            return;
        }
        busy_key.set(Some("check".into()));
        error.set(String::new());
        notice.set(String::new());
        let url = format!("{}/check", base.get_value());
        spawn_local(async move {
            let result = api::command::<CliUpdatesEnvelope>(&url, json!({})).await;
            if busy_key.is_disposed() {
                return;
            }
            match result {
                Ok(envelope) => {
                    data.set(Some(envelope));
                    notice.set("Checked for CLI updates.".into());
                }
                Err(message) => error.set(message),
            }
            busy_key.set(None);
        });
    };

    let apply = move |runtime: Option<String>| {
        if busy_key.with_untracked(Option::is_some) {
            return;
        }
        let key = runtime.clone().unwrap_or_else(|| "all".into());
        busy_key.set(Some(key));
        error.set(String::new());
        notice.set(String::new());
        let url = format!("{}/apply", base.get_value());
        let body = match &runtime {
            Some(rt) => json!({ "runtime": rt }),
            None => json!({ "all": true }),
        };
        spawn_local(async move {
            let result = api::command::<CliUpdatesEnvelope>(&url, body).await;
            if busy_key.is_disposed() {
                return;
            }
            match result {
                Ok(envelope) => {
                    data.set(Some(envelope));
                    notice.set(match runtime {
                        Some(rt) => format!("Updated {rt}."),
                        None => "CLI updates finished.".into(),
                    });
                }
                Err(message) => error.set(message),
            }
            busy_key.set(None);
        });
    };

    Effect::new(move |_| fetch());

    let updatable = Signal::derive(move || {
        data.with(|opt| opt.as_ref().map_or(0, |env| updatable_count(&env.engines)))
    });
    let is_busy = Signal::derive(move || busy_key.with(Option::is_some));

    view! {
        <div class="cli-updates-machine">
            <Card>
                <div class="cli-updates-card-head">
                    <div>
                        <strong>{title}</strong>
                        <small>{subtitle}</small>
                    </div>
                    <div class="cli-updates-card-actions">
                        <Show when=move || updatable.get() != 0>
                            <Button label=Signal::derive(move || format!("Update all ({})", updatable.get()))
                                variant="primary" size="sm"
                                busy=Signal::derive(move || busy_key.with(|k| k.as_deref() == Some("all")))
                                disabled=is_busy
                                on_click=move || apply(None) />
                        </Show>
                        <Button label=text("Check for updates") size="sm"
                            busy=Signal::derive(move || busy_key.with(|k| k.as_deref() == Some("check")))
                            disabled=is_busy
                            on_click=check />
                    </div>
                </div>
                <Show when=move || !error.with(String::is_empty)>
                    <Alert tone="error">{error}</Alert>
                </Show>
                <Show when=move || !notice.with(String::is_empty)>
                    <Alert tone="info">{notice}</Alert>
                </Show>
                <Show when=move || !loading.get() || data.with(Option::is_some)
                    fallback=move || skeleton(2, "Checking installed CLI engines...")>
                    {move || {
                        let installed: Vec<CliEngine> = data
                            .get()
                            .map(|env| env.engines.into_iter().filter(|e| e.installed).collect())
                            .unwrap_or_default();
                        if installed.is_empty() {
                            return view! {
                                <Row title=text("No CLI engines detected")
                                    meta=content(|| "Install Codex, Claude Code, Antigravity, Pi, OpenCode, or Qwen Code on this machine.".into_view()) />
                            }
                            .into_any();
                        }
                        installed
                            .into_iter()
                            .map(|engine| {
                                let rt = engine.runtime.clone();
                                let rt_busy = rt.clone();
                                let rt_click = rt.clone();
                                let rt_run_busy = rt.clone();
                                let cur = engine.installed_version.clone().unwrap_or_else(|| "unknown".into());
                                let latest = engine.latest_version.clone();
                                let can_update = engine.can_update;
                                let update_available = engine.update_available;
                                let running = engine.running_turns;
                                let mut meta_parts = vec![engine.method_label.clone()];
                                if running > 0 {
                                    meta_parts.push(format!(
                                        "{running} running {}",
                                        if running == 1 { "turn" } else { "turns" }
                                    ));
                                }
                                if let Some(reason) = &engine.reason {
                                    meta_parts.push(reason.clone());
                                }
                                if let Some(err) = &engine.check_error {
                                    meta_parts.push(err.clone());
                                }
                                if let Some(last) = &engine.last_result {
                                    if let Some(msg) = &last.message {
                                        if last.status == "failed" {
                                            meta_parts.push(format!("Last update failed: {msg}"));
                                        }
                                    }
                                }
                                let meta_text = meta_parts.join(" · ");
                                let manual = engine.manual_command.clone().filter(|_| !can_update);
                                let show_update_btn = can_update && update_available;
                                let show_run_btn = can_update && !update_available && latest.is_none();
                                let disabled_btn = Signal::derive(move || is_busy.get() || running > 0);
                                view! {
                                    <Row leading=icons().download title=text(engine.label)
                                        meta=content(move || view! {
                                            <span>{meta_text.clone()}</span>
                                            {manual.clone().map(|cmd| view! { <code class="cli-updates-cmd">{cmd}</code> })}
                                        }.into_any())
                                        trailing=content(move || view! {
                                            <div class="cli-updates-row-trailing">
                                                {if update_available {
                                                    let lat = latest.clone().unwrap_or_default();
                                                    view! {
                                                        <span class="updates-version">{format!("v{cur}")}{icon(icons().arrow)}<span class="sr-only">"to"</span>{format!("v{lat}")}</span>
                                                        {badge("brand", "Update available")}
                                                    }.into_any()
                                                } else if latest.is_some() {
                                                    view! {
                                                        {badge("neutral", format!("v{cur}"))}
                                                        {badge("success", "Up to date")}
                                                    }.into_any()
                                                } else {
                                                    badge("neutral", format!("v{cur}")).into_any()
                                                }}
                                                {show_update_btn.then(|| view! {
                                                    <Button label=text("Update") variant="primary" size="sm"
                                                        busy=Signal::derive(move || busy_key.with(|k| k.as_deref() == Some(rt_busy.as_str())))
                                                        disabled=disabled_btn
                                                        on_click=move || apply(Some(rt_click.clone())) />
                                                })}
                                                {show_run_btn.then(|| view! {
                                                    <Button label=text("Run updater") size="sm"
                                                        busy=Signal::derive(move || busy_key.with(|k| k.as_deref() == Some(rt_run_busy.as_str())))
                                                        disabled=disabled_btn
                                                        on_click=move || apply(Some(rt.clone())) />
                                                })}
                                            </div>
                                        }.into_any()) />
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                </Show>
            </Card>
        </div>
    }
}
