//! Views of a paired machine's agents, projects and rooms. The conversation,
//! its panels, project views and the agent form talk to that machine through
//! this Minarbot, which forwards requests over the pairing, so their API paths
//! and page links carry the machine.

use leptos::prelude::*;

/// The paired machine a view belongs to; none on this machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MachineScope(pub Option<String>);

/// The machine of the current view. Read it while building a component, not
/// in event handlers or after an await, where no context is available.
pub fn current() -> Option<String> {
    use_context::<MachineScope>().and_then(|scope| scope.0)
}

/// The active paired machine: Settings target first, then workspace view scope.
pub fn active() -> Option<String> {
    crate::settings::remote_id().or_else(current)
}

/// `path` (`/api/...`) on `machine`, forwarded through this Minarbot.
pub fn api_on(machine: Option<&str>, path: &str) -> String {
    match (machine, path.strip_prefix("/api/")) {
        (Some(machine), Some(rest))
            if !machine.is_empty() && !path.starts_with("/api/machines/") =>
        {
            format!("/api/machines/{machine}/forward/{rest}")
        }
        _ => path.to_owned(),
    }
}

pub fn agents_on(machine: Option<&str>, hide_hidden: bool) -> Vec<(String, String)> {
    match machine.filter(|id| !id.is_empty()) {
        Some(machine_id) => {
            use_context::<ReadSignal<Option<Result<crate::shell::Machines, String>>>>()
                .and_then(|machines| machines.get())
                .and_then(Result::ok)
                .into_iter()
                .flat_map(|list| list.machines)
                .find(|m| m.id == machine_id)
                .map_or_else(Vec::new, |m| {
                    m.agents
                        .into_iter()
                        .filter(|agent| !hide_hidden || !agent.hidden)
                        .map(|agent| (agent.id, agent.name))
                        .collect()
                })
        }
        None => crate::connection_ui::local_agents()
            .into_iter()
            .filter(|agent| !hide_hidden || !agent.hidden)
            .map(|agent| (agent.id, agent.name))
            .collect(),
    }
}

pub fn agent_options(hide_hidden: bool) -> Vec<(String, String)> {
    agents_on(active().as_deref(), hide_hidden)
}

pub fn scoped_agents(
    hide_hidden: bool,
    members: Option<StoredValue<Vec<String>>>,
) -> Signal<Vec<(String, String)>> {
    let machine = StoredValue::new(active());
    Signal::derive(move || {
        machine
            .with_value(|m| agents_on(m.as_deref(), hide_hidden))
            .into_iter()
            .filter(|(id, _)| members.is_none_or(|m| m.with_value(|ids| ids.contains(id))))
            .collect()
    })
}

pub fn selected_agent(options: Signal<Vec<(String, String)>>) -> RwSignal<String> {
    let agent = RwSignal::new(String::new());
    Effect::new(move |_| {
        let rows = options.get();
        if agent.with_untracked(|id| !rows.iter().any(|(c, _)| c == id)) {
            let next = rows
                .into_iter()
                .next()
                .map_or_else(String::new, |(id, _)| id);
            if agent.with_untracked(|id| id != &next) {
                agent.set(next);
            }
        }
    });
    agent
}

pub fn agent_selection(hide_hidden: bool) -> RwSignal<String> {
    selected_agent(scoped_agents(hide_hidden, None))
}

fn is_scoped_page(path: &str) -> bool {
    path == "/agents"
        || path.starts_with("/agents?")
        || path.starts_with("/agents/")
        || path.starts_with("/projects/")
        || path.starts_with("/rooms/")
}

/// Whether `machine` is this device or another of the owner's machines, whose
/// automations and settings open here too.
pub fn owned(machine: Option<String>) -> Memo<bool> {
    let machines = use_context::<ReadSignal<Option<Result<crate::shell::Machines, String>>>>();
    Memo::new(move |_| {
        let Some(id) = &machine else { return true };
        machines.is_some_and(|machines| {
            machines.with(|list| {
                let list = list.as_ref().and_then(|list| list.as_ref().ok());
                let mut machines = list.iter().flat_map(|list| &list.machines);
                machines.any(|machine| machine.id == *id && machine.same_owner)
            })
        })
    })
}

/// The page `path` (`/agents`, `/agents/...`, `/projects/...`, `/rooms/...`)
/// on `machine`.
pub fn page_on(machine: Option<&str>, path: &str) -> String {
    match machine {
        Some(machine) if is_scoped_page(path) => format!("/machines/{machine}{path}"),
        _ => path.to_owned(),
    }
}

/// [`page_on`] for any page of `machine`, its Settings included. Pairing and
/// Hub settings stay on this device.
pub fn link_on(machine: Option<&str>, path: &str) -> String {
    match machine {
        Some(machine)
            if path.starts_with("/settings/")
                && !matches!(path, "/settings/machines" | "/settings/hub") =>
        {
            crate::settings::target_url(path, &crate::router::current(), machine)
        }
        _ => page_on(machine, path),
    }
}

/// [`link_on`] for the current view.
pub fn link(path: &str) -> String {
    link_on(current().as_deref(), path)
}

/// Chief of Staff handles always resolve locally. A remote link must keep
/// both IDs even when the two machines use the same built-in agent ID.
pub fn agent_on(machine: Option<&str>, id: &str, name: &str) -> String {
    if machine.is_some() {
        page_on(machine, &format!("/agents/{id}"))
    } else {
        crate::workspace_route::agent_path(id, Some(name))
    }
}

pub fn access_settings(machine: &str) -> String {
    access_settings_from(machine, &crate::router::current())
}

pub fn access_settings_from(machine: &str, from: &str) -> String {
    let url = crate::settings::section_url("/settings/machines", from);
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}machine={machine}")
}

/// [`api_on`] for the current view.
pub fn api(path: &str) -> String {
    api_on(current().as_deref(), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_on_a_paired_machine_go_through_the_forward_route() {
        assert_eq!(
            api_on(Some("m1"), "/api/agents/a1/turns?before=4"),
            "/api/machines/m1/forward/agents/a1/turns?before=4"
        );
        assert_eq!(
            api_on(Some("m1"), "/api/projects/p1"),
            "/api/machines/m1/forward/projects/p1"
        );
        assert_eq!(api_on(None, "/api/agents"), "/api/agents");
        assert_eq!(api_on(Some(""), "/api/agents"), "/api/agents");
        assert_eq!(
            api_on(Some("m1"), "/api/machines/m1/forward/skills"),
            "/api/machines/m1/forward/skills"
        );
        assert_eq!(page_on(Some("m1"), "/agents"), "/machines/m1/agents");
        assert_eq!(
            page_on(Some("m1"), "/agents/a1/conversations/t1"),
            "/machines/m1/agents/a1/conversations/t1"
        );
        assert_eq!(
            page_on(Some("m1"), "/projects/p1?projectTab=calendar"),
            "/machines/m1/projects/p1?projectTab=calendar"
        );
        assert_eq!(
            page_on(Some("m1"), "/rooms/r1?focus=t1"),
            "/machines/m1/rooms/r1?focus=t1"
        );
        assert_eq!(
            page_on(Some("m1"), "/settings/general"),
            "/settings/general"
        );
        assert_eq!(page_on(None, "/agents"), "/agents");
        assert_eq!(page_on(None, "/agents/a1"), "/agents/a1");
        assert_eq!(page_on(None, "/projects/p1"), "/projects/p1");
        assert_eq!(page_on(None, "/rooms/r1"), "/rooms/r1");
    }
}
