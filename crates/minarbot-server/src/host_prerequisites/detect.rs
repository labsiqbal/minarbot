//! Host detection helpers for `host_prerequisites`.

use super::{BrowserCandidate, BwrapProbe, HostEnv, PackageManager, Platform};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const BROWSER_NAMES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
];

const EXTRA_BROWSER_PATHS: &[&str] = &[
    "/snap/bin/chromium",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
];

const BWRAP: &str = "/usr/bin/bwrap";
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

const EXTRA_PDFTOTEXT_PATHS: &[&str] = &[
    "/opt/homebrew/bin/pdftotext",
    "/usr/local/bin/pdftotext",
    "/opt/local/bin/pdftotext",
];

const COMPUTER_HOST_REQUIREMENTS: &[&[&str]] = &[
    &["bwrap"],
    &["Xvnc", "Xtigervnc"],
    &["dbus-daemon"],
    &["xfwm4"],
    &["xfdesktop"],
    &["xfce4-panel"],
    &["xfce4-terminal"],
    &["xdotool"],
    &["scrot"],
];

pub(super) fn current_platform() -> Platform {
    if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "macos") {
        Platform::Macos
    } else {
        Platform::Other
    }
}

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|stat| stat.is_file() && stat.permissions().mode() & 0o111 != 0)
}

fn usr_bin_program(names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| Path::new("/usr/bin").join(name))
        .find(|path| is_executable_file(path))
}

fn path_program(names: &[&str]) -> Option<PathBuf> {
    if let Some(found) = usr_bin_program(names) {
        return Some(found);
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        for name in names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Detects whether a browser binary or wrapper script delegates to Snap.
/// Ubuntu's transitional `chromium` / `chromium-browser` apt packages install a
/// small shell wrapper under `/usr/bin` that invokes `/snap/bin/chromium` or
/// `snap run chromium`, which fails inside `html_preview`'s bubblewrap sandbox.
pub(super) fn is_snap_browser(path: &Path, canonical: &Path) -> bool {
    if path.starts_with("/snap")
        || canonical.starts_with("/snap")
        || canonical.starts_with("/var/lib/snapd")
    {
        return true;
    }
    let Ok(meta) = fs::metadata(canonical) else {
        return false;
    };
    if !meta.is_file() || meta.len() > 8192 {
        return false;
    }
    let Ok(file) = fs::File::open(canonical) else {
        return false;
    };
    let mut buf = Vec::with_capacity(meta.len() as usize);
    if file.take(8192).read_to_end(&mut buf).is_err() || !buf.starts_with(b"#!") {
        return false;
    }
    let text = String::from_utf8_lossy(&buf);
    text.contains("/snap/bin/")
        || text.contains("snap run")
        || text.contains("snap install")
        || text.contains("snapd")
}

pub(super) fn discover_browsers(platform: Platform) -> Vec<BrowserCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    let mut push = |path: PathBuf| {
        if !is_executable_file(&path) {
            return;
        }
        let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical.clone()) {
            return;
        }
        let is_snap = platform == Platform::Linux && is_snap_browser(&path, &canonical);
        candidates.push(BrowserCandidate {
            path,
            canonical,
            is_snap,
        });
    };

    // 1. Check /usr/bin first so native packages beat snap/PATH wrappers.
    for name in BROWSER_NAMES {
        push(Path::new("/usr/bin").join(name));
    }
    // 2. Check PATH entries (e.g., /usr/local/bin, /opt/homebrew/bin, custom PATH).
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in BROWSER_NAMES {
                push(dir.join(name));
            }
        }
    }
    // 3. Check well-known snap and macOS /Applications paths.
    for extra in EXTRA_BROWSER_PATHS {
        push(PathBuf::from(extra));
    }

    candidates
}

pub(super) fn parse_os_release(content: &str) -> (Option<String>, Vec<String>, Option<String>) {
    let mut id = None;
    let mut like = Vec::new();
    let mut pretty = None;
    let mut name = None;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let clean = val
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_owned();
        if clean.is_empty() {
            continue;
        }
        match key.trim() {
            "ID" => id = Some(clean.to_ascii_lowercase()),
            "ID_LIKE" => {
                like = clean
                    .split_whitespace()
                    .map(|part| part.to_ascii_lowercase())
                    .collect();
            }
            "PRETTY_NAME" => pretty = Some(clean),
            "NAME" => name = Some(clean),
            _ => {}
        }
    }
    (id, like, pretty.or(name))
}

fn detect_wsl() -> bool {
    if std::env::var_os("WSL_DISTRO_NAME").is_some() || std::env::var_os("WSL_INTEROP").is_some() {
        return true;
    }
    for path in ["/proc/sys/kernel/osrelease", "/proc/version"] {
        if let Ok(content) = fs::read_to_string(path) {
            let lower = content.to_ascii_lowercase();
            if lower.contains("microsoft") || lower.contains("wsl") {
                return true;
            }
        }
    }
    false
}

