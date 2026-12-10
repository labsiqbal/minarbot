//! The paths the app serves as pages.

/// Whether `path` is a page of the app, served its document.
pub(crate) fn navigation(path: &str) -> bool {
    fn id(value: &str) -> bool {
        value.len() == 36
            && value.bytes().enumerate().all(|(index, byte)| {
                if [8, 13, 18, 23].contains(&index) {
                    byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            })
    }
    fn handle(value: &str) -> bool {
        value.strip_prefix('@').is_some_and(|slug| {
            !slug.is_empty()
                && slug.len() <= 64
                && slug
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    }
    let parts: Vec<_> = path.split('/').skip(1).collect();
    match parts.as_slice() {
        [""]
        | ["welcome"]
        | ["vulp"]
        | ["agents"]
        | ["routines"]
        | ["workflows"]
        | ["calendar"]
        | ["settings"] => true,
        [slug] if handle(slug) => true,
        // An earlier settings path that still opens.
        ["settings", "engines"] => true,
        ["settings", _] => crate::appearance::SettingsRoute::from_path(path).is_some(),
        ["vulp", "conversations", thread] => id(thread),
        [slug, "conversations", thread] if handle(slug) => id(thread),
        ["agents" | "rooms" | "projects", value] => id(value),
        ["agents", agent, "inbox"] => id(agent),
        ["agents", agent, "conversations", thread] => id(agent) && id(thread),
        // A paired machine's agents, projects, rooms and conversations.
        ["machines", machine, "agents"] => id(machine),
        ["machines", machine, "agents" | "projects" | "rooms", value] => id(machine) && id(value),
        ["machines", machine, "agents", agent, "conversations", thread] => {
            id(machine) && id(agent) && id(thread)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::navigation;
    #[test]
    fn navigation_matches_node_paths() {
        assert!(navigation("/settings/engines"));
        for path in [
            "/",
            "/welcome",
            "/vulp",
            "/vulp/conversations/00000000-0000-4000-8000-000000000001",
            "/@vulp",
            "/@jarvis",
            "/@chief-vulp/conversations/00000000-0000-4000-8000-000000000001",
            "/agents",
            "/routines",
            "/workflows",
            "/settings",
            "/settings/appearance",
            "/settings/email",
            "/agents/00000000-0000-4000-8000-000000000000",
            "/agents/00000000-0000-4000-8000-000000000000/inbox",
            "/agents/00000000-0000-4000-8000-000000000000/conversations/00000000-0000-4000-8000-000000000001",
            "/machines/00000000-0000-4000-8000-000000000002/agents",
            "/machines/00000000-0000-4000-8000-000000000002/agents/00000000-0000-4000-8000-000000000000",
            "/machines/00000000-0000-4000-8000-000000000002/agents/00000000-0000-4000-8000-000000000000/conversations/00000000-0000-4000-8000-000000000001",
            "/machines/00000000-0000-4000-8000-000000000002/projects/00000000-0000-4000-8000-000000000003",
            "/machines/00000000-0000-4000-8000-000000000002/rooms/00000000-0000-4000-8000-000000000004",
        ] {
            assert!(navigation(path), "{path}");
        }
        for path in [
            "/settings/craft-anything",
            "/settings/nope",
            "/@",
            "/@bad space",
            "/@vulp/nope",
            "/agents/malformed",
            "/machines/malformed/agents",
            "/machines/00000000-0000-4000-8000-000000000002/projects/deleted",
            "/machines/00000000-0000-4000-8000-000000000002/rooms/deleted",
            "/machines/00000000-0000-4000-8000-000000000002/inbox",
            "/machines/00000000-0000-4000-8000-000000000002/agents/00000000-0000-4000-8000-000000000000/inbox",
            "/rooms/deleted",
            "/projects/deleted",
            "/nonsense/path",
            "/missing.txt",
        ] {
            assert!(!navigation(path), "{path}");
        }
    }
}
