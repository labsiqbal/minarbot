use super::providers::{
    catalog_options, recommended_model, ModelSelect, Models, ProviderInstances,
};
use super::swarm_fields::{has_effort_option, model_options_editor};
use super::*;
use crate::connection_ui::{self as ui, query_request, ErrorNotice, Query};

const EFFORT_OPTIONS: &[(&str, &str)] = &[
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Max"),
];

#[derive(Clone, Copy)]
pub(super) struct BackupState {
    pub provider_instance: RwSignal<String>,
    pub model: RwSignal<String>,
    pub model_options: RwSignal<Value>,
    pub model_edited: RwSignal<bool>,
    pub models: Query<Models>,
}

impl BackupState {
    pub(super) fn new(
        lifecycle: Lifecycle,
        profile: &Profile,
        saved: &Value,
        remote: Signal<bool>,
    ) -> Self {
        let provider_instance = RwSignal::new(
            saved["backupProviderInstance"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| profile.backup_provider_instance.clone()),
        );
        let model = RwSignal::new(
            saved["backupModel"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| profile.backup_model.clone()),
        );
        let model_options = RwSignal::new(
            saved["backupModelOptions"]
                .as_object()
                .cloned()
                .or_else(|| profile.backup_model_options.as_object().cloned())
                .map(Value::Object)
                .unwrap_or_else(|| json!({})),
        );
        let model_edited = RwSignal::new(!profile.backup_model.is_empty() || !saved.is_null());
        let models = query_request::<Models, _>(move || {
            if remote.get_untracked() {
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
            move || (provider_instance.get(), remote.get()),
            move |(provider, is_remote), _, _| {
                models.invalidate();
                models.data.set(None);
                if !*is_remote && !provider.is_empty() {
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
            provider_instance,
            model,
            model_options,
            model_edited,
            models,
        }
    }

    pub(super) fn reset(self) {
        self.models.invalidate();
        self.models.data.set(None);
        self.provider_instance.set(String::new());
        self.model.set(String::new());
        self.model_options.set(json!({}));
        self.model_edited.set(false);
    }

    pub(super) fn write_body(self, body: &mut Value) {
        let provider = self.provider_instance.get_untracked().trim().to_owned();
        let model = self.model.get_untracked().trim().to_owned();
        let options = if provider.is_empty() && model.is_empty() {
            json!({})
        } else {
            self.model_options
                .get_untracked()
                .as_object()
                .cloned()
                .map(Value::Object)
                .unwrap_or_else(|| json!({}))
        };
        body["backupProviderInstance"] = json!(provider);
        body["backupModel"] = json!(if provider.is_empty() {
            String::new()
        } else {
            model
        });
        body["backupModelOptions"] = options;
    }
}

#[component]
pub(super) fn BackupSection(
    backup: BackupState,
    locked: Signal<bool>,
    remote: Signal<bool>,
    instances: Query<ProviderInstances>,
    instance_options: Signal<Vec<(String, String, bool, String)>>,
    clear_error: Callback<()>,
) -> impl IntoView {
    let initially_open = !backup.provider_instance.with_untracked(String::is_empty)
        || !backup.model.with_untracked(String::is_empty);
    let catalog = Signal::derive(move || {
        backup
            .models
            .data
            .with(|data| data.as_ref().map(catalog_options).unwrap_or_default())
    });
    let options_for_selection = Signal::derive(move || {
        let target = backup.model.get();
        if target.is_empty() {
            return Vec::new();
        }
        backup.models.data.with(|data| {
            data.as_ref()
                .and_then(|data| {
                    data.catalog
                        .iter()
                        .find(|entry| entry.id == target)
                        .map(|entry| entry.options.clone())
                })
                .unwrap_or_default()
        })
    });
    let show_effort =
        Signal::derive(move || !options_for_selection.with(|opts| has_effort_option(opts)));
    let model_locked = Signal::derive(move || {
        locked.get() || backup.provider_instance.with(String::is_empty) || backup.models.busy.get()
    });
    let has_provider = Signal::derive(move || !backup.provider_instance.with(String::is_empty));
    view! {
        <Show when=move || !remote.get()>
            <ui::Disclosure title="Backup model" open=initially_open>
                <div class="k-stack">
                    <ui::Field label="Backup provider" name="backup-provider-instance">
                        <span class="connection-select">
                            <select
                                class="k-input"
                                id="backup-provider-instance"
                                name="backupProviderInstance"
                                aria-label="Backup provider"
                                prop:value=backup.provider_instance
                                disabled=move || locked.get() || instances.busy.get()
                                on:change=move |event| {
                                    clear_error.run(());
                                    backup.models.invalidate();
                                    backup.models.data.set(None);
                                    backup.provider_instance.set(event_target_value(&event));
                                    backup.model.set(String::new());
                                    backup.model_options.set(json!({}));
                                    backup.model_edited.set(false);
                                }
                            >
                                <option value="" prop:selected=move || backup.provider_instance.with(String::is_empty)>"None (no fallback)"</option>
                                {move || instance_options.get().into_iter().map(|(id, label, available, reason)| {
                                    let selected = id.clone();
                                    view! {
                                        <option value=id prop:selected=move || backup.provider_instance.with(|value| *value == selected) disabled=!available>
                                            {if available { label } else { format!("{label} · {reason}") }}
                                        </option>
                                    }
                                }).collect_view()}
                            </select>
                            <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                        </span>
                    </ui::Field>
                    <Show when=move || has_provider.get()>
                        <div class="k-stack agent-model-field">
                            <ModelSelect
                                id="backup-model"
                                label=text("Backup model")
                                value=backup.model
                                locked=model_locked
                                catalog=catalog
                                optional=true
                                placeholder=text("Provider default (optional)")
                                changed=Callback::new(move |()| {
                                    backup.model_edited.set(true);
                                    clear_error.run(());
                                })
                            />
                            <span class="k-field__hint" role="status" hidden=move || !backup.models.busy.get()>"Loading backup models…"</span>
                            <ErrorNotice error=backup.models.error.into() retry=backup.models.reload />
                        </div>
                        {model_options_editor(options_for_selection, backup.model_options, locked, "Backup model options", "backup-model-option")}
                        <Show when=move || show_effort.get()>
                            <ui::Field label="Effort" name="backup-effort">
                                <span class="connection-select">
                                    <select
                                        id="backup-effort"
                                        name="backupEffort"
                                        class="k-input k-select"
                                        aria-label="Backup effort"
                                        disabled=locked
                                        prop:value=move || backup.model_options.with(|opts| opts.get("effort").and_then(Value::as_str).unwrap_or_default().to_owned())
                                        on:change=move |event| {
                                            let value = event_target_value(&event);
                                            backup.model_options.update(|opts| {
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
                                        <option value="" prop:selected=move || backup.model_options.with(|opts| opts.get("effort").and_then(Value::as_str).unwrap_or_default().is_empty())>"Default"</option>
                                        {EFFORT_OPTIONS.iter().map(|(val, label)| {
                                            let val_str = *val;
                                            view! {
                                                <option value=val_str prop:selected=move || backup.model_options.with(|opts| opts.get("effort").and_then(Value::as_str) == Some(val_str))>
                                                    {*label}
                                                </option>
                                            }
                                        }).collect_view()}
                                    </select>
                                    <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                                </span>
                            </ui::Field>
                        </Show>
                    </Show>
                    <p class="k-field__hint">"Used automatically if the primary model is unavailable, rate-limited, or fails before running any tools."</p>
                </div>
            </ui::Disclosure>
        </Show>
    }
}
