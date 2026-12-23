use super::{Envelope, Environment, Instance, PATH};
use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const KIND: &str = "openai-compatible";
pub(super) const ENV_BASE_URL: &str = "OPENAI_BASE_URL";
pub(super) const ENV_API_KEY: &str = "OPENAI_API_KEY";
pub(super) const ENV_DEFAULT_MODEL: &str = "OPENAI_DEFAULT_MODEL";

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct BackgroundSettings {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    provider_instance: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    revision: i64,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TestResult {
    #[serde(default)]
    models_count: usize,
    #[serde(default)]
    sample_model: Option<String>,
    #[serde(default)]
    milliseconds: u64,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
struct ModelList {
    #[serde(default)]
    models: Vec<String>,
}

pub(super) fn validate_base_url(value: &str) -> Result<(), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Base URL is required.");
    }
    let valid = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && web_sys::Url::new(trimmed).ok().is_some_and(|url| {
            matches!(url.protocol().as_str(), "http:" | "https:") && !url.host().is_empty()
        });
    if valid {
        Ok(())
    } else {
        Err("Base URL must start with http:// or https://.")
    }
}

pub(super) fn build_initial_environment(
    base_url: &str,
    api_key: &str,
    default_model: &str,
) -> Vec<Value> {
    let mut env = vec![json!({
        "name": ENV_BASE_URL,
        "value": base_url.trim(),
        "secret": false,
    })];
    if !api_key.trim().is_empty() {
        env.push(json!({
            "name": ENV_API_KEY,
            "value": api_key.trim(),
            "secret": true,
        }));
    }
    if !default_model.trim().is_empty() {
        env.push(json!({
            "name": ENV_DEFAULT_MODEL,
            "value": default_model.trim(),
            "secret": false,
        }));
    }
    env
}

fn upsert_env(
    rows: &mut Vec<Environment>,
    next_id: RwSignal<u64>,
    name: &str,
    value: String,
    secret: bool,
) {
    if let Some(existing) = rows.iter_mut().find(|r| r.name == name) {
        existing.value = value;
        existing.secret = secret;
        existing.value_redacted = false;
    } else if !value.is_empty() {
        let id = next_id.get_untracked();
        next_id.set(id + 1);
        rows.push(Environment {
            row_id: id,
            is_redacted_on_server: false,
            name: name.to_owned(),
            value,
            secret,
            value_redacted: false,
        });
    }
}

pub(super) fn test_action(
    provider_id: String,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    saved: RwSignal<String>,
) -> UiAction {
    let path = crate::settings::endpoint(PATH);
    UiAction::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        let id = provider_id.clone();
        spawn_local(async move {
            let result = api::command::<TestResult>(
                &format!("{}/{id}/test", path.get_value()),
                json!({"instanceId": id}),
            )
            .await;
            if busy.is_disposed() {
                return;
            }
            match result {
                Ok(res) => {
                    let sample = res
                        .sample_model
                        .map(|m| format!(" ({m})"))
                        .unwrap_or_default();
                    saved.set(format!(
                        "Connected · {} model(s){} in {} ms",
                        res.models_count, sample, res.milliseconds
                    ));
                }
                Err(msg) => error.set(msg),
            }
            busy.set(false);
        });
    })
}

#[component]
pub(super) fn EndpointSection(
    environment: RwSignal<Vec<Environment>>,
    next_env_id: RwSignal<u64>,
) -> impl IntoView {
    let base_val = move || {
        environment.with(|rows| {
            rows.iter()
                .find(|r| r.name == ENV_BASE_URL)
                .map(|r| r.value.clone())
                .unwrap_or_default()
        })
    };
    let model_val = move || {
        environment.with(|rows| {
            rows.iter()
                .find(|r| r.name == ENV_DEFAULT_MODEL)
                .map(|r| r.value.clone())
                .unwrap_or_default()
        })
    };
    let key_redacted = move || {
        environment.with(|rows| {
            rows.iter()
                .find(|r| r.name == ENV_API_KEY)
                .is_some_and(|r| r.value_redacted)
        })
    };
    let key_val = move || {
        environment.with(|rows| {
            rows.iter()
                .find(|r| r.name == ENV_API_KEY)
                .filter(|r| !r.value_redacted)
                .map(|r| r.value.clone())
                .unwrap_or_default()
        })
    };
    view! {
        <Section title="Endpoint">
            <label class="provider-field">
                <span>"Base URL"</span>
                <input class="k-input" type="url" name="openaiBaseUrl" placeholder="http://127.0.0.1:8000/v1 or https://openrouter.ai/api/v1"
                    prop:value=base_val
                    on:input=move |ev| {
                        let v = event_target_value(&ev);
                        environment.update(|rows| upsert_env(rows, next_env_id, ENV_BASE_URL, v, false));
                    } />
            </label>
            <label class="provider-field">
                <span>"API key (optional, stored encrypted)"</span>
                <input class="k-input" type="password" name="openaiApiKey" autocomplete="off"
                    placeholder=move || if key_redacted() { "Encrypted key saved — type to replace" } else { "Optional for local vLLM / Ollama" }
                    prop:value=key_val
                    on:input=move |ev| {
                        let v = event_target_value(&ev);
                        environment.update(|rows| upsert_env(rows, next_env_id, ENV_API_KEY, v, true));
                    } />
            </label>
            <label class="provider-field">
                <span>"Default model ID (optional fallback)"</span>
                <input class="k-input" name="openaiDefaultModel" placeholder="e.g. Qwen/Qwen3-32B or openai/gpt-4.1-mini"
                    prop:value=model_val
                    on:input=move |ev| {
                        let v = event_target_value(&ev);
                        environment.update(|rows| upsert_env(rows, next_env_id, ENV_DEFAULT_MODEL, v, false));
                    } />
            </label>
        </Section>
    }
}

