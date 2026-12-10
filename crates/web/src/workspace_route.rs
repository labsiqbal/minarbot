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

#[allow(dead_code)]
pub const VULP_AGENT_ID: &str = "00000000-0000-4000-8000-000000000005";

#[allow(dead_code)]
pub fn valid_handle(segment: &str) -> bool {
    segment.strip_prefix('@').is_some_and(|slug| {
        !slug.is_empty()
            && slug.len() <= 64
            && slug
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

#[allow(dead_code)]
pub fn vulp_handle(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "/@vulp".into()
    } else {
        format!("/@{slug}")
    }
}

#[allow(dead_code)]
pub fn agent_path(id: &str, name: Option<&str>) -> String {
    if id.eq_ignore_ascii_case(VULP_AGENT_ID) {
        vulp_handle(name.unwrap_or("vulp"))
    } else {
        format!("/agents/{id}")
    }
}

#[allow(dead_code)]
pub fn is_vulp_path(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    if first == "vulp" || valid_handle(first) {
        return true;
    }
    let legacy = format!("/agents/{VULP_AGENT_ID}");
    path.eq_ignore_ascii_case(&legacy)
        || path
            .strip_prefix(&legacy)
            .is_some_and(|rest| rest.starts_with('/'))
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
