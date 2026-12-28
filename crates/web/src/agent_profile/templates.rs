use super::permission_fields::{
    bypass_option_label, is_antigravity_provider, permission_mode_hint,
};
use super::providers::{
    catalog_options, provider_options, recommended_model, ModelSelect, Models, ProviderInstances,
};
use super::validation::{thread_limit_text, valid_thread_limit, NO_THREAD_LIMIT};
use super::*;
use crate::connection_ui::{self as ui, query, query_request, ErrorNotice, Switch};
use base64::{engine::general_purpose::STANDARD, Engine};
use journal::bounded;
use leptos::leptos_dom::helpers::set_timeout;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, Url};

const IMPORT_STORAGE: &str = "minarbot:agent-template-import";
const LIMIT: usize = 750_000;

fn valid_avatar(data: &str) -> bool {
    if data.len() > 699_052 {
        return false;
    }
    let Ok(bytes) = STANDARD.decode(data) else {
        return false;
    };
    if bytes.len() > 512 * 1024
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.get(12..24) != Some(b"IHDR\0\0\x01\0\0\0\x01\0")
    {
        return false;
    }
    let mut chunks = &bytes[8..];
    while let Some(length) = chunks
        .get(..4)
        .and_then(|length| length.try_into().ok())
        .map(u32::from_be_bytes)
    {
        let length = length as usize;
        let Some(rest) = chunks.get(length.saturating_add(12)..) else {
            return false;
        };
        match &chunks[4..8] {
            b"IEND" => return length == 0 && rest.is_empty(),
            b"acTL" | b"fcTL" | b"fdAT" => return false,
            _ => chunks = rest,
        }
    }
    false
}

fn normalize(mut value: Value) -> Result<Value, &'static str> {
    if value["format"] != "minarbot-agent"
        || value["version"] != 1
        || !fields(
            &value,
            &[
                "format",
                "version",
                "name",
                "role",
                "model",
                "backupModel",
                "instructions",
                "threadLimit",
                "toolBudget",
                "isolationMode",
                "avatar",
                "libraryDocsAccess",
            ],
        )
    {
        return Err("Unsupported template format or version.");
    }
    if let Some(fields) = value.as_object_mut() {
        fields.remove("libraryDocsAccess");
        fields.remove("backupModel");
    }
    for (key, limit, message) in [
        ("name", 80, "Field name is invalid."),
        ("model", 160, "Field model is invalid."),
        ("instructions", 8000, "Field instructions is invalid."),
    ] {
        if !bounded(&value[key], limit, true) {
            return Err(message);
        }
        value[key] = json!(value[key].as_str().unwrap_or_default().trim());
    }
    if value.get("role").is_some_and(|role| {
        !role.as_str().is_some_and(|role| {
            role.trim().encode_utf16().count() <= 60
                && !role
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
        })
    }) {
        return Err(
            "Role must be a single line of up to 60 characters without control characters.",
        );
    }
    value["role"] = json!(value["role"].as_str().unwrap_or_default().trim());
    if !valid_thread_limit(&value["threadLimit"]) {
        return Err("Parallel chats must be 1 to 32, or 0 for no limit.");
    }
    if value.get("toolBudget").is_some_and(|value| {
        !value
            .as_u64()
            .is_some_and(|value| (10..=200).contains(&value))
    }) {
        return Err("Tool steps per task must be 10 to 200.");
    }
    if value
        .get("isolationMode")
        .is_some_and(|mode| !matches!(mode.as_str(), Some("personal" | "sandboxed")))
    {
        return Err("Isolation mode must be personal or sandboxed.");
    }
    if value
        .get("avatar")
        .is_some_and(|value| !value.as_str().is_some_and(valid_avatar))
    {
        return Err("Template avatar must be a static 256x256 PNG, up to 512 KiB.");
    }
    Ok(value)
}

fn valid_permission(mode: &str) -> bool {
    matches!(mode, "ask" | "auto_edits" | "bypass")
}

