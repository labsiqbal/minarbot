//! Settings > Decision model: an optional small model that answers yes/no
//! and pick-one questions in place of a full model call.

use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const PATH: &str = "/api/settings/decisions";
const PROVIDERS: [(&str, &str); 2] = [("typesafe", "TypeSafe"), ("openrouter", "OpenRouter")];

#[derive(Clone, Deserialize, PartialEq)]
struct Settings {
    enabled: bool,
    memory: bool,
    routing: bool,
    ui: bool,
    provider: String,
    model: String,
    revision: i64,
    keys: BTreeMap<String, bool>,
    active: Option<String>,
    defaults: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Checked {
    provider: String,
    model: String,
    yes: Option<f64>,
    milliseconds: u64,
}

fn label(provider: &str) -> &'static str {
    PROVIDERS
        .iter()
        .find(|(id, _)| *id == provider)
        .map_or("", |(_, label)| label)
}

pub fn panel() -> impl IntoView {
    let ep = crate::settings::endpoint(PATH);
    let providers_url = crate::settings::target_url(
        "/settings/providers",
        &crate::router::settings_return(&crate::router::current()),
        crate::settings::remote_id().as_deref().unwrap_or(""),
    );
    let settings = query::<Settings>(move || ep.get_value());
    let provider = RwSignal::new(String::from("auto"));
    let model = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let model_error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    let editing = RwSignal::new(None::<&'static str>);
    let key = RwSignal::new(String::new());
    Effect::new(move |_| {
        if let Some(data) = settings.data.get() {
            provider.set(data.provider);
            model.set(data.model);
        }
    });
    // Every save sends the whole form, so a switch keeps the saved model.
    let save = move |change: &dyn Fn(&mut Value),
                     done: &'static str,
                     target_error: RwSignal<String>| {
        let Some(data) = settings.data.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        let mut body = json!({
            "revision": data.revision, "enabled": data.enabled, "memory": data.memory,
            "routing": data.routing, "ui": data.ui, "provider": data.provider, "model": data.model,
        });
        change(&mut body);
        busy.set(true);
        error.set(String::new());
        model_error.set(String::new());
        notice.set(String::new());
        spawn_local(async move {
            match api::command::<Settings>(&ep.get_value(), body).await {
                Ok(saved) => {
                    settings.data.try_set(Some(saved));
                    editing.try_set(None);
                    key.try_set(String::new());
                    notice.try_set(done.into());
                }
                Err(message) => {
                    target_error.try_set(message);
                }
            }
            busy.try_set(false);
        });
    };
    let switch = move |name: &'static str| {
        Callback::new(move |on: bool| save(&|body| body[name] = json!(on), "Saved.", error))
    };
    let check = UiAction::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        model_error.set(String::new());
        notice.set(String::new());
        spawn_local(async move {
            match api::command::<Checked>(&format!("{}/check", ep.get_value()), json!({})).await {
                Ok(checked) => {
                    let answer = match checked.yes {
                        Some(p) => format!("answered yes at {:.0}%", p * 100.0),
                        None => "answered without a yes/no".into(),
                    };
                    notice.try_set(format!(
                        "{} {} {answer} in {} ms.",
                        label(&checked.provider),
                        checked.model,
                        checked.milliseconds
                    ));
                }
                Err(message) => {
                    model_error.try_set(message);
                }
            }
            busy.try_set(false);
        });
    });
    let reload = UiAction::new(move |()| {
        error.set(String::new());
        model_error.set(String::new());
        settings.reload.run(());
    });
    let close = UiAction::new(move |()| {
        editing.set(None);
        error.set(String::new());
        key.set(String::new());
    });
    let unavailable = move || busy.get() || settings.busy.get();
    let field = move |name: &'static str| {
        Signal::derive(move || {
            settings.data.with(|data| {
                data.as_ref().is_some_and(|data| match name {
                    "enabled" => data.enabled,
                    "memory" => data.memory,
                    "ui" => data.ui,
                    _ => data.routing,
                })
            })
        })
    };
    let off = move || {
        settings
            .data
            .with(|data| data.as_ref().is_none_or(|data| !data.enabled))
    };
    let placeholder = move || {
        settings.data.with(|data| {
            let data = data.as_ref()?;
            let chosen = provider.with(|provider| {
                if provider == "auto" {
                    data.active.clone().unwrap_or_else(|| "typesafe".into())
                } else {
                    provider.clone()
                }
            });
            data.defaults.get(&chosen).cloned()
        })
    };
    let changed = move || {
        settings.data.with(|data| {
            data.as_ref().is_some_and(|data| {
                provider.with(|value| *value != data.provider)
                    || model.with(|value| value.trim() != data.model)
            })
        })
    };
    view! {
        <div class="k-page bs-root bs-decisions">
            <header class="k-page-head"><div class="k-page-head__text">
                <h1 tabindex="-1">"Decision model"</h1>
                <p>"A small model that answers yes/no and pick-one questions in a fraction of a second, so Minarbot can skip a full model call. Whatever it is unsure of goes the usual way."</p>
            </div><div class="k-page-head__actions">
                <a class="k-btn k-btn--sm k-btn--secondary" href=providers_url>"Background model settings"</a>
            </div></header>
            <ErrorNotice error=settings.error.into() retry=reload label="Reload settings" />
            // A save error shows in the key dialog while it is open.
            <ErrorNotice error=Signal::derive(move || if editing.with(Option::is_some) { String::new() } else { error.get() }) />
            <Show when=move || settings.data.with(Option::is_none) && settings.error.with(String::is_empty)>
                <Loading label="Loading decision model settings…" />
            </Show>
            <Show when=move || settings.data.with(Option::is_some)>
                <Section title="Decisions">
                    <div class="k-card">
                        <Row title="Use the decision model"
                            meta=Box::new(move || view! { {move || settings.data.with(|data| match data.as_ref().and_then(|data| data.active.as_deref()) {
                                Some(active) => format!("Calls {}.", label(active)),
                                None => "Add a TypeSafe or OpenRouter API key first.".into(),
                            })} }.into_any())
                            trailing=Box::new(move || view! {
                                <Switch label="Use the decision model" checked=field("enabled")
                                    disabled=Signal::derive(move || unavailable() || settings.data.with(|data| data.as_ref().is_some_and(|data| data.active.is_none() && !data.enabled)))
                                    change=switch("enabled") />
                            }.into_any()) />
                        <Row title="Skip memory learning on small talk"
                            meta=Box::new(|| "Learning from a message is a full model call; greetings and thanks are skipped.".into_any())
                            trailing=Box::new(move || view! {
                                <Switch label="Skip memory learning on small talk" checked=field("memory")
                                    disabled=Signal::derive(move || unavailable() || off()) change=switch("memory") />
                            }.into_any()) />
                        <Row title="Route room requests"
                            meta=Box::new(|| "Hands a request to the member whose role fits it best.".into_any())
                            trailing=Box::new(move || view! {
                                <Switch label="Route room requests" checked=field("routing")
                                    disabled=Signal::derive(move || unavailable() || off()) change=switch("routing") />
                            }.into_any()) />
                        <Row title="Choose how to reply"
                            meta=Box::new(|| "Suggests a written answer, a visual or a short form for each message.".into_any())
                            trailing=Box::new(move || view! {
                                <Switch label="Choose how to reply" checked=field("ui")
                                    disabled=Signal::derive(move || unavailable() || off()) change=switch("ui") />
                            }.into_any()) />
                    </div>
                </Section>
                <Section title="API keys">
                    <div class="k-card">
                        {PROVIDERS.map(|(id, name)| {
                            let saved = Signal::derive(move || settings.data.with(|data| data.as_ref().is_some_and(|data| data.keys.get(id) == Some(&true))));
                            let open = UiAction::new(move |()| {
                error.set(String::new());
                editing.set(Some(id));
            });
                            view! {
                                <Row title=name meta=Box::new(move || view! { {move || if saved.get() { "Saved in Vault" } else { "Not added" }} }.into_any())
                                    trailing=Box::new(move || view! { {move || {
                                        let action = if saved.get() { "Replace" } else { "Add" };
                                        view! {
                                            <Button label=format!("{action} key") aria=format!("{action} {name} API key") size="sm"
                                                disabled=Signal::derive(unavailable) click=open />
                                        }
                                    }} }.into_any()) />
                            }
                        }).collect_view()}
                    </div>
                </Section>
                <Section title="Model">
                    <form class="k-stack" on:submit=move |event| {
                        event.prevent_default();
                        let (chosen, name) = (provider.get_untracked(), model.get_untracked().trim().to_owned());
                        save(&move |body| { body["provider"] = json!(chosen); body["model"] = json!(name); }, "Model saved.", model_error);
                    }>
                        <ErrorNotice error=model_error.into() />
                        <Field label="Provider" name="decision-provider" hint="Auto uses TypeSafe when both keys are saved.">
                            <Select name="decision-provider" value=provider.into() disabled=Signal::derive(unavailable)
                                options=Signal::stored(vec![("auto".into(), "Auto".into()), ("typesafe".into(), "TypeSafe".into()), ("openrouter".into(), "OpenRouter".into())])
                                change=Callback::new(move |value| { model_error.set(String::new()); provider.set(value); }) />
                        </Field>
                        <Field label="Model" name="decision-model" optional=true>
                            <input class="k-input" id="decision-model" name="model" maxlength="100" autocomplete="off"
                                autocapitalize="none" spellcheck="false" disabled=unavailable
                                placeholder=move || placeholder().unwrap_or_default()
                                prop:value=model on:input=move |event| { model_error.set(String::new()); model.set(event_target_value(&event)); } />
                        </Field>
                        <div class="k-inline">
                            <Button label="Save model" variant="primary" submit=true disabled=Signal::derive(move || unavailable() || !changed()) />
                            <Button label="Check connection" busy=busy click=check
                                disabled=Signal::derive(move || unavailable() || changed() || settings.data.with(|data| data.as_ref().is_none_or(|data| data.active.is_none()))) />
                        </div>
                    </form>
                </Section>
                <span class="settings-fact bs-decisions__status" role="status" hidden=move || notice.with(String::is_empty)>{notice}</span>
            </Show>
            {move || editing.get().map(|id| {
                let submit = move |event: leptos::ev::SubmitEvent| {
                    event.prevent_default();
                    let value = key.get_untracked().trim().to_owned();
                    save(&move |body| body["key"] = json!({"provider": id, "value": value}), "API key saved in Vault.", error);
                };
                view! {
                    <Modal title=format!("{} API key", label(id)) busy=busy close=close
                        description="Kept in Vault and sent only to the provider. Agents cannot read it."
                        footer=Box::new(move || view! {
                            <Button label="Cancel" disabled=busy click=close />
                            <Button label="Save key" variant="primary" busy=busy submit=true form="decision-key-form"
                                disabled=Signal::derive(move || key.with(|key| key.trim().len() < 8)) />
                        }.into_any())>
                        <form id="decision-key-form" class="k-stack" autocomplete="off" on:submit=submit>
                            <ErrorNotice error=error.into() />
                            <Field label="API key" name="decision-key" hint="At least 8 characters">
                                <input class="k-input" id="decision-key" name="key" type="password" required minlength="8" maxlength="512"
                                    autocomplete="new-password" spellcheck="false" readonly=busy
                                    prop:value=key on:input=move |event| key.set(event_target_value(&event)) />
                            </Field>
                        </form>
                    </Modal>
                }
            })}
        </div>
    }
}
