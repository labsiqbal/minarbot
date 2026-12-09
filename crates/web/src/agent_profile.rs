mod avatar;
#[cfg(not(feature = "hub"))]
mod form;
mod journal;
#[cfg(not(feature = "hub"))]
mod permission_fields;
#[cfg(not(feature = "hub"))]
mod providers;
#[cfg(not(feature = "hub"))]
mod resources;
#[cfg(not(feature = "hub"))]
mod swarm_fields;
#[cfg(not(feature = "hub"))]
mod templates;
#[cfg(not(feature = "hub"))]
mod validation;

use crate::{
    api,
    connection_ui::{Button, UiAction},
    shell::{Agent, Directory},
    system::kit::*,
};
use journal::{fields, revision, Journal, Recovery};
use leptos::{prelude::*, task::spawn_local};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

fn bool_or_int<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Bool(flag)) => flag,
        Some(Value::Number(num)) => num.as_i64().is_some_and(|n| n != 0),
        _ => false,
    })
}

fn string_or_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Deserialize, Default)]
#[serde(default)]
pub(crate) struct Profile {
    pub model: String,
    pub instructions: String,
    pub runtime: Option<String>,
    pub provider_account: String,
    #[serde(alias = "providerInstance")]
    pub provider_instance: String,
    #[serde(alias = "modelOptions")]
    pub model_options: Value,
    pub backup_model: String,
    pub goal_judge_model: Option<String>,
    pub memory_model: String,
    pub thread_limit: Option<u64>,
    pub tool_budget: Option<u64>,
    pub web_access: Option<u8>,
    pub learn_from_conversations: Option<u8>,
    #[serde(alias = "isolationMode")]
    pub isolation_mode: String,
    #[serde(alias = "swarmEnabled", deserialize_with = "bool_or_int")]
    pub swarm_enabled: bool,
    #[serde(alias = "swarmProviderInstance", deserialize_with = "string_or_null")]
    pub swarm_provider_instance: String,
    #[serde(alias = "swarmModel", deserialize_with = "string_or_null")]
    pub swarm_model: String,
    #[serde(alias = "swarmModelOptions")]
    pub swarm_model_options: Value,
    #[serde(alias = "swarmMaxParallel")]
    pub swarm_max_parallel: Option<u64>,
}

#[derive(Clone)]
pub(crate) enum DialogTarget {
    Create(Option<String>),
    Import,
    Edit(String),
    /// Create (no agent) or edit an agent on a paired machine with agent access.
    Machine(String, Option<String>),
    #[cfg(feature = "workspace")]
    Export(String),
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeerProvider {
    pub display_name: String,
    pub id: String,
    pub enabled: bool,
    pub installed: bool,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentSetup {
    pairing_state: Option<String>,
    #[serde(default)]
    pub allow_agent_setup: bool,
    pub provider_instances: Option<Vec<PeerProvider>>,
}

impl AgentSetup {
    pub fn can_create(&self, status: &str) -> bool {
        self.create_block(status).is_none()
    }

    pub fn create_block(&self, status: &str) -> Option<&'static str> {
        if !self.paired() {
            Some("Pairing incomplete")
        } else if status != "online" {
            Some("Offline")
        } else if !self.allow_agent_setup {
            Some("Agent setup off here")
        } else {
            None
        }
    }

    pub fn paired(&self) -> bool {
        self.pairing_state.as_deref() == Some("paired")
    }
}

#[cfg(not(feature = "hub"))]
#[derive(Clone, Copy)]
pub(crate) struct Setup {
    pub provider: RwSignal<String>,
    pub back: UiAction,
    pub created: Callback<Value>,
}

#[cfg(feature = "workspace")]
pub(crate) fn setup_form(setup: Setup) -> impl IntoView {
    let lifecycle = expect_context::<Lifecycle>();
    crate::lazy_view::load("new agent form", move || setup_chunk(lifecycle, setup))
}

#[cfg(feature = "workspace")]
#[leptos::wasm_split::wasm_split(agent_setup, wasm_split_path = leptos::wasm_split, fallible)]
fn setup_chunk(lifecycle: Lifecycle, setup: Setup) -> crate::lazy_view::ChunkView {
    Ok(form::agent_form(lifecycle, None, String::new(), Some(setup), None).into_any())
}

#[derive(Clone, Copy)]
pub(crate) struct Lifecycle {
    target: RwSignal<Option<DialogTarget>>,
    directory: RwSignal<Option<Result<Directory, String>>>,
    pub error: RwSignal<String>,
    pub deleting: RwSignal<String>,
    drafting: RwSignal<Option<(String, u64)>>,
    /// The paired machine whose agents this manages; none for this machine.
    machine: StoredValue<Option<String>>,
    refresh: Option<crate::shell::RefreshMachines>,
}

impl Lifecycle {
    pub fn new(directory: RwSignal<Option<Result<Directory, String>>>) -> Self {
        Self {
            target: RwSignal::new(None),
            directory,
            error: RwSignal::new(String::new()),
            deleting: RwSignal::new(String::new()),
            drafting: RwSignal::new(None),
            machine: StoredValue::new(None),
            refresh: None,
        }
    }