fn detect_package_manager(platform: Platform) -> Option<PackageManager> {
    match platform {
        Platform::Linux => {
            if path_program(&["apt-get"]).is_some() {
                Some(PackageManager::Apt)
            } else if path_program(&["dnf"]).is_some() {
                Some(PackageManager::Dnf)
            } else if path_program(&["pacman"]).is_some() {
                Some(PackageManager::Pacman)
            } else if path_program(&["zypper"]).is_some() {
                Some(PackageManager::Zypper)
            } else {
                None
            }
        }
        Platform::Macos => {
            if path_program(&["brew"]).is_some()
                || is_executable_file(Path::new("/opt/homebrew/bin/brew"))
                || is_executable_file(Path::new("/usr/local/bin/brew"))
            {
                Some(PackageManager::Brew)
            } else {
                None
            }
        }
        Platform::Other => None,
    }
}

fn probe_bwrap(platform: Platform) -> BwrapProbe {
    if platform != Platform::Linux {
        return BwrapProbe::Unsupported;
    }
    if !is_executable_file(Path::new(BWRAP)) {
        return BwrapProbe::Missing;
    }
    let check = if Path::new("/usr/bin/true").is_file() {
        "/usr/bin/true"
    } else {
        "/bin/true"
    };
    let ok = Command::new(BWRAP)
        .args([
            "--die-with-parent",
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "--",
            check,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if ok {
        BwrapProbe::Ok
    } else {
        BwrapProbe::Blocked
    }
}

pub(super) fn probe_seatbelt(platform: Platform) -> bool {
    platform == Platform::Macos && is_executable_file(Path::new(SANDBOX_EXEC))
}

pub(super) fn discover_pdftotext(platform: Platform) -> Option<PathBuf> {
    match platform {
        Platform::Linux => {
            let path = Path::new("/usr/bin/pdftotext");
            is_executable_file(path).then(|| path.to_path_buf())
        }
        Platform::Macos => {
            for candidate in EXTRA_PDFTOTEXT_PATHS {
                let path = Path::new(candidate);
                if is_executable_file(path) {
                    return Some(path.to_path_buf());
                }
            }
            path_program(&["pdftotext"])
        }
        Platform::Other => None,
    }
}

fn probe_sudo_noninteractive(has_sudo: bool, is_root: bool) -> bool {
    if is_root {
        return true;
    }
    if !has_sudo {
        return false;
    }
    Command::new("sudo")
        .args(["-n", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn missing_computer_programs(platform: Platform, browsers: &[BrowserCandidate]) -> Vec<String> {
    if platform != Platform::Linux {
        return Vec::new();
    }
    let mut missing: Vec<String> = COMPUTER_HOST_REQUIREMENTS
        .iter()
        .filter(|names| usr_bin_program(names).is_none())
        .map(|names| names[0].to_owned())
        .collect();
    if !browsers
        .iter()
        .any(|candidate| candidate.html_preview_compatible(platform))
    {
        missing.push("google-chrome".into());
    }
    missing
}

pub(super) fn probe_host() -> HostEnv {
    let platform = current_platform();
    let arch = std::env::consts::ARCH.to_owned();
    let (distro_id, distro_like, distro_name) = match platform {
        Platform::Linux => fs::read_to_string("/etc/os-release")
            .ok()
            .map(|raw| parse_os_release(&raw))
            .unwrap_or((None, Vec::new(), Some("Linux".into()))),
        Platform::Macos => (Some("macos".into()), Vec::new(), Some("macOS".into())),
        Platform::Other => (None, Vec::new(), None),
    };
    let is_wsl = platform == Platform::Linux && detect_wsl();
    let package_manager = detect_package_manager(platform);
    let is_root = rustix::process::geteuid().is_root();
    let has_sudo = platform == Platform::Linux && path_program(&["sudo"]).is_some();
    let sudo_noninteractive = if platform == Platform::Linux {
        probe_sudo_noninteractive(has_sudo, is_root)
    } else {
        true
    };
    let browsers = discover_browsers(platform);
    let bwrap = probe_bwrap(platform);
    let seatbelt = probe_seatbelt(platform);
    let pdftotext = discover_pdftotext(platform);
    let computer_missing_programs = missing_computer_programs(platform, &browsers);

    HostEnv {
        platform,
        arch,
        distro_id,
        distro_like,
        distro_name,
        is_wsl,
        package_manager,
        is_root,
        has_sudo,
        sudo_noninteractive,
        browsers,
        bwrap,
        seatbelt,
        pdftotext,
        computer_missing_programs,
    }
}
