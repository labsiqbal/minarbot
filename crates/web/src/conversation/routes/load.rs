//! Loading a conversation route: the agent, conversation or section it
//! names, on this machine or a paired one.

use super::*;

pub(super) enum Route {
    Default,
    /// An agent, on a paired machine or this one, and one of its conversations.
    Agent(Option<String>, String, Option<String>),
    /// A room/section, on a paired machine or this one.
    Channel(Option<String>, String),
}

pub(super) fn route(path: &str) -> Option<Route> {
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        [""] => Some(Route::Default),
        ["vulp"] => Some(Route::Agent(
            None,
            crate::workspace_route::VULP_AGENT_ID.to_owned(),
            None,
        )),
        ["vulp", "conversations", thread] if protocol::id(thread) => Some(Route::Agent(
            None,
            crate::workspace_route::VULP_AGENT_ID.to_owned(),
            Some(thread.to_ascii_lowercase()),
        )),
        [handle] if crate::workspace_route::valid_handle(handle) => Some(Route::Agent(
            None,
            crate::workspace_route::VULP_AGENT_ID.to_owned(),
            None,
        )),
        [handle, "conversations", thread]
            if crate::workspace_route::valid_handle(handle) && protocol::id(thread) =>
        {
            Some(Route::Agent(
                None,
                crate::workspace_route::VULP_AGENT_ID.to_owned(),
                Some(thread.to_ascii_lowercase()),
            ))
        }
        ["agents", agent] if protocol::id(agent) => {
            Some(Route::Agent(None, agent.to_ascii_lowercase(), None))
        }
        ["agents", agent, "conversations", thread]
            if protocol::id(agent) && protocol::id(thread) =>
        {
            Some(Route::Agent(
                None,
                agent.to_ascii_lowercase(),
                Some(thread.to_ascii_lowercase()),
            ))
        }
        ["machines", machine, "agents", agent, rest @ ..]
            if protocol::id(machine) && protocol::id(agent) =>
        {
            let thread = match rest {
                [] => None,
                ["conversations", thread] if protocol::id(thread) => {
                    Some(thread.to_ascii_lowercase())
                }
                _ => return None,
            };
            Some(Route::Agent(
                Some(machine.to_ascii_lowercase()),
                agent.to_ascii_lowercase(),
                thread,
            ))
        }
        ["rooms", channel] if protocol::id(channel) => {
            Some(Route::Channel(None, channel.to_ascii_lowercase()))
        }
        ["machines", machine, "rooms", channel]
            if protocol::id(machine) && protocol::id(channel) =>
        {
            Some(Route::Channel(
                Some(machine.to_ascii_lowercase()),
                channel.to_ascii_lowercase(),
            ))
        }
        _ => None,
    }
}

pub(super) fn load_error(message: &str) -> ApiError {
    ApiError {
        message: message.into(),
        definitive: true,
    }
}

pub(super) type ThreadCache = RwSignal<Option<(f64, Thread)>>;

#[derive(Deserialize)]
struct PairedMachines {
    machines: Vec<PairedMachine>,
}

#[derive(Deserialize)]
struct PairedMachine {
    id: String,
    #[serde(default, rename = "agentAccess")]
    agent_access: bool,
}

/// What a conversation route shows: the conversation, or, for a paired
/// machine that has not granted agent access, the messaging view.
pub(super) enum Loaded {
    Conversation(Box<ConversationConfig>),
    Messaging(String, String, String),
}

