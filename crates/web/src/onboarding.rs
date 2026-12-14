use crate::api;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderInstance {
    id: String,
    display_name: String,
    kind: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    installed: bool,
    #[serde(default)]
    auth: Auth,
    #[serde(default)]
    models: Vec<Model>,
}

#[derive(Deserialize, Default)]
struct Auth {
    status: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Clone, Deserialize)]
struct Model {
    id: String,
    #[serde(default, alias = "label")]
    name: Option<String>,
}

#[derive(Deserialize)]
struct ProviderInstances {
    providers: Vec<ProviderInstance>,
}

#[cfg(feature = "workspace")]
#[derive(Deserialize)]
struct ProviderModelsResponse {
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    catalog: Vec<Model>,
}

#[cfg_attr(not(feature = "workspace"), allow(dead_code))]
#[derive(Clone, PartialEq)]
pub(crate) struct Connection {
    pub(crate) value: String,
    pub(crate) label: String,
    pub(crate) kind: String,
    pub(crate) model: String,
    pub(crate) ready: bool,
    pub(crate) reason: String,
}

#[cfg_attr(not(feature = "workspace"), allow(dead_code))]
fn ready(instance: &ProviderInstance) -> bool {
    instance.enabled
        && instance.installed
        && match instance.kind.as_str() {
            "pi" | "opencode" | "qwen" => instance.auth.status != "unauthenticated",
            _ => instance.auth.status == "authenticated",
        }
}

#[cfg_attr(not(feature = "workspace"), allow(dead_code))]
pub(crate) async fn connections() -> Result<(Vec<Connection>, Option<String>), String> {
    let response = api::read::<ProviderInstances>("/api/provider-instances").await?;
    let entries = response
        .providers
        .into_iter()
        .map(|instance| {
            let is_ready = ready(&instance);
            let reason = if !instance.enabled {
                "Disabled".into()
            } else if !instance.installed {
                "Provider is not installed".into()
            } else if !is_ready {
                instance
                    .auth
                    .reason
                    .unwrap_or_else(|| "Sign in required".into())
            } else {
                String::new()
            };
            Connection {
                value: format!("instance:{}", instance.id),
                label: instance.display_name,
                kind: instance.kind,
                model: instance
                    .models
                    .first()
                    .map(|model| model.id.clone())
                    .unwrap_or_else(|| "default".into()),
                ready: is_ready,
                reason,
            }
        })
        .collect::<Vec<_>>();
    let automatic = entries
        .iter()
        .find(|entry| entry.ready)
        .map(|entry| entry.value.clone());
    Ok((entries, automatic))
}