fn valid_import(value: &Value) -> bool {
    fields(
        value,
        &["id", "template", "providerInstance", "permissionMode"],
    ) && value
        .get("permissionMode")
        .is_none_or(|mode| mode.as_str().is_some_and(valid_permission))
        && normalize(value["template"].clone()).is_ok()
        && value
            .get("providerInstance")
            .is_none_or(|instance| bounded(instance, 64, false))
}

fn import_body(command: &Value) -> Value {
    let mut body = normalize(command["template"].clone()).unwrap_or_default();
    if let Some(object) = body.as_object_mut() {
        object.remove("format");
        object.remove("version");
    }
    if let Some(provider) = command["providerInstance"]
        .as_str()
        .filter(|value| !value.is_empty())
    {
        body["providerInstance"] = json!(provider);
    }
    // Preserve the original payload when retrying a pre-permission import.
    if let Some(mode) = command.get("permissionMode") {
        body["modelOptions"] = json!({"permissionMode": mode});
    }
    body["id"] = command["id"].clone();
    body
}

fn template_field(draft: RwSignal<Option<Value>>, field: &'static str) -> Signal<String> {
    Signal::derive(move || {
        draft.with(|draft| {
            draft
                .as_ref()
                .map(|value| value[field].as_str().unwrap_or_default().to_owned())
                .unwrap_or_default()
        })
    })
}

fn edit_field(draft: RwSignal<Option<Value>>, field: &'static str, value: Value) {
    draft.update(|draft| {
        if let Some(draft) = draft {
            draft[field] = value;
        }
    });
}

fn preview_field(
    draft: RwSignal<Option<Value>>,
    field: &'static str,
    label: &'static str,
    limit: u32,
    required: bool,
) -> impl IntoView {
    let id = format!("agent-template-{field}");
    let role_hint = (field == "role").then_some("agent-template-role-hint");
    view! {
        <label class="k-field" for=id.clone()><span class="k-field__label">{label}
            {(!required).then(|| view! { <span class="k-field__optional">"Optional"</span> })}</span>
            <input class="k-input" id=id.clone() required=required maxlength=limit aria-describedby=role_hint prop:value=template_field(draft, field)
              on:input=move |event| edit_field(draft, field, json!(event_target_value(&event))) />
            {role_hint.map(|id| view! { <span id=id class="k-field__hint">"Shown under the agent's name, e.g. Orchestration agent"</span> })}
        </label>
    }
}