    /// The agents on a paired machine that grants agent access, with their
    /// own directory. Their requests go through this Minarbot's forward route.
    pub fn on_machine(self, machine: String) -> Self {
        Self {
            directory: RwSignal::new(None),
            machine: StoredValue::new(Some(machine)),
            refresh: use_context(),
            ..self
        }
    }

    pub fn machine(self) -> Option<String> {
        self.machine.get_value()
    }

    /// A browser storage key, kept apart for each machine.
    pub fn key(self, name: &str) -> String {
        self.machine.with_value(|machine| match machine {
            Some(machine) => format!("{name}:{machine}"),
            None => name.to_owned(),
        })
    }

    /// `path` (`/api/...`) on this lifecycle's machine.
    pub fn api(self, path: &str) -> String {
        self.machine
            .with_value(|machine| crate::machine_scope::api_on(machine.as_deref(), path))
    }

    pub fn open(self, target: DialogTarget) {
        self.target.set(Some(target));
    }

    /// Opens the profile of an agent here or on a paired machine.
    pub fn edit(self, machine: Option<String>, agent: String) {
        self.open(match machine {
            Some(machine) => DialogTarget::Machine(machine, Some(agent)),
            None => DialogTarget::Edit(agent),
        });
    }

    pub fn close(self) {
        self.target.set(None);
    }

    pub fn link(self, agent: &str) -> String {
        self.machine.with_value(|machine| {
            crate::machine_scope::page_on(machine.as_deref(), &format!("/agents/{agent}"))
        })
    }

    /// Watch a newly created `Draft with AI` agent until `edit_profile`
    /// bumps its revision so the sidebar and active conversation update.
    #[cfg(not(feature = "hub"))]
    fn watch_draft(self, agent: &Value) {
        if let Some(id) = agent["id"]
            .as_str()
            .filter(|id| crate::workspace_route::valid_id(id))
            .map(str::to_owned)
        {
            let revision = agent["revision"].as_u64().unwrap_or(1);
            self.drafting.set(Some((id, revision)));
        }
    }

    /// Close the dialog, list the new agent in the sidebar, then open it.
    fn start_chat(self, agent: &Value) {
        self.close();
        let Some(id) = agent["id"]
            .as_str()
            .filter(|id| crate::workspace_route::valid_id(id))
            .map(str::to_owned)
        else {
            return;
        };
        spawn_local(async move {
            match api::read(&self.api("/api/agents")).await {
                Ok(data) => {
                    self.directory.try_set(Some(Ok(data)));
                }
                Err(message) => {
                    self.error.try_set(message);
                }
            }
            self.refresh_machines();
            crate::router::open(&self.link(&id));
        });
    }

    fn current(self, id: &str) -> bool {
        let path = window().location().pathname().unwrap_or_default();
        let base = self.link(id);
        path == base
            || path
                .strip_prefix(&base)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }

    pub fn get(self, id: &str) -> Option<Agent> {
        self.directory
            .with_untracked(|data| find_agent(data.as_ref(), id))
    }

