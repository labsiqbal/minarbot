// Shared workspace route ownership for Axum and Leptos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRoute {
    /// `/`: the default chat, the agent list on a phone.
    Home,
    /// `/welcome`: first run, a full page without the sidebar.
    Welcome,
    /// `/agents` or `/machines/{machine}/agents`: the agent cards window.
    AgentsBoard(Option<String>),
    Routines,
    Workflows,
    Calendar,
    /// `/projects/{project}` or `/machines/{machine}/projects/{project}`.
    Project(Option<String>, String),
}

impl WorkspaceRoute {
    pub fn from_path(path: &str) -> Option<Self> {
        match path {
            "/" => return Some(Self::Home),
            "/welcome" => return Some(Self::Welcome),
            "/agents" => return Some(Self::AgentsBoard(None)),
            "/routines" => return Some(Self::Routines),
            "/workflows" => return Some(Self::Workflows),
            "/calendar" => return Some(Self::Calendar),
            _ => {}
        }
        if let Some(id) = path.strip_prefix("/projects/") {
            return valid_id(id).then(|| Self::Project(None, id.to_ascii_lowercase()));
        }
        let parts: Vec<_> = path.strip_prefix('/')?.split('/').collect();
        match parts.as_slice() {
            ["machines", machine, "agents"] if valid_id(machine) => {
                Some(Self::AgentsBoard(Some(machine.to_ascii_lowercase())))
            }
            ["machines", machine, "projects", id] if valid_id(machine) && valid_id(id) => Some(
                Self::Project(Some(machine.to_ascii_lowercase()), id.to_ascii_lowercase()),
            ),
            _ => None,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Home => "Conversation",
            Self::Welcome => "Set up Minarbot",
            Self::AgentsBoard(_) => "Agents",
            Self::Routines => "Routines",
            Self::Workflows => "Workflows",
            Self::Calendar => "Automation calendar",
            Self::Project(_, _) => "Project",
        }
    }
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(position, byte)| {
            if matches!(position, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}
