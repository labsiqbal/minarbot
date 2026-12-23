//! Dictation providers and live conversation preferences.
use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::json;

const PATH: &str = "/api/voice";

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct Settings {
    provider: String,
    model: String,
    language: String,
    ready: bool,
    realtime: bool,
    voice: String,
    version: String,
    has_key: bool,
    /// The server sets the custom service; it is shown read-only.
    custom_available: bool,
    custom_model: String,
    custom_origin: String,
    custom_base_url: String,
    has_custom_key: bool,
    local_models: Vec<LocalModel>,
    voices: Vec<String>,
    live_model: String,
    live_models: Vec<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct LocalModel {
    id: String,
    name: String,
    bytes: u64,
    installed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Models {
    models: Vec<String>,
    live_models: Vec<String>,
}

#[derive(Clone, Copy)]
struct Form {
    ep: StoredValue<String>,
    settings: Query<Settings>,
    draft: RwSignal<Settings>,
    key: RwSignal<String>,
    clear_key: RwSignal<bool>,
    custom_key: RwSignal<String>,
    clear_custom_key: RwSignal<bool>,
    busy: RwSignal<bool>,
    checking: RwSignal<bool>,
    downloading: RwSignal<String>,
    models: RwSignal<Vec<String>>,
    live: RwSignal<Option<Vec<String>>>,
    error: RwSignal<String>,
    notice: RwSignal<String>,
}

fn changed_event() {
    if let Ok(event) = web_sys::Event::new("minarbot:voice-changed") {
        let _ = window().dispatch_event(&event);
    }
}

impl Form {
    fn unavailable(self) -> bool {
        self.busy.get() || self.checking.get() || self.settings.busy.get()
    }

    fn has_key(self) -> bool {
        !self.key.with(|value| value.trim().is_empty())
            || (!self.clear_key.get() && self.draft.with(|draft| draft.has_key))
    }

    /// The custom service URL the owner entered, when the server sets none.
    fn custom_url(self) -> Option<String> {
        self.draft.with(|draft| {
            (!draft.custom_available).then(|| draft.custom_base_url.trim().to_owned())
        })
    }

    /// The saved key stays only while the URL is the one it was saved with.
    fn keeps_custom_key(self) -> bool {
        !self.clear_custom_key.get()
            && self.settings.data.with(|saved| {
                saved.as_ref().is_some_and(|saved| {
                    saved.has_custom_key
                        && self
                            .draft
                            .with(|draft| draft.custom_base_url.trim() == saved.custom_base_url)
                })
            })
    }

    fn custom_configured(self) -> bool {
        self.custom_url().is_none_or(|url| !url.is_empty())
    }

    fn changed(self) -> bool {
        !self.key.with(|key| key.trim().is_empty())
            || self.clear_key.get()
            || !self.custom_key.with(|key| key.trim().is_empty())
            || self.clear_custom_key.get()
            || self.settings.data.with(|saved| {
                saved.as_ref().is_some_and(|saved| {
                    self.draft.with(|draft| {
                        (saved.provider == "custom"
                            && !saved.ready
                            && !saved.custom_origin.is_empty())
                            || draft.custom_base_url.trim() != saved.custom_base_url
                            || draft.provider != saved.provider
                            || draft.model != saved.model
                            || draft.language != saved.language
                            || draft.realtime != saved.realtime
                            || draft.voice != saved.voice
                            || draft.live_model != saved.live_model
                    })
                })
            })
    }

    fn check(self, automatic: bool) {
        self.check_provider(
            self.draft.with_untracked(|draft| draft.provider.clone()),
            automatic,
        );
    }

    fn check_provider(self, provider: String, automatic: bool) {
        if !matches!(provider.as_str(), "openai" | "custom")
            || (provider == "openai" && !self.has_key())
            || (provider == "custom" && !untrack(move || self.custom_configured()))
            || self.checking.get_untracked()
        {
            return;
        }
        self.checking.set(true);
        if !automatic {
            self.error.set(String::new());
            self.notice.set(String::new());
        }
        let mut body = json!({"provider": provider});
        let key = self.key.get_untracked().trim().to_owned();
        if provider == "openai" {
            if !key.is_empty() {
                body["apiKey"] = json!(key);
            } else if self.clear_key.get_untracked() {
                body["apiKey"] = json!("");
            }
        } else if let Some(url) = untrack(move || self.custom_url()) {
            body["baseUrl"] = json!(url);
            self.custom_key_into(&mut body);
        }
        let path = format!("{}/models", self.ep.get_value());
        spawn_local(async move {
            let result = api::post::<Models>(&path, &body).await;
            match result {
                Ok(result) => {
                    let count = result.models.len();
                    if self
                        .draft
                        .try_with_untracked(|draft| draft.provider == provider)
                        == Some(true)
                    {
                        // Only replace the suggested default, never a model
                        // the owner entered manually or already saved.
                        if provider == "openai"
                            && self.settings.data.try_with_untracked(|saved| {
                                saved.as_ref().is_some_and(|s| s.provider != "openai")
                            }) == Some(true)
                        {
                            if let Some(first) = result.models.first() {
                                self.draft.try_update(|draft| {
                                    if draft.model == "gpt-transcribe"
                                        && !result.models.contains(&draft.model)
                                    {
                                        draft.model.clone_from(first);
                                    }
                                });
                            }
                        }
                        self.models.try_set(result.models);
                    }
                    if provider == "openai" {
                        if let Some(first) = result.live_models.first() {
                            self.draft.try_update(|draft| {
                                if !result.live_models.contains(&draft.live_model) {
                                    draft.live_model.clone_from(first);
                                }
                            });
                        }
                        self.live.try_set(Some(result.live_models));
                    }
                    if !automatic {
                        let live_count = self
                            .live
                            .try_get_untracked()
                            .flatten()
                            .map_or(0, |v| v.len());
                        self.notice.try_set(if provider == "openai" {
                            format!("Connected. Transcription models available: {count}. Live models available: {live_count}.")
                        } else if count == 0 {
                            "Connected. No models were listed; enter a model name below.".into()
                        } else {
                            format!("Connected. {count} transcription models available.")
                        });
                    }
                }
                Err(message) => {
                    self.error.try_set(message);
                    if provider == "openai" {
                        self.live.try_set(Some(Vec::new()));
                    }
                }
            }
            self.checking.try_set(false);
        });
    }

    fn custom_key_into(self, body: &mut serde_json::Value) {
        let key = self.custom_key.get_untracked().trim().to_owned();
        if !key.is_empty() {
            body["customKey"] = json!(key);
        } else if self.clear_custom_key.get_untracked() {
            body["customKey"] = json!("");
        }
    }

    fn save(self) {
        if self.unavailable() || self.settings.data.with_untracked(Option::is_none) {
            return;
        }
        let draft = self.draft.get_untracked();
        let mut body = json!({
            "provider": draft.provider, "model": draft.model.trim(),
            "language": draft.language,
            "realtime": draft.realtime, "voice": draft.voice, "liveModel":draft.live_model, "version": draft.version,
        });
        let key = self.key.get_untracked().trim().to_owned();
        if !key.is_empty() {
            body["apiKey"] = json!(key);
        } else if self.clear_key.get_untracked() {
            body["apiKey"] = json!("");
        }
        if let Some(url) = untrack(move || self.custom_url()) {
            body["baseUrl"] = json!(url);
            self.custom_key_into(&mut body);
        }
        self.busy.set(true);
        self.error.set(String::new());
        self.notice.set(String::new());
        let path = self.ep.get_value();
        spawn_local(async move {
            match api::post::<Settings>(&path, &body).await {
                Ok(saved) => {
                    self.settings.data.try_set(Some(saved));
                    self.key.try_set(String::new());
                    self.clear_key.try_set(false);
                    self.custom_key.try_set(String::new());
                    self.clear_custom_key.try_set(false);
                    self.notice.try_set("Voice settings saved.".into());
                    changed_event();
                }
                Err(message) => {
                    self.error.try_set(message);
                }
            }
            self.busy.try_set(false);
        });
    }

    fn download(self) {
        if self.unavailable() {
            return;
        }
        let model = self.draft.with_untracked(|draft| draft.model.clone());
        self.busy.set(true);
        self.downloading.set(model.clone());
        self.error.set(String::new());
        self.notice.set(String::new());
        let path = format!("{}/download", self.ep.get_value());
        spawn_local(async move {
            match api::post::<Settings>(&path, &json!({"model": model})).await {
                Ok(saved) => {
                    // Installing a model does not discard the owner's unsaved choices.
                    self.draft.try_update(|draft| {
                        draft.local_models = saved.local_models;
                    });
                    self.notice
                        .try_set("Model downloaded. Save settings to use it.".into());
                    changed_event();
                }
                Err(message) => {
                    self.error.try_set(message);
                }
            }
            self.downloading.try_set(String::new());
            self.busy.try_set(false);
        });
    }

    fn select_provider(self, provider: String) {
        self.models.set(Vec::new());
        self.error.set(String::new());
        self.notice.set(String::new());
        self.draft.update(|draft| {
            draft.model = match provider.as_str() {
                "local" => draft
                    .local_models
                    .iter()
                    .find(|model| model.installed)
                    .or_else(|| draft.local_models.first())
                    .map(|m| m.id.clone())
                    .unwrap_or_default(),
                "custom" => draft.custom_model.clone(),
                "openai" => "gpt-transcribe".into(),
                _ => String::new(),
            };
            draft.provider = provider;
        });
        self.check(true);
    }
}

fn local_models(form: Form) -> impl IntoView {
    let selected = Signal::derive(move || form.draft.with(|draft| draft.model.clone()));
    let installed = move || {
        form.draft.with(|draft| {
            draft
                .local_models
                .iter()
                .any(|m| m.id == draft.model && m.installed)
        })
    };
    view! {
        <div class="k-stack" hidden=move || form.draft.with(|draft| draft.provider != "local")>
            <Field label="Local model" name="voice-local-model" hint="Minarbot downloads the model once and transcribes on the server, even when offline.">
                <Select name="voice-local-model" value=selected
                    options=Signal::derive(move || form.draft.with(|draft| draft.local_models.iter().map(|model| {
                        let size = model.bytes as f64 / 1_000_000.0;
                        (model.id.clone(), format!("{} · {size:.0} MB{}", model.name, if model.installed { " · Installed" } else { "" }))
                    }).collect()))
                    disabled=Signal::derive(move || form.unavailable())
                    change=Callback::new(move |value| form.draft.update(|draft| draft.model = value)) />
            </Field>
            <div class="k-inline">
                <Button label="Download model" icon="download" busy=Signal::derive(move || !form.downloading.with(String::is_empty))
                    disabled=Signal::derive(move || form.unavailable() || installed() || selected.with(String::is_empty))
                    click=UiAction::new(move |()| form.download()) />
                <span class="settings-fact" role="status">{move || {
                    if !form.downloading.with(String::is_empty) { "Downloading to this machine…" }
                    else if installed() { "Installed on this machine" }
                    else { "Download before saving" }
                }}</span>
            </div>
        </div>
    }
}

fn custom_service(form: Form) -> impl IntoView {
    let stale = move || {
        form.settings.data.with(|saved| {
            saved.as_ref().is_some_and(|saved| {
                saved.provider == "custom" && !saved.ready && !saved.custom_origin.is_empty()
            })
        })
    };
    let edited = move |event| {
        form.models.set(Vec::new());
        form.notice.set(String::new());
        event
    };
    view! {
        <div class="k-alert is-info" hidden=move || !form.draft.with(|draft| draft.custom_available) && !stale()>
            <div class="k-alert__body"><div class="k-alert__text">
                {move || form.draft.with(|draft| if stale() {
                    format!("The transcription service changed. Review {} and save to start using it.", draft.custom_origin)
                } else {
                    format!("Uses the transcription service configured for Minarbot: {}", draft.custom_origin)
                })}
            </div></div>
        </div>
        <div class="k-stack" hidden=move || form.draft.with(|draft| draft.custom_available)>
            <Field label="Base URL" name="voice-base-url">
                <input class="k-input" id="voice-base-url" type="url" inputmode="url" autocomplete="off" autocapitalize="none"
                    spellcheck="false" maxlength="2048" placeholder="https://api.example.com/v1" disabled=move || form.unavailable()
                    prop:value=move || form.draft.with(|draft| draft.custom_base_url.clone())
                    on:input=move |event| {
                        let value = event_target_value(&edited(event));
                        form.draft.update(|draft| draft.custom_base_url = value);
                    } />
            </Field>
            <Field label="API key" name="voice-custom-key" optional=true>
                <input class="k-input" id="voice-custom-key" type="password" autocomplete="new-password"
                    autocapitalize="none" spellcheck="false" maxlength="512" disabled=move || form.unavailable()
                    placeholder=move || if form.keeps_custom_key() { "Key saved" } else { "" }
                    prop:value=form.custom_key on:input=move |event| {
                        let value = event_target_value(&edited(event));
                        form.custom_key.set(value);
                        form.clear_custom_key.set(false);
                    } />
            </Field>
            <div class="k-inline" hidden=move || !form.draft.with(|draft| draft.has_custom_key)>
                <Button label="Clear saved key" size="sm" disabled=Signal::derive(move || form.unavailable() || form.clear_custom_key.get())
                    click=UiAction::new(move |()| {
                        form.custom_key.set(String::new());
                        form.clear_custom_key.set(true);
                        form.notice.set("Key will be removed when you save settings.".into());
                    }) />
            </div>
        </div>
    }
}

fn remote_provider(form: Form) -> impl IntoView {
    let openai = move || form.draft.with(|draft| draft.provider == "openai");
    view! {
        <div class="k-stack" hidden=move || form.draft.with(|draft| !matches!(draft.provider.as_str(), "openai" | "custom"))>
            <div class="k-stack" hidden=openai>{custom_service(form)}</div>
            <Field label="Transcription model" name="voice-model" hint="Available models are discovered when the provider connects. You can also enter a model name.">
                <input class="k-input" id="voice-model" list="voice-model-options" autocomplete="off" autocapitalize="none" aria-describedby="voice-model-hint"
                    spellcheck="false" maxlength="160" disabled=move || form.unavailable()
                    prop:value=move || form.draft.with(|draft| draft.model.clone())
                    on:input=move |event| form.draft.update(|draft| draft.model = event_target_value(&event)) />
                <datalist id="voice-model-options">
                    {move || form.models.get().into_iter().map(|model| view! { <option value=model></option> }).collect_view()}
                </datalist>
            </Field>
            <div class="k-inline" hidden=openai>
                <Button label="Test connection" busy=form.checking
                    disabled=Signal::derive(move || form.unavailable() || (openai() && !form.has_key()) || (!openai() && !form.custom_configured()))
                    click=UiAction::new(move |()| form.check(false)) />
            </div>
        </div>
    }
}

fn openai_key(form: Form) -> impl IntoView {
    view! {
        <Section title="OpenAI connection">
            <div class="k-stack">
                <Field label="OpenAI API key" name="voice-api-key" hint="Used by OpenAI transcription and GPT-Live. Minarbot encrypts the key on the server. Leave blank to keep the saved key.">
                    <input class="k-input" id="voice-api-key" type="password" autocomplete="new-password" aria-describedby="voice-api-key-hint"
                        autocapitalize="none" spellcheck="false" maxlength="512" disabled=move || form.unavailable()
                        placeholder=move || if form.draft.with(|draft| draft.has_key) && !form.clear_key.get() { "Key saved" } else { "Paste your API key" }
                        prop:value=form.key on:input=move |event| {
                            form.key.set(event_target_value(&event));
                            form.clear_key.set(false);
                            form.live.set(None);
                        } />
                </Field>
                <div class="k-inline" hidden=move || !form.draft.with(|draft| draft.has_key)>
                    <Button label="Clear saved key" size="sm" disabled=Signal::derive(move || form.unavailable() || form.clear_key.get())
                        click=UiAction::new(move |()| {
                            form.key.set(String::new());
                            form.clear_key.set(true);
                            form.draft.update(|draft| {
                                draft.realtime = false;
                                if draft.provider == "openai" {
                                    draft.provider = "off".into();
                                    draft.model.clear();
                                }
                            });
                            form.notice.set("Key will be removed when you save settings.".into());
                        }) />
                </div>
                <div class="k-inline">
                    <Button label="Test OpenAI connection" busy=form.checking
                        disabled=Signal::derive(move || form.unavailable() || !form.has_key())
                        click=UiAction::new(move |()| form.check_provider("openai".into(), false)) />
                </div>
            </div>
        </Section>
    }
}

fn live_conversation(form: Form) -> impl IntoView {
    let available = move || {
        form.has_key()
            && !form
                .live
                .with(|models| models.as_ref().is_some_and(Vec::is_empty))
    };
    view! {
        <Section title="Live conversation">
            <div class="k-card">
                <Row title="GPT-Live" meta=Box::new(move || view! { {move || {
                    if !form.has_key() { "Add an OpenAI API key to talk with Minarbot in real time.".into() }
                    else if !available() { "Live conversation is unavailable. Test the OpenAI connection to check access.".into() }
                    else { form.draft.with(|draft| format!("Talk to your agent using {}. OpenAI bills voice calls separately.", draft.live_model)) }
                }} }.into_any()) trailing=Box::new(move || view! {
                    <Switch label="GPT-Live" checked=Signal::derive(move || form.draft.with(|draft| draft.realtime))
                        disabled=Signal::derive(move || form.unavailable() || (!available() && !form.draft.with(|draft| draft.realtime)))
                        change=Callback::new(move |value| form.draft.update(|draft| draft.realtime = value)) />
                }.into_any()) />
                <div class="k-row" hidden=move || !form.draft.with(|draft| draft.realtime)>
                    <div class="k-row__main"><span class="k-row__text"><label class="k-row__title" for="voice-live-model">"Live model"</label></span></div>
                    <span class="k-row__trailing voice-settings__voice">
                        <Select name="voice-live-model" value=Signal::derive(move || form.draft.with(|draft| draft.live_model.clone()))
                            options=Signal::derive(move || form.live.get().filter(|list| !list.is_empty())
                                .unwrap_or_else(|| form.draft.with(|draft| draft.live_models.clone()))
                                .into_iter().map(|model| (model.clone(), model)).collect())
                            disabled=Signal::derive(move || form.unavailable())
                            change=Callback::new(move |value| form.draft.update(|draft| draft.live_model = value)) />
                    </span>
                </div>
                <div class="k-row" hidden=move || !form.draft.with(|draft| draft.realtime)>
                    <div class="k-row__main"><span class="k-row__text"><label class="k-row__title" for="voice-live-voice">"Voice"</label></span></div>
                    <span class="k-row__trailing voice-settings__voice">
                        <Select name="voice-live-voice" value=Signal::derive(move || form.draft.with(|draft| draft.voice.clone()))
                            options=Signal::derive(move || form.draft.with(|draft| draft.voices.iter().map(|voice| (voice.clone(), voice.clone())).collect()))
                            disabled=Signal::derive(move || form.unavailable())
                            change=Callback::new(move |value| form.draft.update(|draft| draft.voice = value)) />
                    </span>
                </div>
            </div>
        </Section>
    }
}

pub fn panel() -> impl IntoView {
    let ep = crate::settings::endpoint(PATH);
    let general_url = StoredValue::new(crate::settings::target_url(
        "/settings/general",
        &crate::router::settings_return(&crate::router::current()),
        crate::settings::remote_id().as_deref().unwrap_or(""),
    ));
    let settings = query::<Settings>(move || ep.get_value());
    let form = Form {
        ep,
        settings,
        draft: RwSignal::new(Settings::default()),
        key: RwSignal::new(String::new()),
        clear_key: RwSignal::new(false),
        custom_key: RwSignal::new(String::new()),
        clear_custom_key: RwSignal::new(false),
        busy: RwSignal::new(false),
        checking: RwSignal::new(false),
        downloading: RwSignal::new(String::new()),
        models: RwSignal::new(Vec::new()),
        live: RwSignal::new(None),
        error: RwSignal::new(String::new()),
        notice: RwSignal::new(String::new()),
    };
    Effect::new(move |_| {
        if let Some(saved) = settings.data.get() {
            form.draft.set(saved);
            untrack(move || form.check(true));
        }
    });
    let reload = UiAction::new(move |()| {
        form.error.set(String::new());
        settings.reload.run(());
    });
    let save_disabled = move || {
        let configured = form.custom_configured();
        form.unavailable()
            || !form.changed()
            || form.draft.with(|draft| {
                if draft.provider == "local" {
                    !draft
                        .local_models
                        .iter()
                        .any(|model| model.id == draft.model && model.installed)
                } else if draft.provider == "openai" {
                    !form.has_key() || draft.model.trim().is_empty()
                } else {
                    draft.provider == "custom" && (!configured || draft.model.trim().is_empty())
                }
            })
    };
    view! {
        <div class="k-page bs-root voice-settings">
            <header class="k-page-head"><div class="k-page-head__text"><h1 tabindex="-1">"Voice"</h1>
                <p>"Dictate a message or talk to your agent."</p>
            </div></header>
            <ErrorNotice error=settings.error.into() retry=reload label="Reload voice settings" />
            <Show when=move || settings.data.with(Option::is_none) && settings.error.with(String::is_empty)>
                <Loading label="Loading voice settings…" />
            </Show>
            <Show when=move || settings.data.with(Option::is_some)>
                <form class="k-stack" on:submit=move |event| {
                    event.prevent_default();
                    if !save_disabled() { form.save(); }
                }>
                    <Section title="Dictation">
                        <div class="k-stack">
                            <Field label="Transcription provider" name="voice-provider">
                                <Select name="voice-provider" value=Signal::derive(move || form.draft.with(|draft| draft.provider.clone()))
                                    options=Signal::stored(vec![("off".into(), "Off".into()), ("local".into(), "Local · Whisper".into()), ("openai".into(), "OpenAI".into()), ("custom".into(), "Custom service".into())])
                                    disabled=Signal::derive(move || form.unavailable())
                                    change=Callback::new(move |value| form.select_provider(value)) />
                            </Field>
                            {local_models(form)}
                            {remote_provider(form)}
                            <div hidden=move || form.draft.with(|draft| draft.provider == "off")>
                                <Field label="Language" name="voice-language">
                                    <Select name="voice-language" value=Signal::derive(move || form.draft.with(|draft| draft.language.clone()))
                                        options=Signal::stored(vec![("auto".into(), "Detect automatically".into()), ("id".into(), "Bahasa Indonesia".into()), ("en".into(), "English".into())])
                                        disabled=Signal::derive(move || form.unavailable())
                                        change=Callback::new(move |value| form.draft.update(|draft| draft.language = value)) />
                                </Field>
                            </div>
                        </div>
                    </Section>
                    {openai_key(form)}
                    {live_conversation(form)}
                    <ErrorNotice error=form.error.into() retry=reload label="Reload saved settings" />
                    <p class="settings-fact" role="status" hidden=move || form.notice.with(String::is_empty)>{form.notice}</p>
                    <div class="k-inline">
                        <Button label="Save voice settings" variant="primary" submit=true busy=Signal::derive(move || form.busy.get() && form.downloading.with(String::is_empty)) disabled=Signal::derive(save_disabled) />
                        <span class="settings-fact" hidden=move || !form.changed()>"Unsaved changes"</span>
                    </div>
                </form>
                <Section title="Read aloud">
                    <div class="k-card"><Row title="Listen to agent replies" meta=Box::new(|| "Choose a local browser voice in General settings.".into_any())
                        trailing=Box::new(move || view! { <a class="k-btn k-btn--sm k-btn--secondary" href=general_url.get_value()>"Open General"</a> }.into_any()) />
                    </div>
                </Section>
            </Show>
        </div>
    }
}
