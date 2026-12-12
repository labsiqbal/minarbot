use super::{
    home_path_label, kind_label, openai_ui, sign_in_label, supports_interactive_sign_in, Envelope,
    Instance, PATH,
};
use crate::provider_icons::ProviderMark;
use crate::provider_sign_in::Target;
use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Deserialize, Default, PartialEq)]
struct MachineEnvironment {
    #[serde(default)]
    name: String,
}

fn slug(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            result.push(ch.to_ascii_lowercase());
        } else if !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_matches('-');
    if result.is_empty() {
        "provider-instance".into()
    } else {
        result.chars().take(64).collect()
    }
}

/// The Add provider wizard, shared by Settings > Providers and setup.
/// `reload` runs once the instance exists, `saved` after a manual setup and
/// `sign_in` with the new instance to sign in.
#[component]
pub(crate) fn AddProvider(
    close: UiAction,
    reload: UiAction,
    saved: impl Fn(String) + Copy + Send + 'static,
    sign_in: Callback<Target>,
) -> impl IntoView {
    let path = crate::settings::endpoint(PATH);
    let environment = crate::settings::endpoint("/api/environment");
    let existing = query::<Envelope>(move || path.get_value());
    // Shown inside the modal: the page behind it sits under the backdrop.
    let error = RwSignal::new(String::new());
    let machine = query::<MachineEnvironment>(move || environment.get_value());
    let step = RwSignal::new(0u8);
    let kind = RwSignal::new("codex".to_owned());
    let name = RwSignal::new(String::new());
    let instance_id = RwSignal::new(String::new());
    let binary = RwSignal::new(String::new());
    let home = RwSignal::new(String::new());
    let shadow = RwSignal::new(String::new());
    let args = RwSignal::new(String::new());
    let base_url = RwSignal::new(String::new());
    let api_key = RwSignal::new(String::new());
    let default_model = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let display = name.get_untracked().trim().to_owned();
        let requested_id = instance_id.get_untracked();
        let id = if requested_id.trim().is_empty() {
            // A generated ID never collides with an existing instance.
            let base = slug(&display);
            let taken = existing.data.with_untracked(|data| {
                data.as_ref()
                    .map(|data| {
                        data.providers
                            .iter()
                            .map(|provider| provider.id.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            });
            (1..)
                .map(|n| {
                    if n == 1 {
                        base.clone()
                    } else {
                        format!("{base}-{n}")
                    }
                })
                .find(|id| !taken.contains(id))
                .unwrap_or(base)
        } else {
            slug(requested_id.trim())
        };
        if display.is_empty() {
            error.set("Display name is required.".into());
            return;
        }
        let kind_value = kind.get_untracked();
        if kind_value == openai_ui::KIND {
            if let Err(message) = openai_ui::validate_base_url(&base_url.get_untracked()) {
                error.set(message.into());
                return;
            }
        }
        let signing_in = supports_interactive_sign_in(&kind_value)
            && event
                .submitter()
                .and_then(|button| button.get_attribute("value"))
                == Some("signin".into());
        let (init_env, bin, home_val, shadow_val, launch_args) = if kind_value == openai_ui::KIND {
            (
                openai_ui::build_initial_environment(
                    &base_url.get_untracked(),
                    &api_key.get_untracked(),
                    &default_model.get_untracked(),
                ),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        } else {
            (
                Vec::new(),
                binary.get_untracked().trim().to_owned(),
                home.get_untracked().trim().to_owned(),
                shadow.get_untracked().trim().to_owned(),
                args.get_untracked()
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )
        };
        let body = json!({
            "instanceId": id,
            "kind": kind_value,
            "displayName": display,
            "binaryPath": bin,
            "homePath": home_val,
            "shadowHomePath": shadow_val,
            "launchArgs": launch_args,
            "environment": init_env,
        });
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            let result = api::command::<Instance>(&path.get_value(), body).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match result {
                Ok(_) if signing_in => {
                    reload.run(());
                    sign_in.run(Target {
                        id,
                        kind: kind_value,
                        name: display,
                    });
                }
                Ok(created) => saved(created.id),
                Err(message) => error.set(message),
            }
        });
    };
    let kinds = [
        ("codex", "Codex"),
        ("claude", "Claude"),
        ("antigravity", "Antigravity"),
        ("pi", "Pi"),
        ("opencode", "OpenCode"),
        ("qwen", "Qwen Code"),
        ("openai-compatible", "OpenAI-Compatible"),
    ];
    let advance_to_config = UiAction::new(move |()| {
        if name.with(|name| name.trim().is_empty()) {
            error.set("Display name is required.".into());
            return;
        }
        if kind.get_untracked() == openai_ui::KIND {
            if let Err(message) = openai_ui::validate_base_url(&base_url.get_untracked()) {
                error.set(message.into());
                return;
            }
        }
        error.set(String::new());
        step.set(2);
    });
    view! {
        <Modal title="Add provider".to_owned() size="lg" busy=busy close=close
            footer=Box::new(move || view! {
                <Button label="Cancel" disabled=busy click=close />
                <Show when=move || { step.get() > 0 }><Button label="Back" disabled=busy click=UiAction::new(move |()| { error.set(String::new()); step.update(|value| *value = value.saturating_sub(1)); }) /></Show>
                <Show when=move || step.get() == 0><Button label="Continue" variant="primary" click=UiAction::new(move |()| step.update(|value| *value = (*value + 1).min(2))) /></Show>
                <Show when=move || step.get() == 1 || step.get() == 2>
                    <Show when=move || kind.get() != openai_ui::KIND>
                        <Show when=move || step.get() == 1 && kind.get() != "antigravity">
                            <Button label="Paths & args" click=advance_to_config />
                        </Show>
                        <Show when=move || supports_interactive_sign_in(&kind.get())>
                            <Show when=move || kind.get() == "antigravity" && step.get() == 1
                                fallback=move || view! { <Button label="Configure manually" submit=true form="provider-wizard-form" value="manual" busy=busy /> }>
                                <Button label="Configure manually" click=advance_to_config />
                            </Show>
                        </Show>
                    </Show>
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" form="provider-wizard-form" value="signin" disabled=move || busy.get()>{move || sign_in_label(&kind.get())}</button>
                </Show>
            }.into_any())>
            <form id="provider-wizard-form" class="k-stack provider-wizard" on:submit=submit>
                <p class="provider-wizard-subtitle">{move || format!("Add an account or configure a provider on {}", machine.data.with(|data| data.as_ref().map(|data| data.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| "this machine".into())))}</p>
                <ol class="provider-wizard-stepper" aria-label="Provider setup steps">
                    <li class:active=move || step.get() == 0><span>1</span>Provider</li><li class:active=move || step.get() == 1><span>2</span>{move || if kind.get() == openai_ui::KIND { "Endpoint" } else { "Identity" }}</li><Show when=move || kind.get() != openai_ui::KIND><li class:active=move || step.get() == 2><span>3</span>Config</li></Show>
                </ol>
                <Show when=move || step.get() == 0>
                    <fieldset class="provider-kind-grid"><legend>Provider</legend>{kinds.into_iter().map(|(id, label)| view! {
                        <button type="button" class="provider-kind-tile" class:is-active=move || kind.get() == id on:click=move |_| { error.set(String::new()); kind.set(id.into()); }><ProviderMark kind=id.to_owned() /><span>{label}</span><Show when=move || kind.get() == id><Icon name="check" /></Show></button>
                    }).collect_view()}</fieldset>
                </Show>
                <Show when=move || step.get() == 1>
                    <label class="k-field"><span class="k-field__label">Display name</span><input class="k-input" name="displayName" required placeholder=move || format!("My {}", kind_label(&kind.get())) prop:value=name on:input=move |event| { error.set(String::new()); name.set(event_target_value(&event)); } /></label>
                    <label class="k-field"><span class="k-field__label">Instance ID <span class="k-field__optional">Optional</span></span><input class="k-input" name="instanceId" placeholder="Generated from display name" prop:value=instance_id on:input=move |event| instance_id.set(event_target_value(&event)) /></label>
                    <Show when=move || kind.get() == openai_ui::KIND>
                        <label class="k-field"><span class="k-field__label">Base URL</span><input class="k-input" type="url" name="baseUrl" required placeholder="http://127.0.0.1:8000/v1 or https://openrouter.ai/api/v1" prop:value=base_url on:input=move |event| { error.set(String::new()); base_url.set(event_target_value(&event)); } /></label>
                        <label class="k-field"><span class="k-field__label">API key <span class="k-field__optional">Optional</span></span><input class="k-input" type="password" name="apiKey" autocomplete="off" placeholder="Encrypted in Vault / provider key store" prop:value=api_key on:input=move |event| api_key.set(event_target_value(&event)) /></label>
                        <label class="k-field"><span class="k-field__label">Default model ID <span class="k-field__optional">Optional</span></span><input class="k-input" name="defaultModel" placeholder="e.g. Qwen/Qwen3-32B" prop:value=default_model on:input=move |event| default_model.set(event_target_value(&event)) /></label>
                    </Show>
                </Show>
                <Show when=move || step.get() == 2 && kind.get() != openai_ui::KIND>
                    <div class="k-grid-2"><label class="k-field"><span class="k-field__label">Binary path</span><input class="k-input" name="binaryPath" prop:value=binary on:input=move |event| binary.set(event_target_value(&event)) /></label><label class="k-field"><span class="k-field__label">{move || home_path_label(&kind.get())}</span><input class="k-input" name="homePath" prop:value=home on:input=move |event| home.set(event_target_value(&event)) /></label></div>
                    <label class="k-field"><span class="k-field__label">Shadow home path <span class="k-field__optional">Optional</span></span><input class="k-input" name="shadowHomePath" prop:value=shadow on:input=move |event| shadow.set(event_target_value(&event)) /></label>
                    <label class="k-field"><span class="k-field__label">Launch arguments <span class="k-field__optional">Optional</span></span><textarea class="k-input k-textarea provider-args" name="launchArgs" prop:value=args on:input=move |event| args.set(event_target_value(&event)) placeholder="One argument per line"></textarea></label>
                </Show>
                <ErrorNotice error=error.into() />
            </form>
        </Modal>
    }
}