#[component]
pub(super) fn BackgroundModelCard(providers: Signal<Vec<Instance>>) -> impl IntoView {
    let path = crate::settings::endpoint(PATH);
    let bg = query::<BackgroundSettings>(move || format!("{}/background", path.get_value()));
    let enabled = RwSignal::new(false);
    let instance_id = RwSignal::new(String::new());
    let model = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());

    Effect::new(move |_| {
        if let Some(data) = bg.data.get() {
            enabled.set(data.enabled);
            instance_id.set(data.provider_instance);
            model.set(data.model);
        }
    });

    let models = query::<ModelList>(move || {
        let id = instance_id.get();
        if id.is_empty() {
            String::new()
        } else {
            format!("{}/{}/models", path.get_value(), encode(&id))
        }
    });

    let save = UiAction::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        let revision = bg
            .data
            .with_untracked(|d| d.as_ref().map_or(0, |d| d.revision));
        let body = json!({
            "enabled": enabled.get_untracked(),
            "providerInstance": instance_id.get_untracked().trim(),
            "model": model.get_untracked().trim(),
            "revision": revision,
        });
        busy.set(true);
        error.set(String::new());
        notice.set(String::new());
        spawn_local(async move {
            let result = api::command::<BackgroundSettings>(
                &format!("{}/background", path.get_value()),
                body,
            )
            .await;
            if busy.is_disposed() {
                return;
            }
            match result {
                Ok(saved) => {
                    bg.data.set(Some(saved));
                    notice.set("Saved background model".into());
                }
                Err(msg) => error.set(msg),
            }
            busy.set(false);
        });
    });

    let eligible = Signal::derive(move || {
        providers.with(|list| {
            list.iter()
                .filter(|p| {
                    p.enabled
                        && matches!(
                            p.kind.as_str(),
                            "codex"
                                | "claude"
                                | "antigravity"
                                | "pi"
                                | "opencode"
                                | "qwen"
                                | "openai-compatible"
                        )
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    let decisions_url = StoredValue::new(crate::settings::target_url(
        "/settings/decisions",
        &crate::router::settings_return(&crate::router::current()),
        crate::settings::remote_id().as_deref().unwrap_or(""),
    ));
    view! {
        <Section title="Background model" actions=Box::new(move || view! {
            <a class="k-btn k-btn--sm k-btn--secondary" href=decisions_url.get_value()>"Decision model settings"</a>
        }.into_any())>
            <div class="k-card">
                <div class="k-row provider-bg-row">
                    <div class="k-row__main">
                        <span class="k-row__text">
                            <span class="k-row__title">"Use a dedicated background model"</span>
                            <span class="k-row__meta">"Offload memory extraction, conversation compaction, and room routing to a dedicated provider or lightweight model so primary coding sessions keep their interactive quota. For quick routing checks, see Decision model."</span>
                        </span>
                    </div>
                    <span class="k-row__trailing">
                        <Switch label="Use a dedicated background model".to_owned()
                            checked=enabled disabled=busy
                            change=Callback::new(move |on| {
                                notice.set(String::new());
                                error.set(String::new());
                                enabled.set(on);
                                if !on && bg.data.with_untracked(|d| d.as_ref().is_some_and(|d| d.enabled)) {
                                    save.run(());
                                }
                            }) />
                    </span>
                </div>
                <div class="provider-bg-config" hidden=move || !enabled.get()>
                    <div class="k-grid-2">
                        <label class="k-field">
                            <span class="k-field__label">"Background provider"</span>
                            <span class="connection-select">
                                <select class="k-input k-select" prop:value=instance_id
                                    on:change=move |ev| { notice.set(String::new()); instance_id.set(event_target_value(&ev)); }>
                                    <option value="">"Choose a provider…"</option>
                                    <For each=move || eligible.get() key=|p| p.id.clone() children=move |p| {
                                        let pid = p.id.clone();
                                        let selected = move || instance_id.with(|cur| cur == &pid);
                                        let kind_name = super::kind_label(&p.kind);
                                        let label = if p.display_name.eq_ignore_ascii_case(kind_name) {
                                            p.display_name.clone()
                                        } else {
                                            format!("{} ({kind_name})", p.display_name)
                                        };
                                        view! { <option value=p.id.clone() selected=selected>{label}</option> }
                                    } />
                                </select>
                                <span class="k-select__chev" aria-hidden="true"><Icon name="chevron-down" /></span>
                            </span>
                        </label>
                        <label class="k-field">
                            <span class="k-field__label">"Background model ID"</span>
                            <input class="k-input" list="background-provider-models" placeholder="Select or type a model ID"
                                prop:value=model
                                on:input=move |ev| { notice.set(String::new()); model.set(event_target_value(&ev)); } />
                            <datalist id="background-provider-models">
                                <For each=move || models.data.with(|d| d.as_ref().map(|m| m.models.clone()).unwrap_or_default())
                                    key=|m| m.clone()
                                    children=move |m| view! { <option value=m></option> } />
                            </datalist>
                        </label>
                    </div>
                    <div class="provider-bg-footer">
                        <span role="status" class="provider-bg-status">{notice}</span>
                        <Button label="Save background model" variant="primary" size="sm" click=save busy=busy />
                    </div>
                </div>
            </div>
            <ErrorNotice error=error.into() />
        </Section>
    }
}

#[allow(dead_code)]
fn _keep_envelope(_: Option<Envelope>) {}
