use super::*;

#[derive(Clone, Debug, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    #[serde(default)]
    pub runnable: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub avatar_revision: u64,
    pub model: Option<String>,
    #[serde(rename = "providerInstance", alias = "provider_instance")]
    pub provider_instance: Option<String>,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub visibility_revision: u64,
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ForkOrigin {
    pub source_name: String,
    pub source_id: String,
    pub source_kind: String,
    pub source_agent: String,
    pub cutoff_turn: String,
    pub created: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Thread {
    pub id: String,
    pub agent: String,
    pub name: String,
    #[serde(default)]
    pub archived: u8,
    #[serde(default)]
    pub needs_you: u8,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub deleted: u8,
    #[serde(default)]
    pub delivery: bool,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default, rename = "projectName")]
    pub project_name: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub automation: Option<String>,
    #[serde(default)]
    pub fork: Option<ForkOrigin>,
}

#[derive(Deserialize)]
pub(super) struct Directory {
    pub(super) agents: Vec<Agent>,
    guide: Option<Agent>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub section_name: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    pub members: Vec<String>,
    #[serde(default)]
    pub lead: Option<String>,
    #[serde(default)]
    pub instructions: String,
    pub archived: u8,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub activity: u64,
    #[serde(default)]
    pub read_position: u64,
}

mod chats;
mod load;

use load::{load, load_error, route, Loaded, Route, ThreadCache};

#[derive(Clone, Copy)]
struct ConversationReload(RwSignal<u64>);

pub fn link(path: &str) -> String {
    path.to_owned()
}

/// The chat route this conversation view shows. It follows the app router
/// but ignores result-panel changes inside one conversation.
#[derive(Clone, Copy)]
pub(crate) struct Navigation(pub RwSignal<String>);

#[derive(Clone, Copy)]
pub(crate) struct ProjectConversation(pub RwSignal<bool>);

fn location() -> String {
    let url = window().location();
    format!(
        "{}{}",
        url.pathname().unwrap_or_default(),
        url.search().unwrap_or_default()
    )
}

fn conversation_scope(url: &str) -> (&str, Option<String>) {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let focus = web_sys::UrlSearchParams::new_with_str(query)
        .ok()
        .and_then(|params| params.get("focus"));
    (path, focus)
}

fn agent_surface(path: &str) -> Option<AnyView> {
    let parts = path.strip_prefix('/')?.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["agents", agent, "inbox"] if protocol::id(agent) => {
            let agent = agent.to_ascii_lowercase();
            Some(crate::lazy_view::load("inbox", move || inbox_view(agent.clone())).into_any())
        }
        _ => None,
    }
}

#[leptos::wasm_split::wasm_split(inbox, wasm_split_path = leptos::wasm_split, fallible)]
fn inbox_view(agent: String) -> crate::lazy_view::ChunkView {
    Ok(inbox::page(agent).into_any())
}

#[leptos::wasm_split::wasm_split(remote, wasm_split_path = leptos::wasm_split, fallible)]
fn remote_view(
    machine: String,
    agent: String,
    installation: String,
) -> crate::lazy_view::ChunkView {
    Ok(remote::page(machine, agent, installation).into_any())
}

fn chat_view(config: ConversationConfig, restore_focus: bool) -> impl IntoView {
    crate::lazy_view::load("conversation", move || {
        render_conversation(config.clone(), restore_focus)
    })
}

#[leptos::wasm_split::wasm_split(conversation, wasm_split_path = leptos::wasm_split, fallible)]
fn render_conversation(
    config: ConversationConfig,
    restore_focus: bool,
) -> crate::lazy_view::ChunkView {
    if restore_focus {
        request_animation_frame(move || history::focus_element(".chat__pill"));
    }
    // One host lets route disposal detach the full conversation in one DOM operation.
    Ok(view! { <div class="conversation-route">{shell(config)}</div> }.into_any())
}

