use super::permission_fields::{
    agent_permission_field, normalize_swarm_model_options, reset_provider_options,
    swarm_permission_field,
};
use super::providers::{
    catalog_options, recommended_model, ModelSelect, Models, ProviderInstances,
};
use super::validation::{
    option_label, thread_limit, value_label, ModelOption, DEFAULT_SWARM_MAX_PARALLEL,
    MAX_SWARM_MAX_PARALLEL, MAX_THREAD_LIMIT, MIN_SWARM_MAX_PARALLEL,
};
use super::*;
use crate::connection_ui::{self as ui, query_request, ErrorNotice, Query, Switch};
use wasm_bindgen::JsCast;

const FALLBACK_EFFORT_OPTIONS: &[(&str, &str)] = &[
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Max"),
];

pub(super) fn number(
    id: &'static str,
    label: &'static str,
    value: RwSignal<String>,
    min: u64,
    max: u64,
    locked: Signal<bool>,
    changed: Callback<()>,
) -> impl IntoView {
    view! {
        <label class="k-field" for=id><span class="k-field__label">{label}</span>
          <input id=id name=id type="number" class="k-input" readonly=locked min=min.to_string() max=max.to_string()
            step="1" required prop:value=value on:input=move |event| {
                value.set(event_target_value(&event));
                changed.run(());
            } />
        </label>
    }
}

/// The Parallel chats field: a number, or empty for no limit.
pub(super) fn thread_limit_field(
    id: &'static str,
    value: RwSignal<String>,
    locked: Signal<bool>,
    changed: Callback<()>,
) -> impl IntoView {
    view! {
        <label class="k-field" for=id><span class="k-field__label">"Parallel chats"</span>
          <input id=id name=id type="number" class="k-input" readonly=locked min="1" max=MAX_THREAD_LIMIT.to_string()
            step="1" placeholder="No limit" prop:value=value on:input=move |event| {
                value.set(event_target_value(&event));
                changed.run(());
            } />
        </label>
    }
}

/// The limit typed into the field `id`. A browser reports text that is not a
/// number as an empty value, which must not turn into no limit.
pub(super) fn typed_thread_limit(id: &str, text: &str) -> Option<u64> {
    let unreadable = document()
        .get_element_by_id(id)
        .and_then(|field| field.dyn_into::<web_sys::HtmlInputElement>().ok())
        .is_some_and(|field| field.validity().bad_input());
    (!unreadable).then(|| thread_limit(text)).flatten()
}

pub(super) fn switch_row(
    label: &'static str,
    checked: Signal<bool>,
    disabled: Signal<bool>,
    change: Callback<bool>,
) -> impl IntoView {
    view! { <Row title=text(label) trailing=content(move || view! { <Switch label=label checked disabled change /> }) /> }
}

/// A switch that cannot be turned on while `blocked` gives the reason, shown
/// under its label. It can still be turned off.
pub(super) fn blocked_switch_row(
    label: &'static str,
    checked: Signal<bool>,
    disabled: Signal<bool>,
    blocked: Signal<Option<String>>,
    change: Callback<bool>,
) -> impl IntoView {
    let off_limits =
        Signal::derive(move || disabled.get() || blocked.with(Option::is_some) && !checked.get());
    move || {
        match blocked.get() {
        Some(reason) => view! {
            <Row title=text(label) meta=content(move || reason)
                trailing=content(move || view! { <Switch label=label checked disabled=off_limits change /> }) />
        }
        .into_any(),
        None => switch_row(label, checked, disabled, change).into_any(),
    }
    }
}

#[derive(Clone, Copy)]
pub(super) struct SwarmState {
    pub enabled: RwSignal<bool>,
    pub provider_instance: RwSignal<String>,
    pub model: RwSignal<String>,
    pub model_options: RwSignal<Value>,
    pub max_parallel: RwSignal<String>,
    pub model_edited: RwSignal<bool>,
    pub models: Query<Models>,
}

