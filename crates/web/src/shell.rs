use crate::{
    agent_profile::{self, DialogTarget, Lifecycle},
    api, appearance,
    projects::{management, Commands, Project},
    settings,
};
use leptos::prelude::*;
use serde::Deserialize;
use wasm_bindgen::JsCast;

mod attention;
mod phone;
mod sidebar_rows;
mod switcher;
mod workspace;

pub(crate) use phone::phone_tabs;
// Hosted Hub links the shell module without the workspace app.
#[cfg_attr(feature = "hub", allow(unused_imports))]
pub(crate) use workspace::WorkspaceShell;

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

#[derive(Clone, Deserialize)]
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
    pub provider_available: Option<bool>,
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
struct Projects {
    projects: Vec<Project>,
    #[serde(default)]
    root: String,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Summary {
    agent: String,
    #[serde(default)]
    needs_you: u32,
    #[serde(default)]
    preview: String,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default, rename = "latestThread")]
    latest_thread: Option<String>,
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
    pub status: String,
    #[serde(default, rename = "agentCount")]
    agent_count: Option<usize>,
    agents: Vec<MachineAgent>,
    #[serde(flatten)]
    pub agent_setup: agent_profile::AgentSetup,
    /// Whether that machine lets this one use its agents fully.
    #[serde(default, rename = "agentAccess")]
    pub agent_access: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct RefreshMachines(pub crate::connection_ui::UiAction);

#[derive(Clone, Deserialize, PartialEq)]
struct MachineAgent {
    id: String,
    name: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default, rename = "visibilityRevision")]
    visibility_revision: u64,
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
    filter: String,
    settings: String,
    routines: String,
    workflows: String,
    calendar: String,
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

fn plain_preview(text: &str) -> String {
    // ponytail: strip block and inline markers; render the full Markdown only in the transcript.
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

/// `[label](target)` and `![alt](target)` become their label.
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

fn relative_time(value: &str) -> String {
    let age = js_sys::Date::now() - js_sys::Date::parse(value);
    if !age.is_finite() {
        return String::new();
    }
    let minutes = (age.max(0.0) / 60_000.0).floor() as u64;
    if minutes < 60 {
        format!("{}m", minutes.max(1))
    } else if minutes < 1_440 {
        format!("{}h", minutes / 60)
    } else {
        format!("{}d", minutes / 1_440)
    }
}

/// A sidebar agent row's context menu and its keyboard shortcuts open the
/// row's actions.
fn agent_context_menu(event: web_sys::MouseEvent) {
    event.prevent_default();
    open_agent_actions(event.current_target());
}

fn agent_menu_key(event: web_sys::KeyboardEvent) {
    if event.key() == "ContextMenu" || event.shift_key() && event.key() == "F10" {
        event.prevent_default();
        open_agent_actions(event.current_target());
    }
}

fn open_agent_actions(target: Option<web_sys::EventTarget>) {
    if let Some(button) = target
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        .and_then(|row| row.query_selector(".agent-actions").ok().flatten())
        .and_then(|button| button.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = button.focus();
        button.click();
    }
}

#[cfg(test)]
mod tests {
    use super::plain_preview;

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
}
