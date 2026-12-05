//! The route configs each document embeds as JSON (`app.html`'s
//! `#appearance-config`, `hub.html`'s `#hub-presentation`): the palette list,
//! settings sections, MCP scope labels and every Lucide icon the client
//! draws, already sized, so the Wasm carries no icon set of its own.

use super::{themes, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};

const LUCIDE: &str = include_str!("../../../web/assets/lucide.json");
const SETTINGS_GROUPS: &str = include_str!("../../../web/assets/settings-groups.json");
const MCP_SCOPES: &str = include_str!("../../../web/assets/mcp-scopes.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsGroup {
    label: String,
    items: Vec<SettingsItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsItem {
    id: String,
    label: String,
    /// A key of `lucide.json`.
    icon: String,
}

struct Icons(Map<String, Value>);

impl Icons {
    /// The Lucide SVG `name` at `size` pixels; `lucide.json` stores them at 16.
    fn svg(&self, name: &str, size: u32) -> Result<String> {
        let icon = self
            .0
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("Missing Lucide icon {name}."))?;
        Ok(icon.replacen(
            r#"width="16" height="16""#,
            &format!(r#"width="{size}" height="{size}""#),
            1,
        ))
    }

    /// An object of `key: svg` in the order given.
    fn sized(&self, entries: &[(&str, &str, u32)]) -> Result<Map<String, Value>> {
        entries
            .iter()
            .map(|(key, name, size)| Ok(((*key).to_owned(), Value::from(self.svg(name, *size)?))))
            .collect()
    }

    /// Connection and Hub icons, sized by their key: compact actions at 14,
    /// the larger plus at 15, provider marks at 20 and the rest at 16.
    fn by_key(&self, entries: &[(&str, &str)]) -> Result<Map<String, Value>> {
        let entries = entries
            .iter()
            .map(|(key, name)| {
                let size = match *key {
                    "arrow-left" | "external-link" | "plus" | "search" => 14,
                    "plus-md" => 15,
                    "server" | "blocks" => 20,
                    _ => 16,
                };
                (*key, *name, size)
            })
            .collect::<Vec<_>>();
        self.sized(&entries)
    }

    fn choices(&self, items: &[&SettingsItem]) -> Result<Value> {
        items
            .iter()
            .map(|item| {
                Ok(json!({ "id": item.id, "label": item.label, "svg": self.svg(&item.icon, 16)? }))
            })
            .collect()
    }
}

/// `{name}-config.json` for each route group, `app` then `hub`.
pub(super) fn route_configs() -> Result<[(&'static str, String); 2]> {
    let icons = Icons(serde_json::from_str(LUCIDE)?);
    let groups: Vec<SettingsGroup> = serde_json::from_str(SETTINGS_GROUPS)?;
    let colors = themes::color_themes()?;
    Ok([
        (
            "app",
            serde_json::to_string(&app(&icons, &groups, colors.clone())?)?,
        ),
        ("hub", serde_json::to_string(&hub(&icons, colors)?)?),
    ])
}

fn app(icons: &Icons, groups: &[SettingsGroup], colors: Value) -> Result<Value> {
    let mut workspace = icons.sized(&[
        ("panel", "PanelLeft", 16),
        ("filter", "Filter", 15),
        ("settings", "Settings", 16),
        ("routines", "CalendarClock", 16),
        ("workflows", "Workflow", 16),
        ("calendar", "CalendarDays", 16),
        ("search", "Search", 15),
        ("quickSearch", "Search", 16),
        ("book", "BookOpen", 16),
        ("info", "Info", 14),
        ("voice", "Volume2", 16),
        ("monitor", "Monitor", 16),
        ("plug", "Plug", 15),
        ("plus", "Plus", 15),
        ("send", "Send", 15),
        ("check", "Check", 15),
        ("message", "MessageSquare", 16),
        ("close", "X", 16),
    ])?;
    let items = groups
        .iter()
        .flat_map(|group| &group.items)
        .collect::<Vec<_>>();
    workspace.insert("settingsChoices".into(), icons.choices(&items)?);
    workspace.extend(icons.sized(&[
        ("folder", "Folder", 16),
        ("folderOpen", "FolderOpen", 16),
        ("hash", "Hash", 16),
        ("chevron", "ChevronRight", 16),
    ])?);
    let groups = groups
        .iter()
        .map(|group| {
            let items = group.items.iter().collect::<Vec<_>>();
            Ok(json!({ "label": group.label, "items": icons.choices(&items)? }))
        })
        .collect::<Result<Vec<_>>>()?;
    let system = icons.sized(&[
        ("alert", "CircleAlert", 16),
        ("compactAlert", "CircleAlert", 15),
        ("info", "Info", 16),
        ("warn", "AlertTriangle", 16),
        ("close", "X", 16),
        ("monitor", "Monitor", 16),
        ("monitorEmpty", "Monitor", 18),
        ("download", "Download", 17),
        ("update", "ArrowDownToLine", 15),
        ("smartphone", "Smartphone", 16),
        ("database", "Database", 16),
        ("databaseEmpty", "Database", 18),
        ("key", "KeyRound", 16),
        ("keyEmpty", "KeyRound", 18),
        ("receipt", "Receipt", 18),
        ("plus", "Plus", 14),
        ("down", "ChevronDown", 14),
        ("left", "ChevronLeft", 16),
        ("right", "ChevronRight", 16),
        ("arrow", "ArrowRight", 13),
        ("copy", "Copy", 15),
        ("check", "Check", 15),
        ("more", "Ellipsis", 16),
        ("refresh", "RefreshCw", 15),
    ])?;
    let conversation = icons.sized(&[
        ("attach", "Plus", 16),
        ("send", "ArrowUp", 16),
        ("mic", "Mic", 14),
        ("stop", "Square", 14),
        ("chevron", "ChevronDown", 14),
        ("panel", "PanelRight", 16),
        ("search", "Search", 15),
        ("copy", "Copy", 14),
        ("fork", "GitFork", 14),
        ("restore", "RotateCcw", 14),
        ("edit", "Pencil", 14),
        ("listen", "Volume2", 14),
        ("up", "ChevronUp", 16),
        ("inspect", "Wrench", 14),
        ("close", "X", 16),
        ("chats", "MessageSquare", 14),
        ("files", "Files", 14),
        ("file", "FileText", 16),
        ("filter", "Filter", 15),
        ("settings", "Settings", 16),
        ("computer", "Monitor", 14),
        ("members", "Users", 14),
        ("shield", "ShieldCheck", 18),
        ("more", "Ellipsis", 16),
        ("external", "ExternalLink", 14),
        ("folder", "Folder", 16),
        ("next", "ChevronRight", 14),
        ("alert", "CircleAlert", 14),
        ("back", "ArrowLeft", 15),
        ("download", "Download", 15),
        ("globe", "Globe", 14),
        ("diff", "FileDiff", 14),
        ("branch", "GitBranch", 14),
        ("wrap", "WrapText", 15),
        ("book", "BookOpen", 15),
        ("summary", "ListRestart", 15),
    ])?;
    let connection = icons.by_key(&[
        ("arrow-left", "ArrowLeft"),
        ("blocks", "Blocks"),
        ("book", "BookOpen"),
        ("bot", "Bot"),
        ("brain", "Brain"),
        ("history", "History"),
        ("chevron-down", "ChevronDown"),
        ("chevron-left", "ChevronLeft"),
        ("chevron-right", "ChevronRight"),
        ("close", "X"),
        ("copy", "Copy"),
        ("ellipsis", "Ellipsis"),
        ("error", "CircleAlert"),
        ("external-link", "ExternalLink"),
        ("globe", "Globe"),
        ("check", "Check"),
        ("file", "FileText"),
        ("info", "Info"),
        ("key", "KeyRound"),
        ("link", "Link"),
        ("message", "MessageCircle"),
        ("package", "Package"),
        ("plug", "Plug"),
        ("plus", "Plus"),
        ("plus-md", "Plus"),
        ("download", "Download"),
        ("edit", "Pencil"),
        ("inbox", "Inbox"),
        ("eye", "Eye"),
        ("eye-off", "EyeOff"),
        ("trash", "Trash2"),
        ("folder", "Folder"),
        ("git-branch", "GitBranch"),
        ("refresh", "RefreshCw"),
        ("search", "Search"),
        ("server", "Server"),
        ("shield", "ShieldCheck"),
        ("warn", "AlertTriangle"),
        ("clock", "Clock"),
        ("workflow", "Workflow"),
        ("calendar", "CalendarDays"),
        ("undo", "Undo2"),
        ("redo", "Redo2"),
        ("slack", "Hash"),
        ("linear", "ListTodo"),
        ("sentry", "Siren"),
        ("github", "CircleDot"),
        ("schedule", "CalendarClock"),
        ("pause", "Pause"),
        ("play", "Play"),
    ])?;
    let scopes: Value = serde_json::from_str(MCP_SCOPES)?;
    Ok(json!({
        "colors": colors,
        "workspaceIcons": workspace,
        "groups": groups,
        "searchIcon": icons.svg("Search", 14)?,
        "closeIcon": icons.svg("X", 16)?,
        "errorIcon": icons.svg("CircleAlert", 16)?,
        "mcpScopes": scopes,
        "systemIcons": system,
        "conversationIcons": conversation,
        "connectionIcons": connection,
    }))
}

fn hub(icons: &Icons, colors: Value) -> Result<Value> {
    let mut hub = icons.by_key(&[
        ("bot", "Bot"),
        ("folder", "FolderOpen"),
        ("monitor", "Monitor"),
        ("logout", "LogOut"),
        ("users", "Users"),
        ("hash", "Hash"),
        ("refresh", "RefreshCw"),
        ("ellipsis", "Ellipsis"),
        ("send", "ArrowUp"),
        ("close", "X"),
        ("external-link", "ExternalLink"),
    ])?;
    hub.extend(icons.sized(&[
        ("brand", "Bot", 24),
        ("plus", "Plus", 15),
        ("chevron-down", "ChevronDown", 14),
    ])?);
    Ok(json!({ "colors": colors, "icons": hub }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    // SHA-256 of the configs Vite built before this generator replaced it.
    // Each document parses its config at start, so a byte change here is a
    // change the client sees; update a digest only for an intended change.
    const APP: &str = "583032a314b5003d6ec3f035bfde4b3608dca6f74c263bb75f55794b9041e4b7";
    const HUB: &str = "14c4a8bc18be8f135007275a69e8084c83116459cba075102f5cf1abb65eff59";

    #[test]
    fn route_configs_match_the_previous_build_byte_for_byte() -> Result<()> {
        for (name, config) in route_configs()? {
            let digest = format!("{:x}", Sha256::digest(config.as_bytes()));
            let expected = if name == "app" { APP } else { HUB };
            if digest != expected {
                return Err(format!("{name}-config.json changed: {digest}\n{config}").into());
            }
        }
        Ok(())
    }

    #[test]
    fn icons_are_sized_by_role() -> Result<()> {
        let [(_, app), (_, hub)] = route_configs()?;
        let app: Value = serde_json::from_str(&app)?;
        let hub: Value = serde_json::from_str(&hub)?;
        let size = |svg: &Value| -> Result<String> {
            let svg = svg.as_str().ok_or("icon is not a string")?;
            let start = svg.find("width=\"").ok_or("icon has no width")? + 7;
            let end = svg[start..].find('"').ok_or("unterminated width")?;
            Ok(svg[start..start + end].to_owned())
        };
        for (icon, expected) in [
            (&app["connectionIcons"]["plus"], "14"),
            (&app["connectionIcons"]["plus-md"], "15"),
            (&app["connectionIcons"]["server"], "20"),
            (&app["connectionIcons"]["bot"], "16"),
            (&app["systemIcons"]["arrow"], "13"),
            (&app["workspaceIcons"]["settingsChoices"][0]["svg"], "16"),
            (&hub["icons"]["brand"], "24"),
            (&hub["icons"]["external-link"], "14"),
        ] {
            let actual = size(icon)?;
            if actual != expected {
                return Err(format!("icon width {actual}, expected {expected}: {icon}").into());
            }
        }
        let keys = app
            .as_object()
            .ok_or("app config is not an object")?
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let order = [
            "colors",
            "workspaceIcons",
            "groups",
            "searchIcon",
            "closeIcon",
            "errorIcon",
            "mcpScopes",
            "systemIcons",
            "conversationIcons",
            "connectionIcons",
        ];
        if keys != order {
            return Err(format!("app config keys out of order: {keys:?}").into());
        }
        Ok(())
    }
}