impl SwarmState {
    pub(super) fn new(
        lifecycle: Lifecycle,
        profile: &Profile,
        saved: &Value,
        remote: Signal<bool>,
    ) -> Self {
        let enabled = RwSignal::new(
            saved["swarmEnabled"]
                .as_bool()
                .unwrap_or(profile.swarm_enabled),
        );
        let provider_instance = RwSignal::new(
            saved["swarmProviderInstance"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| profile.swarm_provider_instance.clone()),
        );
        let model = RwSignal::new(
            saved["swarmModel"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| profile.swarm_model.clone()),
        );
        let model_options = RwSignal::new(
            saved["swarmModelOptions"]
                .as_object()
                .cloned()
                .or_else(|| profile.swarm_model_options.as_object().cloned())
                .map(Value::Object)
                .unwrap_or_else(|| json!({})),
        );
        let max_parallel = RwSignal::new(
            saved["swarmMaxParallel"]
                .as_u64()
                .or(profile.swarm_max_parallel)
                .unwrap_or(DEFAULT_SWARM_MAX_PARALLEL)
                .to_string(),
        );
        let model_edited = RwSignal::new(!profile.swarm_model.is_empty() || !saved.is_null());
        let models = query_request::<Models, _>(move || {
            if !enabled.get_untracked() || remote.get_untracked() {
                return None;
            }
            let instance = provider_instance.get_untracked();
            if instance.is_empty() {
                return None;
            }
            Some(async move {
                api::read(&lifecycle.api(&format!(
                    "/api/provider-instances/{}/models",
                    ui::encode(&instance)
                )))
                .await
            })
        });
        Effect::watch(
            move || (enabled.get(), provider_instance.get(), remote.get()),
            move |(is_enabled, provider, is_remote), _, _| {
                models.invalidate();
                models.data.set(None);
                if *is_enabled && !*is_remote && !provider.is_empty() {
                    models.reload.run(());
                }
            },
            false,
        );
        Effect::new(move |_| {
            if !model_edited.get_untracked()
                && !provider_instance.with_untracked(String::is_empty)
                && model.with_untracked(String::is_empty)
            {
                if let Some(recommended) = models
                    .data
                    .with(|data| data.as_ref().and_then(recommended_model))
                {
                    model.set(recommended);
                }
            }
        });
        Self {
            enabled,
            provider_instance,
            model,
            model_options,
            max_parallel,
            model_edited,
            models,
        }
    }

    pub(super) fn reset(self) {
        self.models.invalidate();
        self.models.data.set(None);
        self.enabled.set(false);
        self.provider_instance.set(String::new());
        self.model.set(String::new());
        self.model_options.set(json!({}));
        self.max_parallel
            .set(DEFAULT_SWARM_MAX_PARALLEL.to_string());
        self.model_edited.set(false);
    }

    pub(super) fn validate(
        self,
        primary_provider: &str,
    ) -> Option<(&'static str, &'static str, &'static str)> {
        if !self.enabled.get_untracked() {
            return None;
        }
        let swarm_provider = self.provider_instance.get_untracked();
        let swarm_provider = swarm_provider.trim();
        let swarm_model = self.model.get_untracked();
        let swarm_model = swarm_model.trim();
        if !swarm_provider.is_empty()
            && swarm_provider != primary_provider
            && swarm_model.is_empty()
        {
            return Some((
                "swarm-model",
                "model",
                "Choose a swarm model for the selected provider.",
            ));
        }
        let max_parallel = self.max_parallel.get_untracked().trim().parse::<u64>().ok();
        if !max_parallel
            .is_some_and(|value| (MIN_SWARM_MAX_PARALLEL..=MAX_SWARM_MAX_PARALLEL).contains(&value))
        {
            return Some(("swarmMaxParallel", "model", "Use 1–20 parallel subagents."));
        }
        None
    }

    pub(super) fn write_body(self, body: &mut Value) {
        let enabled = self.enabled.get_untracked();
        let provider = self.provider_instance.get_untracked().trim().to_owned();
        let model = self.model.get_untracked().trim().to_owned();
        let options = self.model_options.get_untracked();
        let max_parallel = self
            .max_parallel
            .get_untracked()
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| (MIN_SWARM_MAX_PARALLEL..=MAX_SWARM_MAX_PARALLEL).contains(value))
            .unwrap_or(DEFAULT_SWARM_MAX_PARALLEL);
        body["swarmEnabled"] = json!(enabled);
        body["swarmProviderInstance"] = json!(provider);
        body["swarmModel"] = json!(model);
        body["swarmModelOptions"] = normalize_swarm_model_options(options);
        body["swarmMaxParallel"] = json!(max_parallel);
    }
}

pub(super) fn has_effort_option(options: &[ModelOption]) -> bool {
    options
        .iter()
        .any(|opt| matches!(opt.id.as_str(), "effort" | "reasoningEffort" | "thinking"))
}