pub(super) fn import(lifecycle: Lifecycle) -> impl IntoView {
    let file = NodeRef::<leptos::html::Input>::new();
    let journal = Journal::new(IMPORT_STORAGE.into(), LIMIT, valid_import);
    let draft = RwSignal::new(journal.pending.with_untracked(|pending| {
        pending
            .as_ref()
            .and_then(|pending| normalize(pending["template"].clone()).ok())
    }));
    let provider_instance = RwSignal::new(journal.pending.with_untracked(|pending| {
        pending
            .as_ref()
            .and_then(|pending| pending["providerInstance"].as_str())
            .map(str::to_owned)
            .unwrap_or_default()
    }));
    let permission = RwSignal::new(journal.pending.with_untracked(|pending| {
        pending.as_ref().map_or(String::new(), |command| {
            command["permissionMode"]
                .as_str()
                .unwrap_or("bypass")
                .to_owned()
        })
    }));
    let model = RwSignal::new(draft.with_untracked(|draft| {
        draft
            .as_ref()
            .and_then(|value| value["model"].as_str())
            .map(str::to_owned)
            .unwrap_or_default()
    }));
    let model_edited = RwSignal::new(draft.with_untracked(Option::is_some));
    let instances = query::<ProviderInstances>(move || lifecycle.api("/api/provider-instances"));
    let instance_options = Signal::derive(move || {
        instances
            .data
            .with(|data| data.as_ref().map(provider_options).unwrap_or_default())
    });
    Effect::new(move |_| {
        if provider_instance.with_untracked(String::is_empty) {
            let ready = instance_options.with(|options| {
                options
                    .iter()
                    .find(|(_, _, ready, _)| *ready)
                    .map(|(id, _, _, _)| id.clone())
            });
            if let Some(id) = ready {
                provider_instance.set(id);
            }
        }
    });
    let models = query_request::<Models, _>(move || {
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
        move || provider_instance.get(),
        move |_, _, _| {
            models.data.set(None);
            models.reload.run(());
        },
        false,
    );
    Effect::new(move |_| {
        if !model_edited.get_untracked() || model.with_untracked(String::is_empty) {
            if let Some(recommended) = models
                .data
                .with(|data| data.as_ref().and_then(recommended_model))
            {
                model.set(recommended.clone());
                edit_field(draft, "model", json!(recommended));
            }
        }
    });
    let catalog = Signal::derive(move || {
        models
            .data
            .with(|data| data.as_ref().map(catalog_options).unwrap_or_default())
    });
    let permission_options = Signal::derive(move || {
        let agy = instances
            .data
            .with(|data| is_antigravity_provider(&provider_instance.get(), data));
        vec![
            (String::new(), "Choose permissions".into()),
            ("ask".into(), "Ask before sensitive actions".into()),
            ("auto_edits".into(), "Auto-approve workspace edits".into()),
            ("bypass".into(), bypass_option_label(agy).into()),
        ]
    });
    let confirm = use_context::<Confirm>().unwrap_or_else(|| RwSignal::new(None));
    let processing = RwSignal::new(false);
    let locked = Signal::derive(move || journal.locked() || processing.get());
    let read = move || {
        let Some(selected) = file
            .get_untracked()
            .and_then(|input| input.files())
            .and_then(|files| files.get(0))
        else {
            return;
        };
        journal.error.set(String::new());
        draft.set(None);
        permission.set(String::new());
        if selected.size() > LIMIT as f64 {
            journal
                .error
                .set("Template must be no larger than 750 KB.".into());
            return;
        }
        processing.set(true);
        spawn_local(async move {
            let result = async {
                let text = JsFuture::from(selected.text())
                    .await
                    .ok()
                    .and_then(|value| value.as_string())
                    .ok_or("Template could not be read.")?;
                normalize(serde_json::from_str(&text).map_err(|_| "File is not valid JSON.")?)
            }
            .await;
            if processing.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(value) => {
                    let initial_model = value["model"].as_str().unwrap_or_default().to_owned();
                    model_edited.set(!initial_model.is_empty());
                    model.set(initial_model);
                    draft.set(Some(value));
                    request_animation_frame(move || {
                        if let Some(dialog) = file
                            .try_get_untracked()
                            .flatten()
                            .and_then(|input| input.closest("dialog").ok().flatten())
                            .and_then(|element| {
                                element.dyn_into::<web_sys::HtmlDialogElement>().ok()
                            })
                        {
                            let _ = dialog.focus();
                        }
                    });
                }
                Err(message) => journal.error.set(message.into()),
            }
        });
    };
    let apply = move || {
        if processing.get_untracked() || journal.invalid.get_untracked() {
            return;
        }
        let command = if journal.pending.with_untracked(Option::is_some) {
            Value::Null
        } else {
            let Some(mut value) = draft.get_untracked() else {
                return;
            };
            let provider = provider_instance.get_untracked();
            if provider.is_empty() {
                journal.error.set("Choose a provider.".into());
                request_animation_frame(move || {
                    if let Some(field) = document()
                        .get_element_by_id("agent-template-provider")
                        .and_then(|field| field.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        let _ = field.focus();
                    }
                });
                return;
            }
            let mode = permission.get_untracked();
            if !valid_permission(&mode) {
                journal
                    .error
                    .set("Choose permissions for this agent.".into());
                return;
            }
            value["model"] = json!(model.get_untracked());
            match normalize(value) {
                Ok(template) => {
                    json!({"template":template, "providerInstance":provider, "permissionMode":mode})
                }
                Err(message) => {
                    journal.error.set(message.into());
                    return;
                }
            }
        };
        journal.run(
            command,
            |command| ("/api/agents".into(), import_body(command)),
            false,
            move |agent| lifecycle.start_chat(&agent),
        );
    };
    view! {
        <Dialog id="agent-template-import" title=text("Import template") open=Signal::stored(true) on_close=move || lifecycle.close() size="lg"
          locked=move || processing.get() || journal.busy.get()>
            <div class="k-page bs-root">
                <Section title="Template file">
                    <input node_ref=file hidden type="file" accept=".json,application/json" disabled=locked on:change=move |_| read() />
                    <div><button type="button" class="k-btn k-btn--md k-btn--secondary" autofocus
                      disabled=locked on:click=move |_| {
                        if !locked.get_untracked() {
                            if let Some(file) = file.get_untracked() { file.set_value(""); file.click(); }
                        }
                    }>"Choose file"</button></div>
                    <p role="status" class="k-field__hint" hidden=move || !processing.get()>"Processing template..."</p>
                    <Show when=move || journal.pending.with(|pending| pending.as_ref().is_some_and(|cmd| cmd.get("permissionMode").is_none()))>
                        <p class="k-field__hint" role="alert">"This earlier request uses the default setting. Retrying lets the agent bypass all permissions."</p>
                    </Show>
                    <Recovery journal confirm title="Creation is not confirmed yet" retry=Callback::new(move |()| apply())
                        refresh=Callback::new(move |()| {
                            draft.set(None); if let Some(file) = file.get_untracked() { file.set_value(""); }
                        }) />
                </Section>
                <Show when=move || draft.with(Option::is_some)>
                    <form on:submit=move |event| { event.prevent_default(); apply(); }>
                        <Section title="New profile preview">
                            <Card><fieldset class="k-fieldset agent-template-fields" disabled=locked>
                                <div class="k-inline">
                                    {move || draft.with(|value| value.as_ref().and_then(|value| value["avatar"].as_str()).map(|data|
                                        view! { <img class="agent-template-avatar" src=format!("data:image/png;base64,{data}") alt="Avatar to import" width="64" height="64" /> }
                                    ))}
                                    <Button label="Omit avatar" variant="ghost" size="sm" disabled=move || draft.with(|draft| draft.as_ref().is_none_or(|value| value.get("avatar").is_none()))
                                      click=Callback::new(move |()| draft.update(|draft| { if let Some(object) = draft.as_mut().and_then(Value::as_object_mut) { object.remove("avatar"); } })) />
                                </div>
                                {preview_field(draft, "name", "Name", 80, true)}
                                {preview_field(draft, "role", "Role", 60, false)}
                                <ui::Field label="Provider" name="agent-template-provider">
                                    <span class="connection-select"><select class="k-input" id="agent-template-provider" name="providerInstance" aria-label="Provider instance"
                                        prop:value=provider_instance disabled=move || locked.get() || instances.busy.get()
                                        on:change=move |event| {
                                            journal.error.set(String::new());
                                            models.invalidate();
                                            models.data.set(None);
                                            provider_instance.set(event_target_value(&event));
                                            model.set(String::new());
                                            edit_field(draft, "model", json!(""));
                                            model_edited.set(false);
                                        }>
                                        <option value="">{move || if instances.busy.get() { "Loading providers..." } else { "Choose a provider" }}</option>
                                        {move || instance_options.get().into_iter().map(|(id, label, available, reason)| {
                                            let selected = id.clone();
                                            view! { <option value=id prop:selected=move || provider_instance.with(|value| *value == selected) disabled=!available>{if available { label } else { format!("{label} · {reason}") }}</option> }
                                        }).collect_view()}
                                    </select><span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span></span>
                                    <span class="k-field__hint" role="status" hidden=move || !instances.busy.get()>"Loading providers..."</span>
                                    <ErrorNotice error=instances.error.into() retry=instances.reload />
                                </ui::Field>
                                <div class="k-stack agent-model-field">
                                    <ModelSelect id="agent-template-model" label=text("Model") value=model
                                        locked=Signal::derive(move || locked.get() || provider_instance.with(String::is_empty) || models.busy.get())
                                        catalog required=true placeholder=text("Choose a model")
                                        changed=Callback::new(move |()| {
                                            journal.error.set(String::new());
                                            model_edited.set(true);
                                            edit_field(draft, "model", json!(model.get_untracked()));
                                        }) />
                                    <span class="k-field__hint" role="status" hidden=move || !models.busy.get()>"Loading models"</span>
                                    <ErrorNotice error=models.error.into() retry=models.reload />
                                </div>
                                <p class="k-field__hint">"Models use the provider configured on this computer. Model IDs from another computer may be unavailable."</p>
                                <ui::Field label="Instructions" name="agent-template-instructions">
                                    <textarea id="agent-template-instructions" class="k-input k-textarea" required maxlength="8000" rows="8" prop:value=template_field(draft,"instructions")
                                      on:input=move |event| edit_field(draft, "instructions", json!(event_target_value(&event)))></textarea>
                                </ui::Field>
                                <ui::Field label="Parallel chats" name="agent-template-parallel">
                                    <input id="agent-template-parallel" class="k-input" type="number" min="1" max="32" step="1" placeholder="No limit"
                                      prop:value=move || draft.with(|draft| draft.as_ref().map(|value| thread_limit_text(value["threadLimit"].as_u64().unwrap_or_default())).unwrap_or_default())
                                      on:input=move |event| edit_field(draft, "threadLimit", typed_limit(&event_target_value(&event))) />
                                </ui::Field>
                                <Row title=text("Sandboxed environment") trailing=content(move || view! {
                                    <Switch label="Sandboxed environment"
                                        checked=Signal::derive(move || draft.with(|draft| draft.as_ref().is_some_and(|value| value["isolationMode"] == "sandboxed")))
                                        disabled=locked
                                        change=Callback::new(move |enabled: bool| {
                                            edit_field(draft, "isolationMode", json!(if enabled { "sandboxed" } else { "personal" }));
                                        }) />
                                }) />
                                <ui::Field label="Permission access" name="agent-template-permission">
                                    <ui::Select name="agent-template-permission" value=permission.into() options=permission_options disabled=locked
                                        change=Callback::new(move |mode| {
                                            journal.error.set(String::new());
                                            permission.set(mode);
                                        }) />
                                    <span class="k-field__hint" role="status">{move || permission.with(|mode| match mode.as_str() {
                                        "" => "Templates don’t include permissions. Choose what this agent can do without asking.",
                                        "bypass" => "This agent can run commands and change files without asking you.",
                                        mode => permission_mode_hint(mode),
                                    })}</span>
                                </ui::Field>
                            </fieldset></Card>
                            <div class="k-row-actions">
                                <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=move || journal.busy.get() || processing.get() || models.busy.get() || permission.with(String::is_empty)>
                                    {move || if journal.pending.with(Option::is_some) { "Retry creation" } else { "Create agent" }}
                                </button>
                            </div>
                        </Section>
                    </form>
                </Show>
            </div>
        </Dialog>
    }
}

