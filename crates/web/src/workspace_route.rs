// Shared workspace route ownership for Axum and Leptos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRoute {
    /// `/`: the default chat, the agent list on a phone.
    Home,
    /// `/welcome`: first run, a full page without the sidebar.
    Welcome,
    Routines,
    Workflows,
    Calendar,
    Project(String),
}

impl WorkspaceRoute {
    pub fn from_path(path: &str) -> Option<Self> {
        match path {
            "/" => return Some(Self::Home),
            "/welcome" => return Some(Self::Welcome),
            "/routines" => return Some(Self::Routines),
            "/workflows" => return Some(Self::Workflows),
            "/calendar" => return Some(Self::Calendar),
            _ => {}
        }
        let id = path.strip_prefix("/projects/")?;
        valid_id(id).then(|| Self::Project(id.to_ascii_lowercase()))
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Home => "Conversation",
            Self::Welcome => "Set up Minarbot",
            Self::Routines => "Routines",
            Self::Workflows => "Workflows",
            Self::Calendar => "Automation calendar",
            Self::Project(_) => "Project",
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
