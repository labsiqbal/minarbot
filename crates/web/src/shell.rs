use crate::{
    agent_profile::{self, DialogTarget, Lifecycle},
    api, appearance,
    projects::{management, Commands, Project},
    settings,
};
use leptos::prelude::*;
use serde::Deserialize;
use std::collections::BTreeMap;
use wasm_bindgen::JsCast;

#[cfg(feature = "workspace")]
pub(crate) mod agents_board;
mod attention;
#[cfg(feature = "workspace")]
mod minarbots;
mod needs_you;
mod phone;
mod remote_guide;
mod remote_projects;
#[cfg(feature = "workspace")]
mod request_pulse;
mod sidebar_rows;
mod switcher;
mod workspace;

pub(crate) use needs_you::watch as needs_you;
pub(crate) use phone::phone_tabs;
#[cfg(feature = "workspace")]
pub(crate) use phone::track_editing;
#[cfg(feature = "workspace")]
pub(crate) use request_pulse::follow_requests;
// Hosted Hub links the shell module without the workspace app.
#[cfg_attr(feature = "hub", allow(unused_imports))]
pub(crate) use workspace::WorkspaceShell;

pub(crate) type RemoteProjectsMap = BTreeMap<String, Result<Projects, String>>;

/// Settings covers the workspace but leaves the underlying page mounted.
pub(crate) fn workspace_visible() -> Memo<bool> {
    let router = crate::router::get();
    Memo::new(move |_| {
        !router.is_some_and(|r| matches!(r.kind(), Some(crate::router::RouteKind::Settings(_))))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeviceFilter {
    All,
    ThisDevice,
    Remote(String),
}

#[derive(Clone, Copy)]
pub(crate) struct SelectedDevice(pub RwSignal<DeviceFilter>);

fn is_project_list(path: &str) -> bool {
    crate::router::get()
        .is_some_and(|r| r.kind_of(path) == Some(crate::router::RouteKind::ProjectList))
}

fn is_automation(path: &str) -> bool {
    crate::router::RouteKind::parse(path) == Some(crate::router::RouteKind::Automation)
}

/// In automations and the phone's Projects list, switching devices only
/// filters the page.
/// Elsewhere, leave any open composer before showing a different machine.
fn switch_device(selected: Option<RwSignal<DeviceFilter>>, next: DeviceFilter) {
    let router = crate::router::get();
    let path = router.map_or_else(crate::router::current, crate::router::Router::page_path);
    let current = machine_from_path(&path);
    let target = match &next {
        _ if is_project_list(&path) || is_automation(&path) => None,
        DeviceFilter::Remote(id) if current.as_ref() != Some(id) => {
            Some(format!("/machines/{id}/agents"))
        }
        DeviceFilter::All | DeviceFilter::ThisDevice if current.is_some() => {
            Some("/agents".to_owned())
        }
        _ => None,
    };
    if let Some(selected) = selected {
        selected.set(next);
    }
    if let Some(target) = target {
        crate::router::open(&target);
    }
}

pub(crate) fn machine_from_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/machines/")?;
    let machine = rest.split('/').next()?;
    crate::workspace_route::valid_id(machine).then(|| machine.to_ascii_lowercase())
}

fn can_create_conversation(path: &str, data: &Directory) -> bool {
    if crate::workspace_route::is_vulp_path(path) {
        return data.guide.as_ref().is_some_and(|guide| !guide.hidden);
    }
    path.strip_prefix("/agents/")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|id| {
            data.agents
                .iter()
                .any(|agent| agent.id == id && !agent.hidden)
        })
}

fn start_conversation() {
    if let Ok(event) = web_sys::Event::new("minarbot:new-conversation") {
        let _ = window().dispatch_event(&event);
    }
}

#[derive(Clone, Deserialize)]
pub(crate) struct Directory {
    pub agents: Vec<Agent>,
    pub guide: Option<Agent>,
    #[serde(default)]
    pub configured: bool,
    #[serde(default, rename = "hubAvailable")]
    pub hub_available: bool,
    #[serde(default, rename = "defaultModel")]
    pub default_model: String,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Agent {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub runnable: bool,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub avatar_revision: u64,
    #[serde(default)]
    pub visibility_revision: u64,
    #[serde(default)]
    pub builtin: bool,
    #[serde(flatten)]
    pub profile: agent_profile::Profile,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Projects {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub root: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Summary {
    pub agent: String,
    #[serde(default)]
    pub needs_you: u32,
    #[serde(default)]
    pub status: String,
}

#[derive(Deserialize)]
struct Summaries {
    summaries: Vec<Summary>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Machines {
    pub machines: Vec<Machine>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Machine {
    pub id: String,
    pub name: String,
    pub origin: Option<String>,
    pub status: String,
    #[serde(default, rename = "agentCount")]
    pub agent_count: Option<usize>,
    pub agents: Vec<MachineAgent>,
    #[serde(flatten)]
    pub agent_setup: agent_profile::AgentSetup,
    /// Whether that machine lets this one use its agents fully.
    #[serde(default, rename = "agentAccess")]
    pub agent_access: bool,
    #[serde(default, rename = "sameOwner")]
    pub same_owner: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct RefreshMachines(pub crate::connection_ui::UiAction);

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct MachineAgent {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, rename = "visibilityRevision")]
    pub visibility_revision: u64,
}

pub(crate) fn machine_status(status: &str) -> &'static str {
    match status {
        "online" => "Online",
        "stale" => "Stale",
        "offline" => "Offline",
        "unauthorized" => "Unauthorized",
        "version-mismatch" => "Version mismatch",
        _ => "Unavailable",
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Icons {
    panel: String,
    #[allow(dead_code)]
    filter: String,
    settings: String,
    routines: String,
    workflows: String,
    calendar: String,
    #[allow(dead_code)]
    search: String,
    book: String,
    quick_search: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    close: String,
    #[serde(default)]
    settings_choices: Vec<switcher::Setting>,
    pub info: String,
    pub voice: String,
    pub monitor: String,
    pub plus: String,
    pub folder: String,
    pub folder_open: String,
    pub hash: String,
    pub chevron: String,
}

#[derive(Clone, Copy)]
pub(crate) struct DirectoryRefresh(pub Callback<()>);

const COLLAPSED: &str = "minarbot:sidebar-collapsed";
const AUTOMATION: &str = "minarbot:sidebar-automation";

fn preference(key: &str) -> Option<String> {
    window()
        .local_storage()
        .ok()
        .flatten()?
        .get_item(key)
        .ok()?
}

fn save_preference(key: &str, value: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(key, value);
    }
}

#[cfg(test)]
fn strip_block_prefix(line: &str) -> &str {
    let mut s = line.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix('>') {
            s = rest.trim_start();
            continue;
        }
        let hashes = s.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            let after = &s[hashes..];
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                s = after.trim_start();
                continue;
            }
        }
        let mut stripped_list = false;
        for marker in ["- ", "* ", "+ "] {
            if let Some(rest) = s.strip_prefix(marker) {
                s = rest.trim_start();
                for check in ["[ ]", "[x]", "[X]"] {
                    if let Some(after) = s.strip_prefix(check) {
                        if after.is_empty() || after.starts_with(char::is_whitespace) {
                            s = after.trim_start();
                        }
                    }
                }
                stripped_list = true;
                break;
            }
        }
        if !stripped_list {
            break;
        }
    }
    s
}

#[cfg(test)]
fn plain_preview(text: &str) -> String {
    let stripped = text
        .lines()
        .map(strip_block_prefix)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    without_link_targets(&stripped)
        .replace(['*', '_', '~', '`'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
fn without_link_targets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|middle| {
            let label = &rest[open + 1..open + middle];
            let target = open + middle + 2;
            let end = target + rest[target..].find(')')?;
            (!label.contains(['[', ']'])).then_some((label, end))
        });
        if let Some((label, end)) = link {
            out.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
            out.push_str(label);
            rest = &rest[end + 1..];
        } else {
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{can_create_conversation, machine_from_path, plain_preview, Directory};

    #[test]
    fn conversation_creation_covers_chief_of_staff_and_visible_agents() -> Result<(), String> {
        let vulp = crate::workspace_route::VULP_AGENT_ID;
        let regular = "00000000-0000-4000-8000-000000000010";
        let hidden = "00000000-0000-4000-8000-000000000011";
        let thread = "00000000-0000-4000-8000-000000000099";
        let directory: Directory = serde_json::from_value(serde_json::json!({
            "agents": [
                {"id": regular, "name": "Kira", "hidden": false},
                {"id": hidden, "name": "Old", "hidden": true}
            ],
            "guide": {"id": vulp, "name": "Vulp", "hidden": false, "builtin": true}
        }))
        .map_err(|err| err.to_string())?;

        for path in [
            "/@vulp",
            &format!("/@vulp/conversations/{thread}"),
            "/vulp",
            &format!("/vulp/conversations/{thread}"),
            &format!("/agents/{vulp}"),
            &format!("/agents/{vulp}/conversations/{thread}"),
            &format!("/agents/{regular}"),
            &format!("/agents/{regular}/conversations/{thread}"),
        ] {
            if !can_create_conversation(path, &directory) {
                return Err(format!("expected New conversation enabled on {path}"));
            }
        }
        for path in [
            &format!("/agents/{hidden}"),
            "/rooms/00000000-0000-4000-8000-000000000020",
            "/projects/00000000-0000-4000-8000-000000000030",
        ] {
            if can_create_conversation(path, &directory) {
                return Err(format!("expected New conversation disabled on {path}"));
            }
        }
        let mut hidden_guide = directory;
        if let Some(guide) = hidden_guide.guide.as_mut() {
            guide.hidden = true;
        }
        if can_create_conversation("/@vulp", &hidden_guide) {
            return Err("hidden Chief of Staff should not offer New conversation".into());
        }
        Ok(())
    }

    #[test]
    fn preview_shows_link_labels_without_targets() {
        assert_eq!(
            plain_preview(
                "[hello.py](/api/agents/a/files/b) sudah **dibuat**: ![chart](x.png) [x]"
            ),
            "hello.py sudah dibuat: chart [x]"
        );
    }

    #[test]
    fn preview_strips_markdown_block_prefixes() {
        assert_eq!(
            plain_preview("## Selesai: landing page Vela One dibuat"),
            "Selesai: landing page Vela One dibuat"
        );
        assert_eq!(
            plain_preview("# Heading\n> Quoted line\n- [x] Done task\n- [ ] Open task"),
            "Heading Quoted line Done task Open task"
        );
    }

    #[test]
    fn machine_from_path_extracts_valid_machine_uuid() {
        let id = "00000000-0000-4000-8000-000000000011";
        assert_eq!(
            machine_from_path(&format!("/machines/{id}/projects/p1")),
            Some(id.to_owned())
        );
        assert_eq!(
            machine_from_path(&format!("/machines/{id}/agents")),
            Some(id.to_owned())
        );
        assert_eq!(machine_from_path("/agents"), None);
    }
}