/// The `threadLimit` for the typed text: empty is no limit. A number out of
/// range stays, so the field keeps showing it and the browser points it out.
fn typed_limit(text: &str) -> Value {
    if text.is_empty() {
        json!(NO_THREAD_LIMIT)
    } else {
        json!(text.parse::<u64>().ok())
    }
}

struct ReviewedTemplate<'a>(&'a Value);

impl serde::Serialize for ReviewedTemplate<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut fields = serializer.serialize_map(None)?;
        for name in [
            "format",
            "version",
            "name",
            "role",
            "model",
            "instructions",
            "threadLimit",
            "toolBudget",
            "isolationMode",
            "avatar",
        ] {
            if let Some(value) = self.0.get(name) {
                fields.serialize_entry(name, value)?;
            }
        }
        fields.end()
    }
}

fn download(text: String) -> Result<(), JsValue> {
    let data = js_sys::Array::of1(&js_sys::Uint8Array::from(text.as_bytes()));
    let options = BlobPropertyBag::new();
    options.set_type("application/json");
    let blob = Blob::new_with_u8_array_sequence_and_options(&data, &options)?;
    let url = Url::create_object_url_with_blob(&blob)?;
    let anchor = document()
        .create_element("a")?
        .dyn_into::<HtmlAnchorElement>()?;
    anchor.set_href(&url);
    anchor.set_download("minarbot-agent-template.json");
    anchor.click();
    set_timeout(
        move || {
            let _ = Url::revoke_object_url(&url);
        },
        std::time::Duration::from_secs(1),
    );
    Ok(())
}

