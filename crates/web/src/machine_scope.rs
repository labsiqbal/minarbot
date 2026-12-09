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

/// `path` (`/api/...`) on `machine`, forwarded through this Minarbot.
pub fn api_on(machine: Option<&str>, path: &str) -> String {
    match (machine, path.strip_prefix("/api/")) {
        (Some(machine), Some(rest)) => format!("/api/machines/{machine}/forward/{rest}"),
        _ => path.to_owned(),
    }
}

fn is_scoped_page(path: &str) -> bool {
    path == "/agents"
        || path.starts_with("/agents?")
        || path.starts_with("/agents/")
        || path.starts_with("/projects/")
        || path.starts_with("/rooms/")
}

/// The page `path` (`/agents`, `/agents/...`, `/projects/...`, `/rooms/...`)
/// on `machine`.
pub fn page_on(machine: Option<&str>, path: &str) -> String {
    match machine {
        Some(machine) if is_scoped_page(path) => format!("/machines/{machine}{path}"),
        _ => path.to_owned(),
    }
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