pub fn standalone() -> impl IntoView {
    if let Some(view) = agent_surface(&window().location().pathname().unwrap_or_default()) {
        return view;
    }
    let config = RwSignal::new(None);
    // A paired machine's agent without agent access: its messaging view.
    let messaging = RwSignal::new(None::<(String, String, String)>);
    let directory_cache = RwSignal::new(None);
    let thread_cache = RwSignal::new(None::<(f64, Thread)>);
    provide_context(thread_cache);
    let generation = RwSignal::new(0_u64);
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let deleting = move || lifecycle.is_some_and(|lifecycle| lifecycle.deleting_current());
    let error = RwSignal::new(String::new());
    let nav = Navigation(RwSignal::new(location()));
    provide_context(nav);
    let workflow = Memo::new(move |_| {
        (!deleting())
            .then(|| nav.0.with(|path| crate::router::workflow_scope(path)))
            .flatten()
    });
    let was_workflow = RwSignal::new(false);
    let restore_conversation_focus = RwSignal::new(false);
    let project_conversation = use_context::<ProjectConversation>();
    let router = crate::router::get();
    if let Some(router) = router {
        Effect::new(move |_| {
            let location = router.url();
            if !router
                .kind_of(&location)
                .is_some_and(|kind| kind == crate::router::RouteKind::Conversation)
                || nav.0.with_untracked(|current| current == &location)
            {
                return;
            }
            if results::current().is_err()
                || !error.with_untracked(String::is_empty)
                || nav.0.with_untracked(|current| {
                    conversation_scope(current) != conversation_scope(&location)
                })
            {
                nav.0.set(location);
            }
        });
    }
    let revision = RwSignal::new(0_u64);
    provide_context(ConversationReload(revision));
    // The host can grant or revoke access while the same chat is open. Only
    // a change of permission on that host should remount the conversation.
    if let Some(machines) =
        use_context::<ReadSignal<Option<Result<crate::shell::Machines, String>>>>()
    {
        Effect::new(move |previous: Option<Option<(String, bool)>>| {
            let id = nav.0.with(|path| crate::shell::machine_from_path(path))?;
            let previous = previous.flatten().filter(|(peer, _)| peer == &id);
            let Some(granted) = machines.with(|data| {
                let list = data.as_ref()?.as_ref().ok()?;
                Some(
                    list.machines
                        .iter()
                        .any(|peer| peer.id == id && peer.agent_access),
                )
            }) else {
                return previous;
            };
            if previous.is_some_and(|(_, old)| old != granted) {
                revision.update(|n| *n += 1);
            }
            Some((id, granted))
        });
    }
    Effect::new(move |_| {
        let path = nav.0.get();
        revision.track();
        generation.update(|value| *value += 1);
        let version = generation.get_untracked();
        error.set(String::new());
        if crate::router::workflow_scope(&path).is_some() {
            was_workflow.set(true);
            document().set_title("Workflows · Minarbot");
            // Release the hidden chat after the route switch gets a frame.
            request_animation_frame(move || {
                request_animation_frame(move || {
                    if generation.try_get_untracked() == Some(version) {
                        config.try_set(None);
                    }
                });
            });
            return;
        }
        config.set(None);
        messaging.set(None);
        leptos::task::spawn_local(async {
            let _ = __wasm_split_preload_render_conversation().await;
        });
        let restore_focus = was_workflow.get_untracked();
        was_workflow.set(false);
        leptos::task::spawn_local(async move {
            let result = match (
                results::current(),
                route(path.split('?').next().unwrap_or_default()),
            ) {
                (Ok(_), Some(route)) => load(route, directory_cache, thread_cache).await,
                _ => Err(load_error("Conversation not found.")),
            };
            if generation.try_get_untracked() != Some(version) {
                return;
            }
            match result {
                Ok(Loaded::Messaging(machine, agent, installation)) => {
                    messaging.set(Some((machine, agent, installation)));
                }
                Ok(Loaded::Conversation(value)) => {
                    let value = *value;
                    let pathname = path.split('?').next().unwrap_or_default();
                    if let Some(agent) = &value.agent {
                        let canonical = if value.machine.is_none() && agent.builtin {
                            let base = crate::workspace_route::vulp_handle(&agent.name);
                            match &value.thread {
                                Some(thread) => format!("{base}/conversations/{}", thread.id),
                                None => base,
                            }
                        } else {
                            format!("/agents/{}", agent.id)
                        };
                        let should_replace = pathname == "/"
                            || (value.machine.is_none() && agent.builtin && pathname != canonical);
                        if should_replace {
                            let search = window().location().search().unwrap_or_default();
                            let url = format!("{canonical}{search}");
                            if let Some(router) = router {
                                router.replace(&url);
                                nav.0.set(url);
                                return;
                            }
                        }
                    }
                    document().set_title(&format!("{} · Minarbot", value.name));
                    if let Some(ProjectConversation(active)) = project_conversation {
                        active.set(
                            value
                                .thread
                                .as_ref()
                                .is_some_and(|thread| thread.project.is_some()),
                        );
                    }
                    restore_conversation_focus.set(restore_focus);
                    config.set(Some(value));
                }
                Err(reason) => error.set(reason.message),
            }
        });
    });
    view! {
        <div class="conversation-route" class:is-workflow=move || workflow.with(Option::is_some)
            inert=move || workflow.with(Option::is_some)>
            {move || if deleting() {
                view! { <main class="chat chat--empty bs-root"><p class="empty-chat__sub" role="status">"Deleting agent..."</p></main> }.into_any()
            } else if let Some((machine, agent, installation)) = messaging.get() {
                crate::lazy_view::load("remote agent", move || {
                    remote_view(machine.clone(), agent.clone(), installation.clone())
                }).into_any()
            } else {
                config.get().map(|config| chat_view(config, restore_conversation_focus.get_untracked())).into_any()
            }}
        </div>
        {move || workflow.get().map(|(owner, back)| crate::app::scoped_workflows(owner, back))}
        <p class="conversation-startup" role="status" hidden=move || workflow.with(Option::is_some) || config.with(Option::is_some) || messaging.with(Option::is_some) || !error.with(String::is_empty)>"Loading conversation…"</p>
        <div class="conversation-startup" hidden=move || error.with(String::is_empty)>
            <p class="message-error" role="alert">{error}</p>
            <button type="button" class="k-btn k-btn--sm" on:click=move |_| {
                directory_cache.set(None); thread_cache.set(None); revision.update(|n| *n += 1);
            }>"Retry"</button>
            <a class="k-link" href="/">"Back to chats"</a>
        </div>
    }.into_any()
}

