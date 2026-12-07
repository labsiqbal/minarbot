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
                {workspace::heading("Set up Minarbot".into(), String::new())}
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
