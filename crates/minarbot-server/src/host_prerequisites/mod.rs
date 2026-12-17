//! Unified host prerequisite checks for browser features, bubblewrap sandboxing,
//! and Computer desktop programs.
//!
//! All consumers (Browser panel, agent browser tools, `html_preview`, Computer
//! setup, System Health monitor, and Chief of Staff repair) read from this
//! module so platform detection, browser lookup, and distro-specific install
//! recipes stay consistent.

mod detect;
mod recipes;
mod repair;
#[cfg(test)]
mod tests;

use crate::sync::Mutex;
pub(crate) use recipes::evaluate;
pub(crate) use repair::{
    execute_recipe, is_allowed_sudo_command, RepairGuard, RepairOutput, RepairSecrets,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

const CACHE_TTL: Duration = Duration::from_secs(15);

macro_rules! chrome_deb_url {
    () => {
        "https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb"
    };
}
pub(super) use chrome_deb_url;

#[cfg(test)]
pub(crate) const CHROME_DEB_URL: &str = chrome_deb_url!();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Platform {
    Linux,
    Macos,
    Other,
}

impl Platform {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PackageManager {
    Apt,
    Dnf,
    Pacman,
    Zypper,
    Brew,
}

impl PackageManager {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Apt => "apt-get",
            Self::Dnf => "dnf",
            Self::Pacman => "pacman",
            Self::Zypper => "zypper",
            Self::Brew => "brew",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RecipeId {
    ChromeDebApt,
    ChromiumApt,
    ChromiumDnf,
    ChromiumPacman,
    ChromiumZypper,
    ChromeBrew,
    BwrapApt,
    BwrapDnf,
    BwrapPacman,
    BwrapZypper,
    PopplerApt,
    PopplerDnf,
    PopplerPacman,
    PopplerZypper,
    PopplerBrew,
}

impl RecipeId {
    pub(crate) const ALL: [Self; 15] = [
        Self::ChromeDebApt,
        Self::ChromiumApt,
        Self::ChromiumDnf,
        Self::ChromiumPacman,
        Self::ChromiumZypper,
        Self::ChromeBrew,
        Self::BwrapApt,
        Self::BwrapDnf,
        Self::BwrapPacman,
        Self::BwrapZypper,
        Self::PopplerApt,
        Self::PopplerDnf,
        Self::PopplerPacman,
        Self::PopplerZypper,
        Self::PopplerBrew,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ChromeDebApt => "chrome_deb_apt",
            Self::ChromiumApt => "chromium_apt",
            Self::ChromiumDnf => "chromium_dnf",
            Self::ChromiumPacman => "chromium_pacman",
            Self::ChromiumZypper => "chromium_zypper",
            Self::ChromeBrew => "chrome_brew",
            Self::BwrapApt => "bwrap_apt",
            Self::BwrapDnf => "bwrap_dnf",
            Self::BwrapPacman => "bwrap_pacman",
            Self::BwrapZypper => "bwrap_zypper",
            Self::PopplerApt => "poppler_apt",
            Self::PopplerDnf => "poppler_dnf",
            Self::PopplerPacman => "poppler_pacman",
            Self::PopplerZypper => "poppler_zypper",
            Self::PopplerBrew => "poppler_brew",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "chrome_deb_apt" => Some(Self::ChromeDebApt),
            "chromium_apt" => Some(Self::ChromiumApt),
            "chromium_dnf" => Some(Self::ChromiumDnf),
            "chromium_pacman" => Some(Self::ChromiumPacman),
            "chromium_zypper" => Some(Self::ChromiumZypper),
            "chrome_brew" => Some(Self::ChromeBrew),
            "bwrap_apt" => Some(Self::BwrapApt),
            "bwrap_dnf" => Some(Self::BwrapDnf),
            "bwrap_pacman" => Some(Self::BwrapPacman),
            "bwrap_zypper" => Some(Self::BwrapZypper),
            "poppler_apt" => Some(Self::PopplerApt),
            "poppler_dnf" => Some(Self::PopplerDnf),
            "poppler_pacman" => Some(Self::PopplerPacman),
            "poppler_zypper" => Some(Self::PopplerZypper),
            "poppler_brew" => Some(Self::PopplerBrew),
            _ => None,
        }
    }

    pub(crate) fn exec(self) -> recipes::RecipeExec {
        recipes::recipe_exec(self)
    }

    pub(crate) fn command(self, is_root: bool) -> String {
        recipes::recipe_command(self, is_root)
    }

    pub(crate) fn is_privileged(self) -> bool {
        recipes::recipe_is_privileged(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserCandidate {
    pub(crate) path: PathBuf,
    pub(crate) canonical: PathBuf,
    pub(crate) is_snap: bool,
}

impl BrowserCandidate {
    pub(crate) fn html_preview_compatible(&self, platform: Platform) -> bool {
        match platform {
            Platform::Linux => {
                !self.is_snap
                    && (self.canonical.starts_with("/usr")
                        || self.canonical.starts_with("/opt/google/chrome"))
            }
            Platform::Macos => true,
            Platform::Other => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BwrapProbe {
    Ok,
    Missing,
    Blocked,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostEnv {
    pub(crate) platform: Platform,
    pub(crate) arch: String,
    pub(crate) distro_id: Option<String>,
    pub(crate) distro_like: Vec<String>,
    pub(crate) distro_name: Option<String>,
    pub(crate) is_wsl: bool,
    pub(crate) package_manager: Option<PackageManager>,
    pub(crate) is_root: bool,
    pub(crate) has_sudo: bool,
    pub(crate) sudo_noninteractive: bool,
    pub(crate) browsers: Vec<BrowserCandidate>,
    pub(crate) bwrap: BwrapProbe,
    pub(crate) seatbelt: bool,
    pub(crate) pdftotext: Option<PathBuf>,
    pub(crate) computer_missing_programs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BrowserStatus {
    Ok,
    NotUsableForHtmlPreview,
    Missing,
}

impl BrowserStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NotUsableForHtmlPreview => "not_usable_for_html_preview",
            Self::Missing => "missing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BubblewrapStatus {
    Ok,
    Missing,
    Blocked,
    Unsupported,
}

impl BubblewrapStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Missing => "missing",
            Self::Blocked => "blocked",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PdfToolsStatus {
    Ok,
    Missing,
}

impl PdfToolsStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Missing => "missing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ComputerStatus {
    Ok,
    Missing,
    Unsupported,
}

impl ComputerStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Missing => "missing",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FixRecipe {
    pub(crate) summary: String,
    pub(crate) package: Option<String>,
    pub(crate) command: Option<String>,
    pub(crate) recipe_id: Option<RecipeId>,
    pub(crate) needs_sudo: bool,
    pub(crate) sudo_needs_password: bool,
    pub(crate) can_apply: bool,
    pub(crate) supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserCheck {
    pub(crate) status: BrowserStatus,
    pub(crate) detail: String,
    pub(crate) path: Option<PathBuf>,
    pub(crate) html_preview_path: Option<PathBuf>,
    pub(crate) needed_for: Vec<&'static str>,
    pub(crate) fix: Option<FixRecipe>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BubblewrapCheck {
    pub(crate) status: BubblewrapStatus,
    pub(crate) detail: String,
    pub(crate) needed_for: Vec<&'static str>,
    pub(crate) fix: Option<FixRecipe>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PdfToolsCheck {
    pub(crate) status: PdfToolsStatus,
    pub(crate) detail: String,
    pub(crate) path: Option<PathBuf>,
    pub(crate) needed_for: Vec<&'static str>,
    pub(crate) fix: Option<FixRecipe>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputerCheck {
    pub(crate) status: ComputerStatus,
    pub(crate) detail: String,
    pub(crate) missing_programs: Vec<String>,
    pub(crate) needed_for: Vec<&'static str>,
    pub(crate) fix: Option<FixRecipe>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostReport {
    pub(crate) platform: Platform,
    pub(crate) arch: String,
    pub(crate) distro: Option<String>,
    pub(crate) distro_id: Option<String>,
    pub(crate) is_wsl: bool,
    pub(crate) package_manager: Option<PackageManager>,
    pub(crate) browser: BrowserCheck,
    pub(crate) bubblewrap: BubblewrapCheck,
    pub(crate) seatbelt: bool,
    pub(crate) pdftotext: PdfToolsCheck,
    pub(crate) computer: ComputerCheck,
}

impl HostReport {
    /// Returns the structured JSON representation for Chief of Staff tools and
    /// post-Apply repair reports.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "platform": self.platform.as_str(),
            "arch": self.arch,
            "distro": self.distro,
            "distroId": self.distro_id,
            "isWsl": self.is_wsl,
            "packageManager": self.package_manager.map(PackageManager::as_str),
            "checks": [
                {
                    "id": "browser",
                    "name": "Chrome or Chromium",
                    "status": self.browser.status.as_str(),
                    "detail": self.browser.detail,
                    "path": self.browser.path.as_ref().map(|p| p.display().to_string()),
                    "htmlPreviewPath": self.browser.html_preview_path.as_ref().map(|p| p.display().to_string()),
                    "neededFor": self.browser.needed_for,
                    "fix": self.browser.fix,
                },
                {
                    "id": "bubblewrap",
                    "name": "bubblewrap",
                    "status": self.bubblewrap.status.as_str(),
                    "detail": self.bubblewrap.detail,
                    "neededFor": self.bubblewrap.needed_for,
                    "fix": self.bubblewrap.fix,
                },
                {
                    "id": "pdftotext",
                    "name": "pdftotext (Poppler)",
                    "status": self.pdftotext.status.as_str(),
                    "detail": self.pdftotext.detail,
                    "path": self.pdftotext.path.as_ref().map(|p| p.display().to_string()),
                    "neededFor": self.pdftotext.needed_for,
                    "fix": self.pdftotext.fix,
                },
                {
                    "id": "computer",
                    "name": "Computer desktop programs",
                    "status": self.computer.status.as_str(),
                    "detail": self.computer.detail,
                    "missingPrograms": self.computer.missing_programs,
                    "neededFor": self.computer.needed_for,
                    "fix": self.computer.fix,
                },
            ],
            "browser": {
                "status": self.browser.status.as_str(),
                "detail": self.browser.detail,
                "path": self.browser.path.as_ref().map(|p| p.display().to_string()),
                "htmlPreviewPath": self.browser.html_preview_path.as_ref().map(|p| p.display().to_string()),
                "neededFor": self.browser.needed_for,
                "fix": self.browser.fix,
            },
            "bubblewrap": {
                "status": self.bubblewrap.status.as_str(),
                "detail": self.bubblewrap.detail,
                "neededFor": self.bubblewrap.needed_for,
                "fix": self.bubblewrap.fix,
            },
            "pdftotext": {
                "status": self.pdftotext.status.as_str(),
                "detail": self.pdftotext.detail,
                "path": self.pdftotext.path.as_ref().map(|p| p.display().to_string()),
                "neededFor": self.pdftotext.needed_for,
                "fix": self.pdftotext.fix,
            },
            "computer": {
                "status": self.computer.status.as_str(),
                "detail": self.computer.detail,
                "missingPrograms": self.computer.missing_programs,
                "neededFor": self.computer.needed_for,
                "fix": self.computer.fix,
            },
        })
    }

    /// Concise error explaining why `html_preview` cannot run on this host.
    /// Returns `None` when both browser and sandbox are ready for it.
    pub(crate) fn html_preview_problem(&self) -> Option<String> {
        if self.platform == Platform::Macos {
            return match (self.browser.status == BrowserStatus::Missing, self.seatbelt) {
                (true, false) => Some(format!(
                    "HTML preview requires Chrome or Chromium and macOS Seatbelt (/usr/bin/sandbox-exec).{}",
                    hint_suffix(self.browser.fix.as_ref())
                )),
                (true, true) => Some(format!(
                    "HTML preview requires Chrome or Chromium, which is not installed on this host.{}",
                    hint_suffix(self.browser.fix.as_ref())
                )),
                (false, false) => Some(
                    "HTML preview requires macOS Seatbelt (/usr/bin/sandbox-exec), which is not available on this host."
                        .into(),
                ),
                (false, true) => None,
            };
        }
        if self.platform != Platform::Linux {
            return Some("HTML preview is not supported on this platform.".into());
        }
        let browser_missing = self.browser.status == BrowserStatus::Missing;
        let browser_limited = self.browser.status == BrowserStatus::NotUsableForHtmlPreview;
        let bwrap_missing = self.bubblewrap.status == BubblewrapStatus::Missing;
        let bwrap_blocked = self.bubblewrap.status == BubblewrapStatus::Blocked;

        match (browser_missing, browser_limited, bwrap_missing, bwrap_blocked) {
            (true, _, true, _) => Some(format!(
                "HTML preview requires Chrome or Chromium and bubblewrap, and neither is installed on this host.{}",
                hint_suffix(self.browser.fix.as_ref())
            )),
            (true, _, _, true) => Some(format!(
                "HTML preview requires Chrome or Chromium (not installed) and unprivileged bubblewrap namespaces (blocked by this host).{}",
                hint_suffix(self.browser.fix.as_ref())
            )),
            (true, _, false, false) => Some(format!(
                "HTML preview requires Chrome or Chromium, which is not installed on this host.{}",
                hint_suffix(self.browser.fix.as_ref())
            )),
            (_, true, true, _) => Some(format!(
                "HTML preview requires a non-snap Chrome or Chromium under /usr or /opt/google/chrome and bubblewrap (not installed).{}",
                hint_suffix(self.browser.fix.as_ref())
            )),
            (_, true, _, true) => Some(
                "HTML preview requires a non-snap Chrome or Chromium under /usr or /opt/google/chrome, and bubblewrap user namespaces are blocked by this host."
                    .into(),
            ),
            (_, true, false, false) => Some(format!(
                "HTML preview cannot use the installed browser (snap Chromium or a binary outside /usr and /opt/google/chrome is inaccessible inside the bubblewrap sandbox).{}",
                hint_suffix(self.browser.fix.as_ref())
            )),
            (false, false, true, _) => Some(format!(
                "HTML preview requires bubblewrap (/usr/bin/bwrap), which is not installed on this host.{}",
                hint_suffix(self.bubblewrap.fix.as_ref())
            )),
            (false, false, false, true) => Some(
                "HTML preview requires bubblewrap to create unprivileged user namespaces, which this host blocks."
                    .into(),
            ),
            (false, false, false, false) => None,
        }
    }

    /// Concise error explaining why sandboxed PDF text extraction cannot run
    /// on this host. Returns `None` when both `pdftotext` and the host sandbox
    /// are ready.
    pub(crate) fn pdf_problem(&self) -> Option<String> {
        let missing_pdf = self.pdftotext.status == PdfToolsStatus::Missing;
        match self.platform {
            Platform::Linux => {
                let bwrap_missing = self.bubblewrap.status == BubblewrapStatus::Missing;
                let bwrap_blocked = self.bubblewrap.status == BubblewrapStatus::Blocked;
                match (missing_pdf, bwrap_missing, bwrap_blocked) {
                    (true, true, _) => Some(format!(
                        "PDF text extraction requires pdftotext (Poppler) and bubblewrap, and neither is installed on this host.{}",
                        hint_suffix(self.pdftotext.fix.as_ref())
                    )),
                    (true, _, _) => Some(format!(
                        "PDF text extraction requires pdftotext (Poppler), which is not installed on this host.{}",
                        hint_suffix(self.pdftotext.fix.as_ref())
                    )),
                    (false, true, _) => Some(format!(
                        "PDF text extraction requires bubblewrap (/usr/bin/bwrap), which is not installed on this host.{}",
                        hint_suffix(self.bubblewrap.fix.as_ref())
                    )),
                    (false, false, true) => Some(
                        "PDF text extraction requires bubblewrap to create unprivileged user namespaces, which this host blocks."
                            .into(),
                    ),
                    (false, false, false) => None,
                }
            }
            Platform::Macos => match (missing_pdf, self.seatbelt) {
                (_, false) => Some(
                    "PDF text extraction requires macOS Seatbelt (/usr/bin/sandbox-exec), which is not available on this host."
                        .into(),
                ),
                (true, true) => Some(format!(
                    "PDF text extraction requires pdftotext (Poppler), which is not installed on this host.{}",
                    hint_suffix(self.pdftotext.fix.as_ref())
                )),
                (false, true) => None,
            },
            Platform::Other => Some("PDF sandbox is unavailable on this platform.".into()),
        }
    }

    /// Concise guidance for an agent with Web access whose `browser_*` tools
    /// were withheld because this host has no supported browser.
    pub(crate) fn browser_unavailable_note(&self) -> Option<String> {
        if self.browser.status != BrowserStatus::Missing {
            return None;
        }
        Some(format!(
            "Browser checks (browser_* tools) are unavailable because no supported Chrome or Chromium browser is installed on this host.{} Tell the owner if visual browser verification could not run; the Chief of Staff can offer to install it.",
            hint_suffix(self.browser.fix.as_ref())
        ))
    }

    /// Formats host prerequisites for the Monitor tab's System Health strip and
    /// returns the count of actionable prerequisite alerts so System Health is
    /// never "all clear" when a core prerequisite is missing or unusable.
    pub(crate) fn monitor_health(
        &self,
        computer_ready: bool,
        computer_enabled: bool,
    ) -> (Vec<Value>, usize) {
        let mut items = Vec::with_capacity(3);
        let mut alerts = 0;

        let (browser_status, browser_detail, browser_fix, browser_fix_command) =
            match self.browser.status {
                BrowserStatus::Ok => ("ready", "Ready".to_owned(), None, None),
                BrowserStatus::NotUsableForHtmlPreview => {
                    alerts += 1;
                    (
                        "warn",
                        "Snap only (no HTML preview)".to_owned(),
                        self.browser
                            .fix
                            .as_ref()
                            .map(|f| f.command.clone().unwrap_or_else(|| f.summary.clone())),
                        self.browser.fix.as_ref().and_then(|f| f.command.clone()),
                    )
                }
                BrowserStatus::Missing => {
                    alerts += 1;
                    (
                        "error",
                        "Not installed".to_owned(),
                        self.browser
                            .fix
                            .as_ref()
                            .map(|f| f.command.clone().unwrap_or_else(|| f.summary.clone())),
                        self.browser.fix.as_ref().and_then(|f| f.command.clone()),
                    )
                }
            };
        items.push(json!({
            "id": "browser",
            "name": "Browser",
            "status": browser_status,
            "detail": browser_detail,
            "fix": browser_fix,
            "fixCommand": browser_fix_command,
            "href": Value::Null,
        }));

        let (bwrap_status, bwrap_detail, bwrap_fix, bwrap_fix_command) =
            match self.bubblewrap.status {
                BubblewrapStatus::Ok => ("ready", "Ready".to_owned(), None, None),
                BubblewrapStatus::Missing => {
                    alerts += 1;
                    (
                        "error",
                        "Not installed".to_owned(),
                        self.bubblewrap
                            .fix
                            .as_ref()
                            .map(|f| f.command.clone().unwrap_or_else(|| f.summary.clone())),
                        self.bubblewrap.fix.as_ref().and_then(|f| f.command.clone()),
                    )
                }
                BubblewrapStatus::Blocked => {
                    alerts += 1;
                    (
                        "error",
                        "Blocked by host".to_owned(),
                        self.bubblewrap.fix.as_ref().map(|f| f.summary.clone()),
                        None,
                    )
                }
                BubblewrapStatus::Unsupported => {
                    ("unsupported", "Not supported here".to_owned(), None, None)
                }
            };
        items.push(json!({
            "id": "bubblewrap",
            "name": "Sandbox",
            "status": bwrap_status,
            "detail": bwrap_detail,
            "fix": bwrap_fix,
            "fixCommand": bwrap_fix_command,
            "href": Value::Null,
        }));

        let (comp_status, comp_detail, comp_fix) = match self.computer.status {
            ComputerStatus::Unsupported => ("unsupported", "Not supported here".to_owned(), None),
            ComputerStatus::Ok => ("ready", "Ready".to_owned(), None),
            ComputerStatus::Missing if computer_ready => ("ready", "Ready".to_owned(), None),
            ComputerStatus::Missing if computer_enabled => {
                alerts += 1;
                (
                    "warn",
                    format!(
                        "Missing {} program{}",
                        self.computer.missing_programs.len(),
                        if self.computer.missing_programs.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                    Some("Finish Computer setup in Settings > Computer.".to_owned()),
                )
            }
            ComputerStatus::Missing => ("inactive", "Not set up".to_owned(), None),
        };
        items.push(json!({
            "id": "computer",
            "name": "Computer",
            "status": comp_status,
            "detail": comp_detail,
            "fix": comp_fix,
            "fixCommand": Value::Null,
            "href": "/settings/computer",
        }));

        (items, alerts)
    }
}

pub(crate) fn hint_suffix(fix: Option<&FixRecipe>) -> String {
    match fix.and_then(|f| f.command.as_deref()) {
        Some(cmd) => format!(" Fix: {cmd}"),
        None => fix.map(|f| format!(" {}", f.summary)).unwrap_or_default(),
    }
}

struct CachedReport {
    at: Instant,
    report: HostReport,
}

fn cache() -> &'static Mutex<Option<CachedReport>> {
    static CACHE: OnceLock<Mutex<Option<CachedReport>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Runs a fresh prerequisite check on this host and updates the short-TTL cache.
pub(crate) fn check_fresh() -> HostReport {
    let report = evaluate(&detect::probe_host());
    *cache().lock() = Some(CachedReport {
        at: Instant::now(),
        report: report.clone(),
    });
    report
}

/// Returns a recently cached prerequisite check (<= 15s) for frequent polls like
/// System Monitor, probing fresh when stale or absent.
pub(crate) fn check_cached() -> HostReport {
    {
        let guard = cache().lock();
        if let Some(cached) = guard.as_ref() {
            if cached.at.elapsed() < CACHE_TTL {
                return cached.report.clone();
            }
        }
    }
    check_fresh()
}

pub(crate) fn invalidate_cache() {
    *cache().lock() = None;
}

/// Unified browser binary lookup for the Browser panel, agent browser tools,
/// and Computer settings. Prefers a non-snap browser under `/usr` or
/// `/opt/google/chrome` when available, falling back to snap Chromium or macOS
/// `/Applications` browsers.
pub(crate) fn find_browser() -> Option<PathBuf> {
    let platform = detect::current_platform();
    let candidates = detect::discover_browsers(platform);
    candidates
        .iter()
        .find(|candidate| candidate.html_preview_compatible(platform))
        .or_else(|| candidates.first())
        .map(|candidate| candidate.path.clone())
}

/// Unified browser binary lookup for sandboxed `html_preview`.
pub(crate) fn html_preview_browser() -> Option<PathBuf> {
    let platform = detect::current_platform();
    if !matches!(platform, Platform::Linux | Platform::Macos) {
        return None;
    }
    detect::discover_browsers(platform)
        .into_iter()
        .find(|candidate| candidate.html_preview_compatible(platform))
        .map(|candidate| candidate.canonical)
}

/// Discovers the `pdftotext` binary on the current host (looking in `/usr/bin`
/// on Linux, and `/opt/homebrew/bin`, `/usr/local/bin`, `/opt/local/bin`, and
/// `PATH` on macOS).
pub(crate) fn find_pdftotext() -> Option<PathBuf> {
    detect::discover_pdftotext(detect::current_platform())
}

/// Runs the prerequisite check at server start and logs any missing or limited
/// core prerequisites (browser, bubblewrap) without blocking startup.
pub(crate) fn log_startup() {
    let report = check_fresh();
    if report.browser.status != BrowserStatus::Ok {
        eprintln!(
            "Minarbot host check: Chrome or Chromium — {}.{}",
            report.browser.detail,
            hint_suffix(report.browser.fix.as_ref())
        );
    }
    if matches!(
        report.bubblewrap.status,
        BubblewrapStatus::Missing | BubblewrapStatus::Blocked
    ) {
        eprintln!(
            "Minarbot host check: bubblewrap — {}.{}",
            report.bubblewrap.detail,
            hint_suffix(report.bubblewrap.fix.as_ref())
        );
    }
}
