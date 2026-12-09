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

#[derive(Deserialize)]
struct Model {
    id: String,
}

#[derive(Deserialize)]
struct ProviderInstances {
    providers: Vec<ProviderInstance>,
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
        && (!matches!(
            instance.kind.as_str(),
            "codex" | "claude" | "antigravity" | "openai-compatible"
        ) || instance.auth.status == "authenticated")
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
            } else if instance.auth.status != "authenticated"
                && matches!(
                    instance.kind.as_str(),
                    "codex" | "claude" | "antigravity" | "openai-compatible"
                )
            {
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
    use crate::{agent_profile, connection_ui::UiAction, projects, provider_instances, workspace};
    use leptos::prelude::*;
    use serde_json::Value;

    // Resume uncertain creation in the shared form, including its recovery controls.
    let pending = window()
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
    let step = RwSignal::new(if pending { 1 } else { 0 });
    let agent_started = RwSignal::new(pending);
    let provider = RwSignal::new(String::new());
    let agent = RwSignal::new(String::new());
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
    let next = Callback::new(move |id: String| {
        provider.set(id);
        agent_started.set(true);
        step.set(1);
    });
    let setup = agent_profile::Setup {
        provider,
        back: UiAction::new(move |()| step.set(0)),
        created: Callback::new(move |created: Value| {
            if let Some(id) = created["id"]
                .as_str()
                .filter(|id| crate::workspace_route::valid_id(id))
            {
                agent.set(id.to_owned());
                step.set(2);
            }
        }),
    };
    let back_to_agent = UiAction::new(move |()| step.set(1));
    let skip =
        UiAction::new(move |()| crate::router::open(&format!("/agents/{}", agent.get_untracked())));
    view! {
        <main class="chat page-view bs-root"><div class="page-scroll">
            <div class="first-run" class:first-run--provider=move || step.get() == 0>
                <div class="first-run__brand">
                    {vulpine_crest()}
                    {workspace::heading("Set up Minarbot".into(), String::new())}
                </div>
                <ol class="first-run__steps" aria-label="Setup progress">
                    {[(0, "Provider"), (1, "Agent"), (2, "Project")].into_iter().map(|(index, label)| view! {
                        <li class="first-run__step" class:is-active=move || step.get() == index
                            class:is-done=move || { step.get() > index } aria-current=move || (step.get() == index).then_some("step")>
                            <span class="first-run__icon" aria-hidden="true">{index + 1}</span><strong>{label}</strong>
                        </li>
                    }).collect_view()}
                </ol>
                <header class="first-run__heading">
                    <p class="first-run__status">{move || format!("Step {} of 3", step.get() + 1)}</p>
                    <h2 node_ref=heading tabindex="-1">{move || match step.get() { 0 => "Connect a provider", 1 => "Create your agent", _ => "Set up a project" }}</h2>
                    <p>{move || match step.get() {
                        0 => "Choose the provider your agent will use.",
                        1 => "Give your agent a name and tell it what to do.",
                        _ => "Bring folders and agents together. You can do this later.",
                    }}</p>
                </header>
                <section hidden=move || step.get() != 0 aria-label="Connect a provider">
                    {provider_instances::setup_panel(Some(next))}
                </section>
                <Show when=move || agent_started.get() && step.get() != 2>
                    <section hidden=move || step.get() != 1 aria-label="Create your agent">
                        {agent_profile::setup_form(setup)}
                    </section>
                </Show>
                <Show when=move || step.get() == 2>
                    <section aria-label="Set up a project">
                        {move || projects::management::setup_form(agent.get_untracked(), back_to_agent, skip)}
                    </section>
                </Show>
            </div>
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