pub(super) fn model_options_editor(
    options_list: Signal<Vec<ModelOption>>,
    values: RwSignal<Value>,
    locked: Signal<bool>,
    heading: &'static str,
    field_prefix: &'static str,
) -> impl IntoView {
    view! {
        <Show when=move || options_list.with(|opts| opts.iter().any(|opt| opt.id != "permissionMode"))>
            <div class="agent-model-options">
                <h3>{heading}</h3>
                {move || options_list.get().into_iter().filter(|opt| opt.id != "permissionMode").map(|option| {
                    let key = option.id.clone();
                    if option.kind == "boolean" {
                        let checked = Signal::derive({
                            let key = key.clone();
                            move || values.with(|value| value.get(&key).and_then(Value::as_bool).unwrap_or(false))
                        });
                        let change_key = option.id.clone();
                        let label = option_label(&option.id);
                        view! {
                            <ui::Row title=label.clone() trailing=content(move || view! {
                                <Switch label=label.clone() checked disabled=locked
                                    change=Callback::new(move |value| values.update(|options| options[&change_key] = json!(value))) />
                            }) />
                        }.into_any()
                    } else {
                        let catalog_values = option.values.clone();
                        let change_key = option.id.clone();
                        let value_key = change_key.clone();
                        let selected_check_key = change_key.clone();
                        let field_id = format!("{field_prefix}-{}", option.id);
                        let label = option_label(&option.id);
                        view! {
                            <ui::Field label=label.clone() name=field_prefix>
                                <span class="connection-select">
                                    <select id=field_id class="k-input k-select" aria-label=label.clone()
                                        prop:value=move || values.with(|options| options.get(&value_key).and_then(Value::as_str).unwrap_or_default().to_owned())
                                        disabled=locked
                                        on:change=move |event| {
                                            let value = event_target_value(&event);
                                            values.update(|options| {
                                                if value.is_empty() {
                                                    if let Some(options) = options.as_object_mut() {
                                                        options.remove(&change_key);
                                                    }
                                                } else {
                                                    options[&change_key] = json!(value);
                                                }
                                            });
                                        }>
                                        <option value="">"Default"</option>
                                        {catalog_values.into_iter().map(|val| {
                                            let text = value_label(&val);
                                            let check_val = val.clone();
                                            let key_for_opt = selected_check_key.clone();
                                            view! {
                                                <option value=val prop:selected=move || values.with(|opts| opts.get(&key_for_opt).and_then(Value::as_str) == Some(check_val.as_str()))>
                                                    {text}
                                                </option>
                                            }
                                        }).collect_view()}
                                    </select>
                                    <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                                </span>
                            </ui::Field>
                        }.into_any()
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}

pub(super) struct ModelSectionProps {
    pub editing: bool,
    pub remote: Signal<bool>,
    pub locked: Signal<bool>,
    pub sandboxed: RwSignal<bool>,
    pub provider_instance: RwSignal<String>,
    pub model: RwSignal<String>,
    pub model_options: RwSignal<Value>,
    pub model_edited: RwSignal<bool>,
    pub goal: RwSignal<String>,
    pub learn: RwSignal<bool>,
    pub instances: Query<ProviderInstances>,
    pub models: Query<Models>,
    pub instance_options: Signal<Vec<(String, String, bool, String)>>,
    pub swarm: SwarmState,
    pub clear_error: Callback<()>,
}

pub(super) fn model_section(props: ModelSectionProps) -> impl IntoView {
    let ModelSectionProps {
        editing,
        remote,
        locked,
        sandboxed,
        provider_instance,
        model,
        model_options,
        model_edited,
        goal,
        learn,
        instances,
        models,
        instance_options,
        swarm,
        clear_error,
    } = props;
    let catalog = Signal::derive(move || {
        models
            .data
            .with(|data| data.as_ref().map(catalog_options).unwrap_or_default())
    });
    let model_options_for_selection = Signal::derive(move || {
        models.data.with(|data| {
            data.as_ref()
                .and_then(|data| {
                    data.catalog
                        .iter()
                        .find(|entry| entry.id == model.get())
                        .map(|entry| entry.options.clone())
                })
                .unwrap_or_default()
        })
    });
    let goal_open = goal.with_untracked(|value| !value.is_empty());
    let swarm_uses_own_provider =
        Signal::derive(move || !swarm.provider_instance.with(String::is_empty));
    let swarm_requires_model = Signal::derive(move || {
        let swarm_provider = swarm.provider_instance.get();
        !swarm_provider.is_empty() && swarm_provider != provider_instance.get()
    });
    let swarm_models_busy = Signal::derive(move || {
        if swarm_uses_own_provider.get() {
            swarm.models.busy.get()
        } else {
            models.busy.get()
        }
    });
    let swarm_catalog = Signal::derive(move || {
        if swarm_uses_own_provider.get() {
            swarm
                .models
                .data
                .with(|data| data.as_ref().map(catalog_options).unwrap_or_default())
        } else {
            catalog.get()
        }
    });
    let swarm_model_options_list = Signal::derive(move || {
        let own = swarm_uses_own_provider.get();
        let chosen = swarm.model.get();
        let target_model = if !chosen.is_empty() {
            chosen
        } else if !own {
            model.get()
        } else {
            String::new()
        };
        if target_model.is_empty() {
            return Vec::new();
        }
        let lookup = |data: &Option<Models>| {
            data.as_ref()
                .and_then(|data| {
                    data.catalog
                        .iter()
                        .find(|entry| entry.id == target_model)
                        .map(|entry| entry.options.clone())
                })
                .unwrap_or_default()
        };
        if own {
            swarm.models.data.with(lookup)
        } else {
            models.data.with(lookup)
        }
    });
    let show_fallback_effort =
        Signal::derive(move || !swarm_model_options_list.with(|opts| has_effort_option(opts)));
    let swarm_model_placeholder = Signal::derive(move || {
        if swarm_requires_model.get() {
            "Choose a swarm model".to_owned()
        } else {
            "Same as agent model".to_owned()
        }
    });
    let swarm_model_locked = Signal::derive(move || {
        locked.get()
            || (!swarm_uses_own_provider.get() && provider_instance.with(String::is_empty))
            || swarm_models_busy.get()
    });
    view! {
        <ui::Field label="Provider" name="provider-instance">
            <span class="connection-select"><select class="k-input" id="provider-instance" name="providerInstance" aria-label="Provider instance" prop:value=provider_instance disabled=move || locked.get() || (!remote.get() && instances.busy.get())
                on:change=move |event| {
                    clear_error.run(());
                    models.invalidate();
                    models.data.set(None);
                    provider_instance.set(event_target_value(&event));
                    model.set(String::new());
                    model_options.update(reset_provider_options);
                    model_edited.set(false);
                }>
                <option value="">{move || if !remote.get() && instances.busy.get() { "Loading providers..." } else { "Choose a provider" }}</option>
                {move || instance_options.get().into_iter().map(|(id, label, available, reason)| {
                    // Options arrive after the select renders; each marks itself selected.
                    let selected = id.clone();
                    view! { <option value=id prop:selected=move || provider_instance.with(|value| *value == selected) disabled=!available>{if available { label } else { format!("{label} · {reason}") }}</option> }
                }).collect_view()}
            </select><span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span></span>
            <span class="k-field__hint" role="status" hidden=move || remote.get() || !instances.busy.get()>"Loading providers…"</span>
            <Show when=move || !remote.get()><ErrorNotice error=instances.error.into() retry=instances.reload /></Show>
            <span class="k-field__hint" role="status" hidden=move || !remote.get() || instance_options.with(|options| options.iter().any(|(_, _, ready, _)| *ready))>
                "No providers available on this machine."
            </span>
        </ui::Field>
        <div class="k-stack agent-model-field">
            <ModelSelect id="model" label=text("Model") value=model locked=Signal::derive(move || locked.get() || provider_instance.with(String::is_empty) || models.busy.get()) catalog required=true placeholder=text("Choose a model") changed=Callback::new(move |()| { model_edited.set(true); clear_error.run(()); }) />
            <span class="k-field__hint" role="status" hidden=move || !models.busy.get()>"Loading models"</span>
            <ErrorNotice error=models.error.into() retry=models.reload />
        </div>
        {model_options_editor(model_options_for_selection, model_options, locked, "Model options", "model-option")}
        {agent_permission_field(model_options, provider_instance, instances, instance_options, locked, clear_error)}
        <Show when=move || !remote.get()>
            <div class="agent-swarm-section k-stack">
                <Card>
                    <Row
                        title=text("Subagent swarm")
                        meta=content(|| view! { "Allow this agent to spawn parallel subagent sessions to split and verify complex work before replying." })
                        trailing=content(move || view! {
                            <Switch
                                label="Subagent swarm"
                                checked=swarm.enabled
                                disabled=locked
                                change=Callback::new(move |value| {
                                    swarm.enabled.set(value);
                                    clear_error.run(());
                                })
                            />
                        })
                    />
                </Card>
                <Show when=move || swarm.enabled.get()>
                    <div class="agent-swarm-config k-stack">
                        <ui::Field label="Swarm provider / coding harness" name="swarm-provider-instance">
                            <span class="connection-select">
                                <select
                                    class="k-input"
                                    id="swarm-provider-instance"
                                    name="swarmProviderInstance"
                                    aria-label="Swarm provider / coding harness"
                                    prop:value=swarm.provider_instance
                                    disabled=move || locked.get() || instances.busy.get()
                                    on:change=move |event| {
                                        clear_error.run(());
                                        swarm.models.invalidate();
                                        swarm.models.data.set(None);
                                        swarm.provider_instance.set(event_target_value(&event));
                                        swarm.model.set(String::new());
                                        swarm.model_options.set(json!({}));
                                        swarm.model_edited.set(false);
                                    }
                                >
                                    <option value="" prop:selected=move || swarm.provider_instance.with(String::is_empty)>"Same as agent"</option>
                                    {move || instance_options.get().into_iter().map(|(id, label, available, reason)| {
                                        let selected = id.clone();
                                        view! {
                                            <option value=id prop:selected=move || swarm.provider_instance.with(|value| *value == selected) disabled=!available>
                                                {if available { label } else { format!("{label} · {reason}") }}
                                            </option>
                                        }
                                    }).collect_view()}
                                </select>
                                <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                            </span>
                        </ui::Field>
                        <div class="k-stack agent-model-field">
                            <ModelSelect
                                id="swarm-model"
                                label=text("Swarm model")
                                value=swarm.model
                                locked=swarm_model_locked
                                catalog=swarm_catalog
                                required=swarm_requires_model
                                optional=Signal::derive(move || !swarm_requires_model.get())
                                placeholder=swarm_model_placeholder
                                changed=Callback::new(move |()| {
                                    swarm.model_edited.set(true);
                                    clear_error.run(());
                                })
                            />
                            <span class="k-field__hint" role="status" hidden=move || !swarm_models_busy.get()>"Loading swarm models…"</span>
                            <Show when=move || swarm_uses_own_provider.get()>
                                <ErrorNotice error=swarm.models.error.into() retry=swarm.models.reload />
                            </Show>
                        </div>
                        {model_options_editor(swarm_model_options_list, swarm.model_options, locked, "Swarm model options", "swarm-model-option")}
                        <Show when=move || show_fallback_effort.get()>
                            <ui::Field label="Effort" name="swarm-effort">
                                <span class="connection-select">
                                    <select
                                        id="swarm-effort"
                                        name="swarmEffort"
                                        class="k-input k-select"
                                        aria-label="Swarm effort"
                                        disabled=locked
                                        prop:value=move || swarm.model_options.with(|opts| opts.get("effort").and_then(Value::as_str).unwrap_or_default().to_owned())
                                        on:change=move |event| {
                                            let value = event_target_value(&event);
                                            swarm.model_options.update(|opts| {
                                                if value.is_empty() {
                                                    if let Some(map) = opts.as_object_mut() {
                                                        map.remove("effort");
                                                    }
                                                } else {
                                                    opts["effort"] = json!(value);
                                                }
                                            });
                                            clear_error.run(());
                                        }
                                    >
                                        <option value="" prop:selected=move || swarm.model_options.with(|opts| opts.get("effort").and_then(Value::as_str).unwrap_or_default().is_empty())>"Default"</option>
                                        {FALLBACK_EFFORT_OPTIONS.iter().map(|(val, label)| {
                                            let val_str = *val;
                                            view! {
                                                <option value=val_str prop:selected=move || swarm.model_options.with(|opts| opts.get("effort").and_then(Value::as_str) == Some(val_str))>
                                                    {*label}
                                                </option>
                                            }
                                        }).collect_view()}
                                    </select>
                                    <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                                </span>
                            </ui::Field>
                        </Show>
                        {swarm_permission_field(swarm.model_options, locked, clear_error)}
                        <div class="agent-swarm-parallel k-stack">
                            {number(
                                "swarmMaxParallel",
                                "Max parallel subagents",
                                swarm.max_parallel,
                                MIN_SWARM_MAX_PARALLEL,
                                MAX_SWARM_MAX_PARALLEL,
                                locked,
                                clear_error,
                            )}
                            <span class="k-field__hint">"Run 1–20 concurrent subagents (default 6)."</span>
                        </div>
                        <p class="k-field__hint agent-swarm-scope">
                            {move || if sandboxed.get() {
                                "Subagents inherit this agent's Sandboxed isolation and workspace permissions."
                            } else {
                                "Subagents inherit this agent's workspace and project read/edit permissions."
                            }}
                        </p>
                    </div>
                </Show>
            </div>
        </Show>
        {editing.then(|| view! {
            <ui::Disclosure title="Goal judge model" open=goal_open>
                <ModelSelect id="goalJudgeModel" label=text("Goal judge model") value=goal locked catalog optional=true placeholder=text("Use agent model") />
            </ui::Disclosure>
            <Card>{switch_row("Learn from conversations", learn.into(), locked, Callback::new(move |value| learn.set(value)))}</Card>
        })}
    }
}