pub(super) fn export(
    agent: Agent,
    close: impl Fn() + Copy + Send + Sync + 'static,
    from_chat: bool,
) -> impl IntoView {
    let template = RwSignal::new(None::<Value>);
    let busy = RwSignal::new(false);
    let failure = RwSignal::new(String::new());
    let endpoint = StoredValue::new(crate::machine_scope::api(&format!(
        "/api/agents/{}/template",
        agent.id
    )));
    let preview = move || {
        failure.set(String::new());
        template.set(None);
        busy.set(true);
        spawn_local(async move {
            let result = api::read::<Value>(&endpoint.get_value())
                .await
                .and_then(|data| normalize(data).map_err(str::to_owned));
            if busy.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(value) => template.set(Some(value)),
                Err(message) => failure.set(message),
            }
        });
    };
    let footer = content(move || {
        (!from_chat)
            .then(|| view! { <Button label="Done" click=Callback::new(move |()| close()) /> })
    });
    view! {
        <Dialog id="agent-template-export" title=text(if from_chat { format!("{} · Export template", agent.name) } else { "Export template".into() })
          description=text(if from_chat { String::new() } else { agent.name.clone() })
          open=Signal::stored(true) on_close=close size="lg" footer=footer>
            <div class="k-page bs-root">
                <Section title="Export template">
                    <p class="k-field__hint">"Export includes the saved profile and avatar, without permissions, history, conversation files, or provider credentials. Check the instructions for sensitive information before sharing the file."</p>
                    <div class="k-row-actions">
                        <crate::system::kit::Button label=Signal::derive(move || if busy.get() { "Loading saved profile...".to_owned() } else { "Preview export template".to_owned() })
                            size="sm" disabled=busy on_click=preview />
                    </div>
                    {error(failure)}
                    {move || template.get().map(|value| {
                        let avatar = value["avatar"].as_str().map(str::to_owned);
                        let formatted = serde_json::to_string_pretty(&ReviewedTemplate(&value)).unwrap_or_default();
                        let contents = formatted.clone();
                        view! {
                            {avatar.map(|image| view! { <img class="agent-template-avatar" src=format!("data:image/png;base64,{image}") alt="Template avatar" width="64" height="64" /> })}
                            {code("File contents to download".into(),formatted)}
                            <div class="k-row-actions"><Button label="Download reviewed template" size="sm" click=Callback::new(move |()| {
                                if download(format!("{contents}\n")).is_err() { failure.set("Template could not be downloaded.".into()); }
                            }) /></div>
                        }
                    })}
                </Section>
            </div>
        </Dialog>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_belong_to_the_local_request_only() -> Result<(), String> {
        let template = json!({
            "format":"minarbot-agent", "version":1, "name":"Pipit",
            "model":"local", "instructions":"Summarize notes.", "threadLimit":2
        });
        let mut command = json!({"id":"request", "template":template, "providerInstance":"local"});
        for (key, value) in [
            ("permissionMode", json!("bypass")),
            ("modelOptions", json!({"permissionMode":"bypass"})),
        ] {
            let mut file = template.clone();
            file[key] = value;
            assert!(normalize(file).is_err());
        }
        assert!(valid_import(&command));
        assert!(import_body(&command).get("modelOptions").is_none());
        assert_eq!(typed_limit(""), json!(0));
        assert_eq!(typed_limit("33"), json!(33));
        assert_eq!(typed_limit("1.5"), Value::Null);
        for (limit, valid) in [(json!(0), true), (json!(33), false), (Value::Null, false)] {
            let mut file = template.clone();
            file["threadLimit"] = limit;
            assert_eq!(normalize(file).is_ok(), valid);
        }
        for mode in ["ask", "auto_edits", "bypass"] {
            command["permissionMode"] = json!(mode);
            assert!(valid_import(&command));
            let body = import_body(&command);
            assert_eq!(body["modelOptions"], json!({"permissionMode":mode}));
            assert_eq!(body["id"], command["id"]);
            assert_eq!(command["template"], template);
        }
        for invalid in [json!(""), json!("unexpected"), Value::Null] {
            command["permissionMode"] = invalid;
            assert!(!valid_import(&command));
        }
        Ok(())
    }
}
