// Settings sections, shared by the browser and Axum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsRoute {
    /// `/settings`: the section list on a phone; General elsewhere.
    Index,
    General,
    Appearance,
    Voice,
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
    Hub,
    ConnectedApps,
    Mcp,
    Skills,
}

impl SettingsRoute {
    pub fn title(self) -> &'static str {
        match self {
            Self::Index => "Settings",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Voice => "Voice",
            Self::Machines => "Machines",
            Self::Devices => "Devices",
            Self::Computer => "Computer",
            Self::Updates => "Updates",
            Self::Usage => "Usage",
            Self::Data => "Shared data",
            Self::Backup => "Backup & restore",
            Self::External => "External access",
            Self::Providers => "Providers",
            Self::Vault => "Vault",
            Self::Email => "Email",
            Self::Decisions => "Decision model",
            Self::Hub => "minarbot.com",
            Self::ConnectedApps => "Connected apps",
            Self::Mcp => "MCP connections",
            Self::Skills => "Skills",
        }
    }

    pub fn from_path(path: &str) -> Option<Self> {
        match path {
            "/settings" => Some(Self::Index),
            "/settings/general" => Some(Self::General),
            "/settings/appearance" => Some(Self::Appearance),
            "/settings/voice" => Some(Self::Voice),
            "/settings/machines" => Some(Self::Machines),
            "/settings/devices" => Some(Self::Devices),
            "/settings/computer" => Some(Self::Computer),
            "/settings/updates" => Some(Self::Updates),
            "/settings/usage" => Some(Self::Usage),
            "/settings/data" => Some(Self::Data),
            "/settings/backup" => Some(Self::Backup),
            "/settings/mcp-server" => Some(Self::External),
            "/settings/providers" => Some(Self::Providers),
            "/settings/vault" => Some(Self::Vault),
            "/settings/email" => Some(Self::Email),
            "/settings/decisions" => Some(Self::Decisions),
            "/settings/hub" => Some(Self::Hub),
            "/settings/connected-apps" => Some(Self::ConnectedApps),
            "/settings/mcp" => Some(Self::Mcp),
            "/settings/skills" => Some(Self::Skills),
            _ => None,
        }
    }
}
