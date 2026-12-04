//! Views of a paired machine's agents. The conversation, its panels and the
//! agent form talk to that machine through this Minarbot, which forwards
//! agent requests over the pairing, so their API paths and page links carry
//! the machine.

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

/// The page `path` (`/agents/...`) for an agent on `machine`.
pub fn page_on(machine: Option<&str>, path: &str) -> String {
    match machine {
        Some(machine) if path.starts_with("/agents/") => format!("/machines/{machine}{path}"),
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
        assert_eq!(api_on(None, "/api/agents"), "/api/agents");
        assert_eq!(
            page_on(Some("m1"), "/agents/a1/conversations/t1"),
            "/machines/m1/agents/a1/conversations/t1"
        );
        assert_eq!(
            page_on(Some("m1"), "/settings/general"),
            "/settings/general"
        );
        assert_eq!(page_on(None, "/agents/a1"), "/agents/a1");
    }
}