#[cfg(feature = "workspace")]
pub fn page(_error_icon: String) -> impl leptos::IntoView {
    use crate::{
        agent_profile,
        connection_ui::{Button, ErrorNotice, UiAction},
        projects, provider_instances,
        shell::Directory,
        video_hints::{self, HintTopic},
        workspace,
        workspace_route::VULP_AGENT_ID,
    };
    use leptos::{prelude::*, task::spawn_local};
    use serde_json::{json, Value};

    // Preserve recovery if an in-progress legacy agent creation exists in sessionStorage.
    let pending_legacy = window()
        .session_storage()
        .ok()
        .flatten()
        .is_some_and(|storage| {
            storage
                .get_item("minarbot-agent-creation")
                .ok()
                .flatten()
                .is_some()
        });
    let step = RwSignal::new(if pending_legacy { 1 } else { 0 });
    let legacy_mode = RwSignal::new(pending_legacy);
    let provider = RwSignal::new(String::new());
    let legacy_agent = RwSignal::new(String::new());

    let directory = use_context::<ReadSignal<Option<Result<Directory, String>>>>();
    let initial_guide = directory.and_then(|d| {
        d.with_untracked(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|dir| dir.guide.clone())
        })
    });
    let cos_name = RwSignal::new(
        initial_guide
            .as_ref()
            .map(|g| g.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Vulp".to_owned()),
    );
    let cos_role = RwSignal::new(
        initial_guide
            .as_ref()
            .map(|g| g.role.clone())
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| "Chief of Staff".to_owned()),
    );
    let cos_instructions = RwSignal::new(
        initial_guide
            .as_ref()
            .map(|g| g.profile.instructions.clone())
            .unwrap_or_default(),
    );
    let cos_revision = RwSignal::new(initial_guide.as_ref().map_or(1u64, |g| g.revision));

    let models: RwSignal<Vec<Model>> = RwSignal::new(Vec::new());
    let models_loading = RwSignal::new(false);
    let selected_model = RwSignal::new(String::new());
    let saving = RwSignal::new(false);
    let save_error = RwSignal::new(String::new());
    let active_hint = video_hints::HintPopup::new();

    let heading = NodeRef::<leptos::html::H2>::new();
    Effect::watch(
        move || step.get(),
        move |_, _, _| {
            request_animation_frame(move || {
                if let Some(heading) = heading.get_untracked() {
                    let _ = heading.focus();
                    heading.scroll_into_view();
                }
            });
        },
        false,
    );

    let load_step_two = move |provider_id: String| {
        models_loading.set(true);
        save_error.set(String::new());
        models.set(Vec::new());
        selected_model.set(String::new());
        spawn_local(async move {
            // Refresh guide metadata so revision & instructions are always current.
            if let Ok(dir) = api::read::<Directory>("/api/agents").await {
                if let Some(g) = dir.guide {
                    if !g.name.trim().is_empty()
                        && cos_name.try_get_untracked().as_deref() == Some("Vulp")
                    {
                        cos_name.try_set(g.name);
                    }
                    if !g.role.trim().is_empty() {
                        cos_role.try_set(g.role);
                    }
                    cos_instructions.try_set(g.profile.instructions);
                    cos_revision.try_set(g.revision);
                }
            }
            let endpoint = format!("/api/provider-instances/{provider_id}/models");
            match api::read::<ProviderModelsResponse>(&endpoint).await {
                Ok(resp) => {
                    let catalog_labels: std::collections::HashMap<String, Option<String>> = resp
                        .catalog
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone()))
                        .collect();
                    let list: Vec<Model> = if !resp.models.is_empty() {
                        resp.models
                            .into_iter()
                            .map(|id| {
                                let name = catalog_labels.get(&id).cloned().flatten();
                                Model { id, name }
                            })
                            .collect()
                    } else {
                        resp.catalog
                    };
                    if let Some(first) = list.first() {
                        selected_model.try_set(first.id.clone());
                    }
                    models.try_set(list);
                }
                Err(err) => {
                    save_error.try_set(err);
                }
            }
            models_loading.try_set(false);
        });
    };

    let next = Callback::new(move |id: String| {
        provider.set(id.clone());
        legacy_mode.set(false);
        step.set(1);
        load_step_two(id);
    });

    let refresh_directory = use_context::<crate::shell::DirectoryRefresh>();
    let finish_chief_of_staff = UiAction::new(move |()| {
        if saving.get_untracked() {
            return;
        }
        let chosen_name = cos_name.get_untracked().trim().to_owned();
        if chosen_name.is_empty() {
            save_error.set("Give your Chief of Staff a name.".into());
            return;
        }
        let chosen_provider = provider.get_untracked().trim().to_owned();
        if chosen_provider.is_empty() {
            save_error.set("Select a provider first.".into());
            return;
        }
        let chosen_model = selected_model.get_untracked().trim().to_owned();
        if chosen_model.is_empty() {
            save_error.set("Choose a model for your Chief of Staff.".into());
            return;
        }
        saving.set(true);
        save_error.set(String::new());
        let role = cos_role.get_untracked();
        let instructions = cos_instructions.get_untracked();
        let revision = cos_revision.get_untracked();
        spawn_local(async move {
            let body = json!({
                "revision": revision,
                "name": chosen_name,
                "role": role,
                "instructions": instructions,
                "providerInstance": chosen_provider,
                "model": chosen_model,
                "modelOptions": {}
            });
            match api::command::<Value>(&format!("/api/agents/{VULP_AGENT_ID}/edit"), body).await {
                Ok(_) => {
                    if let Some(refresh) = refresh_directory {
                        refresh.0.try_run(());
                    }
                    let href =
                        crate::workspace_route::agent_path(VULP_AGENT_ID, Some(&chosen_name));
                    crate::router::open(&href);
                }
                Err(err) => {
                    save_error.try_set(err);
                    saving.try_set(false);
                }
            }
        });
    });

    // Legacy recovery wiring for `minarbot-agent-creation` session drafts.
    let legacy_setup = agent_profile::Setup {
        provider,
        back: UiAction::new(move |()| {
            legacy_mode.set(false);
            step.set(0);
        }),
        created: Callback::new(move |created: Value| {
            if let Some(id) = created["id"]
                .as_str()
                .filter(|id| crate::workspace_route::valid_id(id))
            {
                legacy_agent.set(id.to_owned());
                step.set(2);
            }
        }),
    };
    let back_to_legacy = UiAction::new(move |()| step.set(1));
    let skip_legacy = UiAction::new(move |()| {
        crate::router::open(&format!("/agents/{}", legacy_agent.get_untracked()))
    });

    let live_name = Memo::new(move |_| {
        let trimmed = cos_name.get().trim().to_owned();
        if trimmed.is_empty() {
            "Vulp".to_owned()
        } else {
            trimmed
        }
    });

    view! {
        <main class="chat page-view bs-root"><div class="page-scroll">
            <div class="first-run" class:first-run--provider=move || step.get() == 0>
                <div class="first-run__brand">
                    {vulpine_crest()}
                    {workspace::heading("Set up Minarbot".into(), String::new())}
                </div>
                <ol class="first-run__steps" aria-label="Setup progress">
                    {[(0, "Provider"), (1, "Chief of Staff")].into_iter().map(|(index, label)| view! {
                        <li class="first-run__step" class:is-active=move || step.get() == index
                            class:is-done=move || { step.get() > index } aria-current=move || (step.get() == index).then_some("step")>
                            <span class="first-run__icon" aria-hidden="true">{index + 1}</span><strong>{label}</strong>
                        </li>
                    }).collect_view()}
                </ol>
                <header class="first-run__heading">
                    <p class="first-run__status">{move || {
                        if legacy_mode.get() {
                            format!("Step {} of 3", step.get() + 1)
                        } else {
                            format!("Step {} of 2", step.get().min(1) + 1)
                        }
                    }}</p>
                    <h2 node_ref=heading tabindex="-1">{move || match (step.get(), legacy_mode.get()) {
                        (0, _) => "Connect a provider",
                        (1, true) => "Create your agent",
                        (1, false) => "Meet your Chief of Staff",
                        _ => "Set up a project",
                    }}</h2>
                    <p>{move || match (step.get(), legacy_mode.get()) {
                        (0, _) => "Choose the provider your Chief of Staff will use.",
                        (1, true) => "Give your agent a name and tell it what to do.",
                        (1, false) => "Your single right-hand agent. Name them anything — they create specialist agents, set up projects, and configure Minarbot for you.",
                        _ => "Bring folders and agents together. You can do this later.",
                    }}</p>
                </header>

                <section hidden=move || step.get() != 0 aria-label="Connect a provider">
                    {provider_instances::setup_panel(Some(next))}
                </section>

                <Show when=move || step.get() == 1 && !legacy_mode.get()>
                    <section class="first-run__cos" aria-label="Meet your Chief of Staff">
                        <ErrorNotice error=save_error.into() />
                        <div class="first-run__cos-card">
                            <div class="first-run__cos-identity">
                                <span class="first-run__cos-avatar" aria-hidden="true">
                                    {move || crate::mascot::face(&live_name.get())}
                                </span>
                                <div class="first-run__cos-fields">
                                    <label class="k-field">
                                        <span class="k-field__label">"Chief of Staff name"</span>
                                        <input class="k-input" id="cos-name" type="text" maxlength="40"
                                            aria-label="Chief of Staff name"
                                            prop:value=cos_name
                                            disabled=saving
                                            on:input=move |ev| {
                                                save_error.set(String::new());
                                                cos_name.set(event_target_value(&ev));
                                            } />
                                    </label>
                                    <label class="k-field">
                                        <span class="k-field__label">"Model"</span>
                                        <crate::connection_ui::Select
                                            name="model"
                                            label="Model"
                                            value=selected_model.into()
                                            disabled=Signal::derive(move || saving.get() || models_loading.get())
                                            options=Signal::derive(move || {
                                                let list = models.get();
                                                if list.is_empty() {
                                                    vec![(
                                                        String::new(),
                                                        if models_loading.get() {
                                                            "Loading models...".to_owned()
                                                        } else {
                                                            "Choose a model".to_owned()
                                                        },
                                                    )]
                                                } else {
                                                    list.into_iter()
                                                        .map(|m| {
                                                            let label = m.name.unwrap_or_else(|| m.id.clone());
                                                            (m.id, label)
                                                        })
                                                        .collect()
                                                }
                                            })
                                            change=Callback::new(move |value| selected_model.set(value)) />
                                    </label>
                                </div>
                            </div>
                        </div>

                        <div class="first-run__caps">
                            <div class="first-run__caps-head">
                                <span>"What "<strong>{move || live_name.get()}</strong>" can do · click any card to preview"</span>
                                <button type="button" class="first-run__tour-btn"
                                    on:click=move |_| active_hint.open(HintTopic::Tour)>
                                    <span aria-hidden="true">"▶"</span><span>"2-min tour"</span>
                                </button>
                            </div>
                            <div class="first-run__caps-grid">
                                {video_hints::CAPABILITY_HINTS.iter().copied().map(|item| {
                                    view! {
                                        <button type="button" class="first-run__cap-card"
                                            on:click=move |_| active_hint.open(item.topic)>
                                            <span class="first-run__cap-play" aria-hidden="true">"▶"</span>
                                            <span class="first-run__cap-text">
                                                <strong>{item.card_title}</strong>
                                                <span>{item.card_sub}</span>
                                            </span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>

                        <footer class="first-run__actions">
                            <Button label="Back" variant="secondary" disabled=saving
                                click=UiAction::new(move |()| step.set(0)) />
                            <button type="button" class="k-btn k-btn--primary k-btn--md"
                                class:is-busy=saving
                                disabled=move || saving.get() || models_loading.get() || selected_model.with(String::is_empty)
                                on:click=move |_| finish_chief_of_staff.run(())>
                                {move || format!("Start chatting with {}", live_name.get())}
                            </button>
                        </footer>
                    </section>
                </Show>

                <Show when=move || legacy_mode.get() && step.get() == 1>
                    <section aria-label="Create your agent">
                        {agent_profile::setup_form(legacy_setup)}
                    </section>
                </Show>
                <Show when=move || legacy_mode.get() && step.get() == 2>
                    <section aria-label="Set up a project">
                        {move || projects::management::setup_form(legacy_agent.get_untracked(), back_to_legacy, skip_legacy)}
                    </section>
                </Show>
            </div>
            {active_hint.modal()}
        </div></main>
    }
}

#[cfg(feature = "workspace")]
fn vulpine_crest() -> impl leptos::IntoView {
    use leptos::prelude::*;
    view! {
        <svg class="brand-crest" width="36" height="36" viewBox="0 0 64 64" aria-hidden="true">
            <defs>
                <linearGradient id="vulpine-crown-onboarding" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stop-color="#F58D5C" />
                    <stop offset="48%" stop-color="#F27438" />
                    <stop offset="100%" stop-color="#D85A21" />
                </linearGradient>
            </defs>
            <rect x="1.5" y="1.5" width="61" height="61" rx="15" fill="#161311" stroke="#3B2B23" stroke-width="1.5" />
            <path d="M13.7 35C19 33.6 24.9 35.3 28.2 39.2L32 50.7L35.8 39.2C39.1 35.3 45 33.6 50.3 35C46.7 42.6 39.7 48.2 32 50.7C24.3 48.2 17.3 42.6 13.7 35Z" fill="#FFF3EA" />
            <path d="M32 23C28 23 22.9 17.1 16.5 12.6C14.2 20.5 13.4 27.7 13.9 33.1C19.6 30.6 25.6 31.6 29.1 36L32 46.7L34.9 36C38.4 31.6 44.4 30.6 50.1 33.1C50.6 27.7 49.8 20.5 47.5 12.6C41.1 17.1 36 23 32 23Z" fill="url(#vulpine-crown-onboarding)" />
            <path d="M18.4 17.8C17.6 22.2 17.4 26 17.9 29C20.4 28 22.9 27.9 25.3 28.5C23.2 24.3 20.7 20.5 18.4 17.8ZM45.6 17.8C46.4 22.2 46.6 26 46.1 29C43.6 28 41.1 27.9 38.7 28.5C40.8 24.3 43.3 20.5 45.6 17.8ZM29.8 47.4L32 50.8L34.2 47.4L32 46.2Z" fill="#161311" />
            <path class="mascot-anim--blink" d="M19.6 33.3C22.4 32.9 25.6 34.1 27.5 36.5C24.6 36.6 21.8 35.5 19.6 33.3ZM44.4 33.3C41.6 32.9 38.4 34.1 36.5 36.5C39.4 36.6 42.2 35.5 44.4 33.3Z" fill="#FFF3EA" />
        </svg>
    }
}