pub(super) async fn load(
    route: Route,
    directory_cache: RwSignal<Option<(f64, Vec<Agent>)>>,
    thread_cache: ThreadCache,
) -> Result<Loaded, ApiError> {
    // Resolve the installation before reading any saved conversation state.
    let environment: Value = get("/api/environment").await?;
    let installation = environment["id"]
        .as_str()
        .filter(|id| protocol::id(id))
        .ok_or_else(|| load_error("Could not identify this Minarbot installation."))?
        .to_owned();
    let machine = match &route {
        Route::Agent(machine, ..) | Route::Channel(machine, _) => machine.clone(),
        Route::Default => None,
    }
    // Another machine's page can link back to a chat on this one.
    .filter(|machine| !machine.eq_ignore_ascii_case(&installation));
    if let Some(machine_id) = &machine {
        let paired: PairedMachines = get("/api/machines").await?;
        let has_access = paired
            .machines
            .iter()
            .any(|item| item.id == *machine_id && item.agent_access);
        if !has_access {
            return match &route {
                Route::Agent(_, agent, None) if agent != crate::workspace_route::VULP_AGENT_ID => {
                    Ok(Loaded::Messaging(machine_id.clone(), agent.clone(), installation))
                }
                Route::Agent(..) => Err(load_error(
                    "The paired machine needs to grant Agent access to open this chat.",
                )),
                Route::Channel(_, _) => Err(load_error(
                    "Turn on agent access in Settings > Machines on the paired machine to open its project rooms.",
                )),
                Route::Default => Err(load_error("Conversation not found.")),
            };
        }
    }
    let on = |path: &str| crate::machine_scope::api_on(machine.as_deref(), path);
    // A device switch can unmount the conversation while either lookup
    // above is in flight. Stop here before requesting data for a stale page.
    // Only this machine's agents can come from the directory cache.
    let cached = directory_cache
        .try_get_untracked()
        .ok_or_else(|| load_error("The conversation was closed."))?;
    let fresh = cached.filter(|(loaded, agents)| {
        machine.is_none()
            && js_sys::Date::now() - loaded <= 10_000.0
            && match &route {
                Route::Agent(_, id, _) => agents.iter().any(|agent| agent.id == *id),
                Route::Default | Route::Channel(..) => true,
            }
    });
    let agents = if let Some((_, agents)) = fresh {
        agents
    } else if machine.is_some() {
        let directory: Directory = get(&on("/api/agents")).await?;
        directory
            .agents
            .into_iter()
            .chain(directory.guide)
            .collect::<Vec<_>>()
    } else {
        let directory: Directory = get("/api/agents").await?;
        let agents = directory
            .agents
            .into_iter()
            .chain(directory.guide)
            .collect::<Vec<_>>();
        directory_cache.try_set(Some((js_sys::Date::now(), agents.clone())));
        agents
    };
    let prefix = machine
        .as_ref()
        .map(|machine| format!("{machine}:"))
        .unwrap_or_default();
    Ok(Loaded::Conversation(Box::new(match route {
        Route::Default => {
            let agent = agents
                .iter()
                .find(|agent| !agent.hidden && !agent.builtin && agent.runnable)
                .or_else(|| agents.iter().find(|agent| !agent.hidden && agent.runnable))
                .cloned()
                .ok_or_else(|| load_error("Set up an agent before opening chat."))?;
            let id = agent.id.clone();
            ConversationConfig {
                installation: installation.clone(),
                base: format!("/api/agents/{id}"),
                machine: None,
                scope: id,
                name: agent.name.clone(),
                archived: false,
                can_send: agent.runnable,
                agent: Some(agent),
                thread: None,
                members: Vec::new(),
                channel: false,
                room: None,
            }
        }
        Route::Agent(_, id, thread_id) => {
            let agent = agents
                .iter()
                .find(|agent| agent.id == id)
                .cloned()
                .ok_or_else(|| load_error("Agent not found."))?;
            let thread = if let Some(id) = thread_id {
                // The directory request can also outlive this conversation.
                let cached = thread_cache
                    .try_get_untracked()
                    .ok_or_else(|| load_error("The conversation was closed."))?
                    .filter(|(loaded, thread)| {
                        machine.is_none()
                            && thread.id == id
                            && js_sys::Date::now() - loaded <= 10_000.0
                    });
                let thread = if let Some((_, thread)) = cached {
                    thread
                } else {
                    let thread: Thread = get(&on(&format!("/api/threads/{id}"))).await?;
                    if machine.is_none() {
                        thread_cache.try_set(Some((js_sys::Date::now(), thread.clone())));
                    }
                    thread
                };
                if thread.id != id || thread.agent != agent.id || thread.deleted != 0 {
                    return Err(load_error("Conversation not found."));
                }
                Some(thread)
            } else {
                None
            };
            ConversationConfig {
                installation: installation.clone(),
                scope: format!(
                    "{prefix}{}",
                    thread
                        .as_ref()
                        .map_or_else(|| id.clone(), |thread| format!("thread:{}", thread.id))
                ),
                base: on(&thread.as_ref().map_or_else(
                    || format!("/api/agents/{id}"),
                    |thread| format!("/api/threads/{}", thread.id),
                )),
                machine: machine.clone(),
                name: thread
                    .as_ref()
                    .map_or_else(|| agent.name.clone(), |thread| thread.name.clone()),
                archived: agent.hidden
                    || thread.as_ref().is_some_and(|thread| thread.archived != 0),
                can_send: agent.runnable,
                agent: Some(agent),
                thread,
                members: Vec::new(),
                channel: false,
                room: None,
            }
        }
        Route::Channel(_, id) => {
            let channels: Vec<Channel> = get(&on("/api/channels")).await?;
            let channel = channels
                .into_iter()
                .find(|row| row.id == id)
                .ok_or_else(|| load_error("Section not found."))?;
            let project: Option<Value> =
                if let Some(project) = channel.project.as_deref().filter(|id| protocol::id(id)) {
                    get(&on(&format!("/api/projects/{project}"))).await.ok()
                } else {
                    None
                };
            let section_name = project
                .as_ref()
                .and_then(|project| project["sections"].as_array())
                .and_then(|sections| sections.iter().find(|section| section["id"] == channel.id))
                .and_then(|section| section["name"].as_str());
            let name = project
                .as_ref()
                .and_then(|project| project["name"].as_str())
                .zip(section_name)
                .map_or_else(
                    || channel.name.clone(),
                    |(project, section)| format!("{project} / {section}"),
                );
            let channel = Channel {
                section_name: section_name.map(str::to_owned).or(channel.section_name),
                ..channel
            };
            let members: Vec<_> = agents
                .iter()
                .filter(|agent| !agent.hidden && channel.members.contains(&agent.id))
                .cloned()
                .collect();
            ConversationConfig {
                installation: installation.clone(),
                base: on(&format!("/api/channels/{id}")),
                machine: machine.clone(),
                scope: format!("{prefix}channel:{id}"),
                channel: true,
                name,
                archived: channel.archived != 0,
                can_send: !members.is_empty() && members.iter().all(|agent| agent.runnable),
                agent: None,
                thread: None,
                members,
                room: Some(channel),
            }
        }
    })))
}
