use super::*;

#[test]
fn guide_pages_link_only_known_screens() -> Result<()> {
    let screens = screens()?;
    let missing: Vec<&str> = PAGES
        .split("[[")
        .skip(1)
        .filter_map(|rest| rest.split_once("]]").map(|(key, _)| key))
        .filter(|key| screens.get(*key).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "guide links without a screen: {missing:?}"
    );
    Ok(())
}

/// Vulp's screen for each Settings section. A new section must choose one.
fn settings_screen(route: crate::appearance::SettingsRoute) -> Option<&'static str> {
    use crate::appearance::SettingsRoute::*;
    match route {
        Index => None,
        // minarbot.com is not available yet.
        Hub => None,
        General => Some("settings.general"),
        Voice => Some("settings.voice"),
        Appearance => Some("settings.appearance"),
        Machines => Some("settings.machines"),
        Devices => Some("settings.devices"),
        Computer => Some("settings.computer"),
        Updates => Some("settings.updates"),
        Usage => Some("settings.usage"),
        Data => Some("settings.data"),
        Backup => Some("settings.backup"),
        External => Some("settings.external"),
        Providers => Some("settings.providers"),
        Vault => Some("settings.vault"),
        Email => Some("settings.email"),
        Decisions => Some("settings.decisions"),
        ConnectedApps => Some("settings.connected-apps"),
        Mcp => Some("settings.mcp"),
        Skills => Some("settings.skills"),
    }
}

#[test]
fn guide_pages_cover_every_settings_section() -> Result<()> {
    use crate::appearance::SettingsRoute::*;
    let screens = screens()?;
    let mut missing = Vec::new();
    for route in [
        General,
        Voice,
        Appearance,
        Machines,
        Devices,
        Computer,
        Updates,
        Usage,
        Data,
        Backup,
        External,
        Providers,
        Vault,
        Email,
        Decisions,
        ConnectedApps,
        Mcp,
        Skills,
    ] {
        let key = settings_screen(route).ok_or_else(Failure::storage)?;
        let path = screens.get(key).map(|screen| string(screen, "path"));
        if path.and_then(crate::appearance::SettingsRoute::from_path) != Some(route)
            || !PAGES.contains(&format!("[[{key}]]"))
        {
            missing.push(key);
        }
    }
    assert!(
        missing.is_empty(),
        "Settings sections Vulp does not describe: {missing:?}"
    );
    Ok(())
}