pub fn chats(chat: Chat, edit_profile: Callback<()>) -> impl IntoView {
    chats::render(chat, edit_profile)
}

pub(crate) fn workflow_step(
    machine: Option<String>,
    agent: String,
    thread: String,
) -> impl IntoView {
    provide_context(EmbeddedStep);
    let config = RwSignal::new(None);
    let error = RwSignal::new(String::new());
    let directory_cache = RwSignal::new(None);
    let thread_cache = RwSignal::new(None);
    let load_step = Callback::new(move |()| {
        let route = Route::Agent(machine.clone(), agent.clone(), Some(thread.clone()));
        error.set(String::new());
        leptos::task::spawn_local(async move {
            match load(route, directory_cache, thread_cache).await {
                Ok(Loaded::Conversation(value)) => {
                    config.try_set(Some(*value));
                }
                Ok(Loaded::Messaging(..)) => {
                    error.try_set("Step conversation not found.".into());
                }
                Err(reason) => {
                    error.try_set(reason.message);
                }
            }
        });
    });
    load_step.run(());
    view! {
        <>
            {move || config.get().map(|config| chat_view(config, false))}
            <Show when=move || config.with(Option::is_none)>
                <p class="empty" role="status" hidden=move || !error.with(String::is_empty)>"Loading step conversation..."</p>
                <p class="error" role="alert" hidden=move || error.with(String::is_empty)>{error} " "
                    <button type="button" class="secondary" on:click=move |_| load_step.run(())>"Reload step conversation"</button>
                </p>
            </Show>
        </>
    }
}