    fn live(self, id: &str) -> Option<Agent> {
        self.directory.with(|data| find_agent(data.as_ref(), id))
    }

    pub(super) fn existing_names(self) -> Vec<String> {
        self.directory.with_untracked(|data| {
            data.as_ref()
                .and_then(|res| res.as_ref().ok())
                .map(|dir| dir.agents.iter().map(|a| a.name.clone()).collect())
                .unwrap_or_default()
        })
    }

    #[cfg(feature = "workspace")]
    pub fn deleting_current(self) -> bool {
        self.deleting.with(|id| !id.is_empty() && self.current(id))
    }

    fn refresh(self, id: &str, reload_conversation: bool) {
        if reload_conversation && self.current(id) {
            let _ = window().location().reload();
            return;
        }
        spawn_local(async move {
            match api::read(&self.api("/api/agents")).await {
                Ok(data) => {
                    self.directory.try_set(Some(Ok(data)));
                }
                Err(message) => {
                    self.error.try_set(message);
                }
            }
            self.refresh_machines();
        });
    }

    /// The sidebar lists a paired machine's agents from its roster, which
    /// that machine refreshes after each change made here.
    fn refresh_machines(self) {
        if let Some(refresh) = self.refresh {
            refresh.0.run(());
        }
    }
}

fn find_agent(data: Option<&Result<Directory, String>>, id: &str) -> Option<Agent> {
    let directory = data?.as_ref().ok()?;
    directory
        .agents
        .iter()
        .chain(&directory.guide)
        .find(|agent| agent.id == id)
        .cloned()
}

#[cfg(not(feature = "hub"))]
#[leptos::wasm_split::wasm_split(agent_profile, wasm_split_path = leptos::wasm_split, fallible)]
fn profile_dialog(lifecycle: Lifecycle, target: DialogTarget) -> crate::lazy_view::ChunkView {
    Ok(match target {
        DialogTarget::Create(machine) => {
            let model = lifecycle
                .directory
                .with_untracked(|state| {
                    state
                        .as_ref()
                        .and_then(|state| state.as_ref().ok())
                        .map(|directory| directory.default_model.clone())
                })
                .unwrap_or_default();
            form::agent_form(lifecycle, None, model, None, machine).into_any()
        }
        DialogTarget::Edit(id) => lifecycle
            .get(&id)
            .map(|agent| form::agent_form(lifecycle, Some(agent), String::new(), None, None))
            .into_any(),
        #[cfg(feature = "workspace")]
        DialogTarget::Export(id) => lifecycle
            .get(&id)
            .map(|agent| templates::export(agent, move || lifecycle.close(), true))
            .into_any(),
        DialogTarget::Import => templates::import(lifecycle).into_any(),
        DialogTarget::Machine(machine, agent) => machine_form(lifecycle, machine, agent).into_any(),
    })
}

/// The agent form for a paired machine's agent, once its agents are read.
#[cfg(not(feature = "hub"))]
fn machine_form(lifecycle: Lifecycle, machine: String, agent: Option<String>) -> impl IntoView {
    provide_context(crate::machine_scope::MachineScope(Some(machine.clone())));
    let remote = lifecycle.on_machine(machine);
    let loaded = RwSignal::new(false);
    spawn_local(async move {
        match api::read::<Directory>(&remote.api("/api/agents")).await {
            Ok(data) => {
                remote.directory.try_set(Some(Ok(data)));
                loaded.try_set(true);
            }
            Err(message) => {
                lifecycle.error.set(message);
                lifecycle.close();
            }
        }
    });
    // Read once: the form keeps its own state while the directory refreshes.
    move || {
        loaded.get().then(|| match &agent {
            Some(id) => remote
                .get(id)
                .map(|agent| form::agent_form(remote, Some(agent), String::new(), None, None))
                .into_any(),
            None => {
                let model = remote.directory.with_untracked(|data| {
                    data.as_ref()
                        .and_then(|data| data.as_ref().ok())
                        .map(|data| data.default_model.clone())
                        .unwrap_or_default()
                });
                form::agent_form(remote, None, model, None, None).into_any()
            }
        })
    }
}

#[cfg(not(feature = "hub"))]
pub(crate) fn mount(lifecycle: Lifecycle) -> impl IntoView {
    providers::watch_draft_updates(lifecycle);
    let target = move || {
        lifecycle.target.get().map(|target| {
            crate::lazy_view::load("agent dialog", move || {
                profile_dialog(lifecycle, target.clone())
            })
        })
    };
    let avatar_failure = RwSignal::new(window().session_storage().ok().flatten().is_some_and(
        |storage| {
            let key = "minarbot:avatar-save-failed";
            storage
                .get_item(key)
                .ok()
                .flatten()
                .is_some_and(|id| lifecycle.current(&id))
                && storage.remove_item(key).is_ok()
        },
    ));
    view! {
        {target}
        <Show when=move || avatar_failure.get()>
            <div class="k-avatar-toast-viewport"><div class="k-avatar-toast bs-root" role="status">
                <strong>"Agent created"</strong><span>"Avatar could not save. Open Edit profile to try again."</span>
                <Button label="Dismiss" size="sm" click=Callback::new(move |()| avatar_failure.set(false)) />
            </div></div>
        </Show>
    }
}

/// The sidebar menu for an agent: its id, name, whether it is hidden, its
/// visibility revision and whether it is the built-in guide.
pub(crate) fn row_actions(
    lifecycle: Lifecycle,
    id: String,
    name: String,
    hidden: bool,
    version: u64,
    builtin: bool,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let name = StoredValue::new(name);
    let confirm = use_context::<Confirm>();
    let visibility = if hidden { "Restore" } else { "Hide" };
    let visibility_icon = if hidden { "eye" } else { "eye-off" };
    // A paired machine's agent has no inbox here.
    let inbox = !builtin && lifecycle.machine.with_value(Option::is_none);
    let item_icons = if builtin {
        vec!["edit", visibility_icon]
    } else if inbox {
        vec!["edit", "inbox", visibility_icon, "trash"]
    } else {
        vec!["edit", visibility_icon, "trash"]
    };
    let busy = RwSignal::new(String::new());
    let mut items = vec![MenuItem {
        label: if builtin { "AI connection" } else { "Edit" }.into(),
        danger: false,
        action: Callback::new(move |()| {
            if builtin {
                crate::router::open(&crate::settings::section_url(
                    "/settings/providers",
                    &lifecycle.link(&id.get_value()),
                ));
            } else {
                lifecycle.edit(lifecycle.machine(), id.get_value());
            }
        }),
    }];
    if inbox {
        items.push(MenuItem {
            label: "Inbox".into(),
            danger: false,
            action: Callback::new(move |()| {
                crate::router::open(&format!("/agents/{}/inbox", id.get_value()));
            }),
        });
    }
    items.push(MenuItem {
        label: visibility.into(),
        danger: false,
        action: Callback::new(move |()| {
            if hidden {
                change_visibility(lifecycle, id, version, false, busy);
            } else {
                ask(
                    confirm,
                    format!("Hide {}?", name.get_value()),
                    "Running work can finish. The queue is held and new messages are rejected until the agent is restored.",
                    "Hide agent",
                    true,
                    move || change_visibility(lifecycle, id, version, true, busy),
                );
            }
        }),
    });
    if !builtin {
        items.push(MenuItem {
            label: "Delete".into(),
            danger: true,
            action: Callback::new(move |()| delete(lifecycle, confirm, id, name, lifecycle.error)),
        });
    }
    view! {
        <Menu name=format!("Actions for {}", name.get_value()) class="k-icon-btn agent-actions" separate_danger=true items item_icons>
            <Ellipsis />
        </Menu>
    }
}

#[component]
fn Ellipsis() -> impl IntoView {
    // Same Lucide ellipsis geometry as the existing workspace actions.
    view! { <svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <circle cx="12" cy="12" r="1"></circle><circle cx="19" cy="12" r="1"></circle><circle cx="5" cy="12" r="1"></circle>
    </svg> }
}

fn delete(
    lifecycle: Lifecycle,
    confirm: Option<Confirm>,
    id: StoredValue<String>,
    name: StoredValue<String>,
    error: RwSignal<String>,
) {
    ask(
        confirm,
        format!("Delete {}?", name.get_value()),
        "Permanently removes agent data and access.",
        "Delete agent",
        true,
        move || {
            if !lifecycle.deleting.with_untracked(String::is_empty) {
                return;
            }
            let id = id.get_value();
            lifecycle.deleting.set(id.clone());
            spawn_local(async move {
                match api::command::<Value>(
                    &lifecycle.api(&format!("/api/agents/{id}/delete")),
                    json!({}),
                )
                .await
                {
                    Ok(_) => {
                        lifecycle.close();
                        if lifecycle.current(&id) {
                            let _ = window().location().replace("/");
                        } else {
                            lifecycle.deleting.set(String::new());
                            lifecycle.refresh(&id, false);
                        }
                    }
                    Err(message) => {
                        lifecycle.deleting.try_set(String::new());
                        error.try_set(message);
                    }
                }
            });
        },
    );
}

fn availability(
    lifecycle: Lifecycle,
    agent: Agent,
    open: Signal<bool>,
    close: impl Fn() + Copy + Send + Sync + 'static,
    reload_conversation: bool,
) -> impl IntoView {
    let id = StoredValue::new(agent.id);
    let name = StoredValue::new(agent.name);
    let hidden = RwSignal::new(agent.hidden);
    let version = RwSignal::new(agent.visibility_revision);
    let confirm = use_context::<Confirm>().unwrap_or_else(|| RwSignal::new(None));
    let journal = Journal::new(
        format!("minarbot-visibility:{}", id.get_value()),
        512,
        |value| {
            fields(value, &["id", "revision", "hidden"])
                && revision(&value["revision"], 0)
                && value["hidden"].is_boolean()
        },
    );
    let reload = UiAction::new(move |()| {
        spawn_local(async move {
            match api::read::<Directory>(&lifecycle.api("/api/agents")).await {
                Ok(data) => {
                    if let Some(agent) = data
                        .agents
                        .iter()
                        .chain(&data.guide)
                        .find(|agent| agent.id == id.get_value())
                    {
                        hidden.try_set(agent.hidden);
                        version.try_set(agent.visibility_revision);
                    }
                    lifecycle.directory.try_set(Some(Ok(data)));
                }
                Err(message) => {
                    journal.error.try_set(message);
                }
            }
        })
    });
    let save = move || {
        let next = !hidden.get_untracked();
        journal.run(
            json!({"revision": version.get_untracked(), "hidden": next}),
            |command| {
                (
                    lifecycle.api(&format!("/api/agents/{}/visibility", id.get_value())),
                    command.clone(),
                )
            },
            false,
            move |value| {
                hidden.set(value["hidden"].as_bool().unwrap_or(next));
                version.set(
                    value["revision"]
                        .as_u64()
                        .unwrap_or_else(|| version.get_untracked() + 1),
                );
                lifecycle.refresh(&id.get_value(), reload_conversation);
            },
        );
    };
    let title = move || {
        if hidden.get() {
            "Restore agent"
        } else {
            "Hide agent"
        }
    };
    view! {
        <Dialog id="agent-availability" title=text("Availability") open on_close=close locked=journal.busy
            footer=content(move || view! { <Button label="Done" click=Callback::new(move |()| close()) /> })>
            <div class="k-stack">
                <Card><div class="k-row">
                    <div class="k-row__main"><span class="k-row__text"><span class="k-row__title">
                        {badge("neutral", move || if hidden.get() { "Hidden · queue paused" } else { "Available" })}
                    </span></span></div>
                    <span class="k-row__trailing">
                        <crate::system::kit::Button label=Signal::derive(move || title().to_owned()) size="sm" disabled=Signal::derive(move || journal.locked()) on_click=move || {
                            ask(Some(confirm), format!("{} {}?", if hidden.get_untracked() { "Restore" } else { "Hide" }, name.get_value()),
                                if hidden.get_untracked() { "The held queue will resume. Missed schedules will not run again." } else { "Running work can finish. The queue is held and new messages are rejected until the agent is restored." },
                                title(), !hidden.get_untracked(), save);
                        } />
                    </span>
                </div></Card>
                <Recovery journal confirm title="Not confirmed" retry=Callback::new(move |()| save()) refresh=reload />
            </div>
        </Dialog>
    }
}

pub(crate) fn hidden_agents(
    lifecycle: Lifecycle,
    directory: ReadSignal<Option<Result<Directory, String>>>,
    search: RwSignal<String>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let busy = RwSignal::new(String::new());
    let rows = Memo::new(move |_| {
        let search = search.get().trim().to_lowercase();
        directory.with(|data| {
            data.as_ref()
                .and_then(|data| data.as_ref().ok())
                .map_or_else(Vec::new, |data| {
                    data.agents
                        .iter()
                        .chain(&data.guide)
                        .filter(|agent| {
                            agent.hidden
                                && format!("{} {}", agent.name, agent.role)
                                    .to_lowercase()
                                    .contains(&search)
                        })
                        .map(|agent| {
                            (
                                agent.id.clone(),
                                agent.name.clone(),
                                agent.avatar_revision,
                                agent.visibility_revision,
                            )
                        })
                        .collect()
                })
        })
    });
    view! {
        <details class="machine-group hidden-agents" hidden=move || rows.with(Vec::is_empty)
          open=move || open.get() || !search.with(String::is_empty)
          on:toggle=move |event| {
            if search.with_untracked(String::is_empty) {
                use wasm_bindgen::JsCast;
                if let Some(node) = event.target().and_then(|node| node.dyn_into::<web_sys::HtmlDetailsElement>().ok()) { open.set(node.open()); }
            }
          }>
            <summary class="machine-group__header">
                <span class="machine-group__chevron"><crate::connection_ui::Icon name="chevron-right" /></span>
                <span class="machine-group__name">"Hidden"</span>
                <span class="machine-group__count">{move || rows.with(Vec::len)}</span>
            </summary>
            <div class="machine-group__content"><nav aria-label="Hidden agents">
                {move || rows.get().into_iter().map(|(id, name, avatar_revision, version)| {
                    let src = (avatar_revision != 0).then(|| format!("/api/agents/{id}/avatar/image?v={avatar_revision}"));
                    let face = crate::mascot::face(&name);
                    let agent = StoredValue::new(id.clone());
                    view! {
                        <div class="hidden-agent-row">
                            <a class="bot-row" aria-label=format!("Open hidden agent {name}") href=lifecycle.link(&id)>
                                <span class="avatar bs-avatar agent-hidden-avatar" aria-hidden="true">{src.map_or_else(|| face, |src| view! { <img src=src alt="" /> }.into_any())}</span>
                                <span class="bot-row__text"><span class="bot-row__name">{name.clone()}</span></span>
                            </a>
                            <Button label="Restore" aria=format!("Restore {name}") variant="ghost" size="sm"
                              busy=move || busy.with(|value| value == &id) disabled=move || !busy.with(String::is_empty)
                              click=Callback::new(move |()| restore(lifecycle, agent, version, busy)) />
                        </div>
                    }
                }).collect_view()}</nav>
            </div>
        </details>
    }
}

pub(crate) fn restore(
    lifecycle: Lifecycle,
    agent: StoredValue<String>,
    version: u64,
    busy: RwSignal<String>,
) {
    change_visibility(lifecycle, agent, version, false, busy);
}

fn change_visibility(
    lifecycle: Lifecycle,
    agent: StoredValue<String>,
    version: u64,
    hidden: bool,
    busy: RwSignal<String>,
) {
    if !busy.with_untracked(String::is_empty) {
        return;
    }
    let id = agent.get_value();
    busy.set(id.clone());
    lifecycle.error.set(String::new());
    spawn_local(async move {
        let result = api::command::<Value>(
            &lifecycle.api(&format!("/api/agents/{id}/visibility")),
            json!({"revision":version,"hidden":hidden}),
        )
        .await;
        if busy.try_set(String::new()).is_some() {
            return;
        }
        match result {
            Ok(_) => lifecycle.refresh(&id, true),
            Err(message) => lifecycle.error.set(message),
        }
    });
}
