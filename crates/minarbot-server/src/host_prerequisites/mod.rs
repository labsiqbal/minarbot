//! Unified host prerequisite checks for browser features, bubblewrap sandboxing,
//! and Computer desktop programs.
//!
//! All consumers (Browser panel, agent browser tools, `html_preview`, Computer
//! setup, System Health monitor, and Chief of Staff repair) read from this
//! module so platform detection, browser lookup, and distro-specific install
//! recipes stay consistent.

mod detect;
mod recipes;
#[cfg(test)]
mod tests;

pub(crate) use recipes::evaluate;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const CHROME_DEB_URL: &str =
    "https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Platform {
    Linux,
    Macos,
    Other,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserCandidate {
    pub(crate) path: PathBuf,
    pub(crate) canonical: PathBuf,
    pub(crate) is_snap: bool,
}

impl BrowserCandidate {
    pub(crate) fn html_preview_compatible(&self, platform: Platform) -> bool {
        platform == Platform::Linux
            && !self.is_snap
            && (self.canonical.starts_with("/usr")
                || self.canonical.starts_with("/opt/google/chrome"))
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
    pub(crate) computer_missing_programs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BrowserStatus {
    Ok,
    NotUsableForHtmlPreview,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BubblewrapStatus {
    Ok,
    Missing,
    Blocked,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ComputerStatus {
    Ok,
    Missing,
    Unsupported,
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
    pub(crate) computer: ComputerCheck,
}

pub(crate) fn hint_suffix(fix: Option<&FixRecipe>) -> String {
    match fix.and_then(|f| f.command.as_deref()) {
        Some(cmd) => format!(" Fix: {cmd}"),
        None => fix.map(|f| format!(" {}", f.summary)).unwrap_or_default(),
    }
}

/// Runs a fresh prerequisite check on this host.
pub(crate) fn check_fresh() -> HostReport {
    evaluate(&detect::probe_host())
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

/// Unified browser binary lookup for sandboxed `html_preview` on Linux.
/// Returns the canonical path under `/usr` or `/opt/google/chrome`, rejecting
/// snap wrappers and non-Linux hosts.
pub(crate) fn html_preview_browser() -> Option<PathBuf> {
    let platform = detect::current_platform();
    if platform != Platform::Linux {
        return None;
    }
    detect::discover_browsers(platform)
        .into_iter()
        .find(|candidate| candidate.html_preview_compatible(platform))
        .map(|candidate| candidate.canonical)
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
