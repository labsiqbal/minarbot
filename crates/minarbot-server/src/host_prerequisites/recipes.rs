//! Pure platform evaluation and distro-specific fix recipes for host
//! prerequisites.

use super::{
    BrowserCheck, BrowserStatus, BubblewrapCheck, BubblewrapStatus, BwrapProbe, ComputerCheck,
    ComputerStatus, FixRecipe, HostEnv, HostReport, PackageManager, PdfToolsCheck, PdfToolsStatus,
    Platform, RecipeId,
};

/// Single source of truth for both the command displayed to the owner and the
/// exact process + arguments executed by `repair::execute_recipe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecipeExec {
    Direct {
        program: &'static str,
        args: &'static [&'static str],
        privileged: bool,
    },
    /// Runs `sh -c <script>` as root (never contains single quotes so
    /// `sudo sh -c '<script>'` matches the executed command verbatim).
    PrivilegedShell { script: &'static str },
}

/// One privileged step: creates a root-owned temp dir in sticky `/tmp`,
/// downloads Google Chrome over HTTPS-only into it while mode 0700, checks the
/// 8-byte Debian archive header (`!<arch>\n`), grants `_apt` read-only access
/// (only root can write or replace the directory or `.deb`), installs with
/// `apt-get`, and always cleans up on exit.
const CHROME_DEB_APT_SCRIPT: &str = concat!(
    "set -eu; ",
    "d=$(mktemp -d /tmp/minarbot-chrome.XXXXXX); ",
    "trap \"rm -r -- \\\"$d\\\"\" EXIT; ",
    "curl -fsSL --proto =https --proto-redir =https --connect-timeout 15 --max-time 180 ",
    "-o \"$d/google-chrome-stable.deb\" ",
    super::chrome_deb_url!(),
    "; ",
    "printf \"!<arch>\\n\" | cmp -s -n 8 - \"$d/google-chrome-stable.deb\" ",
    "|| { echo \"Downloaded file is not a valid Debian package.\" >&2; exit 1; }; ",
    "chmod 0755 \"$d\"; ",
    "chmod 0644 \"$d/google-chrome-stable.deb\"; ",
    "DEBIAN_FRONTEND=noninteractive apt-get update; ",
    "DEBIAN_FRONTEND=noninteractive apt-get install -y -- \"$d/google-chrome-stable.deb\""
);

const CHROMIUM_APT_SCRIPT: &str =
    "DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y chromium";
const BWRAP_APT_SCRIPT: &str =
    "DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap";
const POPPLER_APT_SCRIPT: &str =
    "DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y poppler-utils";

pub(crate) fn recipe_exec(recipe: RecipeId) -> RecipeExec {
    match recipe {
        RecipeId::ChromeDebApt => RecipeExec::PrivilegedShell {
            script: CHROME_DEB_APT_SCRIPT,
        },
        RecipeId::ChromiumApt => RecipeExec::PrivilegedShell {
            script: CHROMIUM_APT_SCRIPT,
        },
        RecipeId::ChromiumDnf => RecipeExec::Direct {
            program: "dnf",
            args: &["install", "-y", "chromium"],
            privileged: true,
        },
        RecipeId::ChromiumPacman => RecipeExec::Direct {
            program: "pacman",
            args: &["-S", "--needed", "--noconfirm", "chromium"],
            privileged: true,
        },
        RecipeId::ChromiumZypper => RecipeExec::Direct {
            program: "zypper",
            args: &["--non-interactive", "install", "chromium"],
            privileged: true,
        },
        RecipeId::ChromeBrew => RecipeExec::Direct {
            program: "brew",
            args: &["install", "--cask", "google-chrome"],
            privileged: false,
        },
        RecipeId::BwrapApt => RecipeExec::PrivilegedShell {
            script: BWRAP_APT_SCRIPT,
        },
        RecipeId::BwrapDnf => RecipeExec::Direct {
            program: "dnf",
            args: &["install", "-y", "bubblewrap"],
            privileged: true,
        },
        RecipeId::BwrapPacman => RecipeExec::Direct {
            program: "pacman",
            args: &["-S", "--needed", "--noconfirm", "bubblewrap"],
            privileged: true,
        },
        RecipeId::BwrapZypper => RecipeExec::Direct {
            program: "zypper",
            args: &["--non-interactive", "install", "bubblewrap"],
            privileged: true,
        },
        RecipeId::PopplerApt => RecipeExec::PrivilegedShell {
            script: POPPLER_APT_SCRIPT,
        },
        RecipeId::PopplerDnf => RecipeExec::Direct {
            program: "dnf",
            args: &["install", "-y", "poppler-utils"],
            privileged: true,
        },
        RecipeId::PopplerPacman => RecipeExec::Direct {
            program: "pacman",
            args: &["-S", "--needed", "--noconfirm", "poppler"],
            privileged: true,
        },
        RecipeId::PopplerZypper => RecipeExec::Direct {
            program: "zypper",
            args: &["--non-interactive", "install", "poppler-tools"],
            privileged: true,
        },
        RecipeId::PopplerBrew => RecipeExec::Direct {
            program: "brew",
            args: &["install", "poppler"],
            privileged: false,
        },
    }
}

pub(crate) fn recipe_is_privileged(recipe: RecipeId) -> bool {
    match recipe_exec(recipe) {
        RecipeExec::Direct { privileged, .. } => privileged,
        RecipeExec::PrivilegedShell { .. } => true,
    }
}

pub(crate) fn recipe_command(recipe: RecipeId, is_root: bool) -> String {
    match recipe_exec(recipe) {
        RecipeExec::Direct {
            program,
            args,
            privileged,
        } => {
            let prefix = if privileged && !is_root { "sudo " } else { "" };
            format!("{prefix}{program} {}", args.join(" "))
        }
        RecipeExec::PrivilegedShell { script } => {
            let prefix = if is_root { "" } else { "sudo " };
            format!("{prefix}sh -c '{script}'")
        }
    }
}

fn is_ubuntu_family(env: &HostEnv) -> bool {
    matches!(
        env.distro_id.as_deref(),
        Some("ubuntu" | "linuxmint" | "pop" | "elementary" | "zorin")
    ) || env
        .distro_like
        .iter()
        .any(|id| id.eq_ignore_ascii_case("ubuntu"))
}

fn sudo_prefix(env: &HostEnv) -> &'static str {
    if env.is_root {
        ""
    } else {
        "sudo "
    }
}

fn can_run_sudo(env: &HostEnv) -> bool {
    env.is_root || env.has_sudo
}

fn browser_fix(env: &HostEnv) -> FixRecipe {
    let needs_sudo = !env.is_root;
    let sudo_needs_password = needs_sudo && !env.sudo_noninteractive;
    match env.platform {
        Platform::Macos => {
            if env.package_manager == Some(PackageManager::Brew) {
                FixRecipe {
                    summary: "Install Google Chrome with Homebrew".into(),
                    package: Some("google-chrome".into()),
                    command: Some(RecipeId::ChromeBrew.command(env.is_root)),
                    recipe_id: Some(RecipeId::ChromeBrew),
                    needs_sudo: false,
                    sudo_needs_password: false,
                    can_apply: true,
                    supported: true,
                }
            } else {
                FixRecipe {
                    summary: "Install Google Chrome into /Applications (or install Homebrew and run: brew install --cask google-chrome).".into(),
                    package: Some("google-chrome".into()),
                    command: None,
                    recipe_id: None,
                    needs_sudo: false,
                    sudo_needs_password: false,
                    can_apply: false,
                    supported: true,
                }
            }
        }
        Platform::Linux => match env.package_manager {
            Some(PackageManager::Apt) => {
                // On Ubuntu/WSL x86_64, apt's `chromium` package is a snap
                // wrapper that html_preview rejects. Use the official Google
                // Chrome .deb so the binary lives under /opt/google/chrome.
                if env.arch == "x86_64" && (is_ubuntu_family(env) || env.is_wsl) {
                    FixRecipe {
                        summary: "Install Google Chrome (google-chrome-stable .deb)".into(),
                        package: Some("google-chrome-stable".into()),
                        command: Some(RecipeId::ChromeDebApt.command(env.is_root)),
                        recipe_id: Some(RecipeId::ChromeDebApt),
                        needs_sudo,
                        sudo_needs_password,
                        can_apply: can_run_sudo(env),
                        supported: true,
                    }
                } else if !is_ubuntu_family(env) {
                    FixRecipe {
                        summary: "Install Chromium (chromium apt package)".into(),
                        package: Some("chromium".into()),
                        command: Some(RecipeId::ChromiumApt.command(env.is_root)),
                        recipe_id: Some(RecipeId::ChromiumApt),
                        needs_sudo,
                        sudo_needs_password,
                        can_apply: can_run_sudo(env),
                        supported: true,
                    }
                } else {
                    FixRecipe {
                        summary: format!(
                            "No non-snap apt package for Chrome or Chromium on Ubuntu {} is available for automatic install. Install a non-snap Chromium package under /usr.",
                            env.arch
                        ),
                        package: None,
                        command: None,
                        recipe_id: None,
                        needs_sudo,
                        sudo_needs_password,
                        can_apply: false,
                        supported: true,
                    }
                }
            }
            Some(PackageManager::Dnf) => FixRecipe {
                summary: "Install Chromium (dnf)".into(),
                package: Some("chromium".into()),
                command: Some(RecipeId::ChromiumDnf.command(env.is_root)),
                recipe_id: Some(RecipeId::ChromiumDnf),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Pacman) => FixRecipe {
                summary: "Install Chromium (pacman)".into(),
                package: Some("chromium".into()),
                command: Some(RecipeId::ChromiumPacman.command(env.is_root)),
                recipe_id: Some(RecipeId::ChromiumPacman),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Zypper) => FixRecipe {
                summary: "Install Chromium (zypper)".into(),
                package: Some("chromium".into()),
                command: Some(RecipeId::ChromiumZypper.command(env.is_root)),
                recipe_id: Some(RecipeId::ChromiumZypper),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            _ => FixRecipe {
                summary: "Install Google Chrome or a non-snap Chromium package under /usr.".into(),
                package: None,
                command: None,
                recipe_id: None,
                needs_sudo,
                sudo_needs_password,
                can_apply: false,
                supported: true,
            },
        },
        Platform::Other => FixRecipe {
            summary: "Not supported on this platform.".into(),
            package: None,
            command: None,
            recipe_id: None,
            needs_sudo: false,
            sudo_needs_password: false,
            can_apply: false,
            supported: false,
        },
    }
}

fn bubblewrap_fix(env: &HostEnv) -> FixRecipe {
    if env.platform != Platform::Linux {
        return FixRecipe {
            summary: "Not supported on this platform.".into(),
            package: None,
            command: None,
            recipe_id: None,
            needs_sudo: false,
            sudo_needs_password: false,
            can_apply: false,
            supported: false,
        };
    }
    if env.bwrap == BwrapProbe::Blocked {
        return FixRecipe {
            summary: "Allow unprivileged user namespaces for bubblewrap on this host (for example via the bubblewrap AppArmor profile or sysctl) and try again.".into(),
            package: Some("bubblewrap".into()),
            command: None,
            recipe_id: None,
            needs_sudo: true,
            sudo_needs_password: !env.sudo_noninteractive,
            can_apply: false,
            supported: true,
        };
    }
    let needs_sudo = !env.is_root;
    let sudo_needs_password = needs_sudo && !env.sudo_noninteractive;
    match env.package_manager {
        Some(PackageManager::Apt) => FixRecipe {
            summary: "Install bubblewrap (apt)".into(),
            package: Some("bubblewrap".into()),
            command: Some(RecipeId::BwrapApt.command(env.is_root)),
            recipe_id: Some(RecipeId::BwrapApt),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Dnf) => FixRecipe {
            summary: "Install bubblewrap (dnf)".into(),
            package: Some("bubblewrap".into()),
            command: Some(RecipeId::BwrapDnf.command(env.is_root)),
            recipe_id: Some(RecipeId::BwrapDnf),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Pacman) => FixRecipe {
            summary: "Install bubblewrap (pacman)".into(),
            package: Some("bubblewrap".into()),
            command: Some(RecipeId::BwrapPacman.command(env.is_root)),
            recipe_id: Some(RecipeId::BwrapPacman),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Zypper) => FixRecipe {
            summary: "Install bubblewrap (zypper)".into(),
            package: Some("bubblewrap".into()),
            command: Some(RecipeId::BwrapZypper.command(env.is_root)),
            recipe_id: Some(RecipeId::BwrapZypper),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        _ => FixRecipe {
            summary: "Install the bubblewrap package with your system package manager.".into(),
            package: Some("bubblewrap".into()),
            command: None,
            recipe_id: None,
            needs_sudo,
            sudo_needs_password,
            can_apply: false,
            supported: true,
        },
    }
}

fn pdftotext_fix(env: &HostEnv) -> FixRecipe {
    let needs_sudo = !env.is_root;
    let sudo_needs_password = needs_sudo && !env.sudo_noninteractive;
    match env.platform {
        Platform::Macos => {
            if env.package_manager == Some(PackageManager::Brew) {
                FixRecipe {
                    summary: "Install Poppler (pdftotext) with Homebrew".into(),
                    package: Some("poppler".into()),
                    command: Some(RecipeId::PopplerBrew.command(env.is_root)),
                    recipe_id: Some(RecipeId::PopplerBrew),
                    needs_sudo: false,
                    sudo_needs_password: false,
                    can_apply: true,
                    supported: true,
                }
            } else {
                FixRecipe {
                    summary: "Install Poppler so pdftotext is available (with Homebrew: brew install poppler).".into(),
                    package: Some("poppler".into()),
                    command: None,
                    recipe_id: None,
                    needs_sudo: false,
                    sudo_needs_password: false,
                    can_apply: false,
                    supported: true,
                }
            }
        }
        Platform::Linux => match env.package_manager {
            Some(PackageManager::Apt) => FixRecipe {
                summary: "Install poppler-utils (apt)".into(),
                package: Some("poppler-utils".into()),
                command: Some(RecipeId::PopplerApt.command(env.is_root)),
                recipe_id: Some(RecipeId::PopplerApt),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Dnf) => FixRecipe {
                summary: "Install poppler-utils (dnf)".into(),
                package: Some("poppler-utils".into()),
                command: Some(RecipeId::PopplerDnf.command(env.is_root)),
                recipe_id: Some(RecipeId::PopplerDnf),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Pacman) => FixRecipe {
                summary: "Install poppler (pacman)".into(),
                package: Some("poppler".into()),
                command: Some(RecipeId::PopplerPacman.command(env.is_root)),
                recipe_id: Some(RecipeId::PopplerPacman),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Zypper) => FixRecipe {
                summary: "Install poppler-tools (zypper)".into(),
                package: Some("poppler-tools".into()),
                command: Some(RecipeId::PopplerZypper.command(env.is_root)),
                recipe_id: Some(RecipeId::PopplerZypper),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            _ => FixRecipe {
                summary: "Install Poppler (poppler-utils) with your system package manager so /usr/bin/pdftotext is available.".into(),
                package: Some("poppler-utils".into()),
                command: None,
                recipe_id: None,
                needs_sudo,
                sudo_needs_password,
                can_apply: false,
                supported: true,
            },
        },
        Platform::Other => FixRecipe {
            summary: "Not supported on this platform.".into(),
            package: None,
            command: None,
            recipe_id: None,
            needs_sudo: false,
            sudo_needs_password: false,
            can_apply: false,
            supported: false,
        },
    }
}

fn computer_fix(env: &HostEnv) -> FixRecipe {
    if env.platform != Platform::Linux {
        return FixRecipe {
            summary: "Not supported on this platform.".into(),
            package: None,
            command: None,
            recipe_id: None,
            needs_sudo: false,
            sudo_needs_password: false,
            can_apply: false,
            supported: false,
        };
    }
    let packages =
        computer_packages_for_missing(&env.computer_missing_programs, env.package_manager);
    let sudo = sudo_prefix(env);
    let command = if packages.is_empty() {
        None
    } else {
        match env.package_manager {
            Some(PackageManager::Apt) => Some(format!(
                "{sudo}apt-get update && {sudo}apt-get install -y {}",
                packages.join(" ")
            )),
            Some(PackageManager::Dnf) => {
                Some(format!("{sudo}dnf install -y {}", packages.join(" ")))
            }
            Some(PackageManager::Pacman) => Some(format!(
                "{sudo}pacman -S --needed --noconfirm {}",
                packages.join(" ")
            )),
            Some(PackageManager::Zypper) => Some(format!(
                "{sudo}zypper --non-interactive install {}",
                packages.join(" ")
            )),
            _ => None,
        }
    };
    FixRecipe {
        summary: "Install missing Computer desktop programs or Podman, or run Computer setup in Settings > Computer.".into(),
        package: (!packages.is_empty()).then(|| packages.join(" ")),
        command,
        recipe_id: None,
        needs_sudo: !env.is_root,
        sudo_needs_password: !env.is_root && !env.sudo_noninteractive,
        can_apply: false,
        supported: true,
    }
}

fn computer_packages_for_missing(
    missing: &[String],
    pm: Option<PackageManager>,
) -> Vec<&'static str> {
    let idx = match pm {
        Some(PackageManager::Apt) => 0,
        Some(PackageManager::Pacman) => 1,
        Some(PackageManager::Dnf | PackageManager::Zypper) => 2,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for prog in missing {
        let pkg = match prog.as_str() {
            "bwrap" => "bubblewrap",
            "Xvnc" => ["tigervnc-standalone-server", "tigervnc", "tigervnc-server"][idx],
            "dbus-daemon" => ["dbus-daemon", "dbus", "dbus-daemon"][idx],
            "xfwm4" => "xfwm4",
            "xfdesktop" => ["xfdesktop4", "xfdesktop", "xfdesktop"][idx],
            "xfce4-panel" => "xfce4-panel",
            "xfce4-terminal" => "xfce4-terminal",
            "xdotool" => "xdotool",
            "scrot" => "scrot",
            "google-chrome" => "chromium",
            _ => continue,
        };
        if !out.contains(&pkg) {
            out.push(pkg);
        }
    }
    out
}

/// Pure evaluation from a probed `HostEnv`. Used directly in production and
/// unit tests with zero test-only branches.
pub(crate) fn evaluate(env: &HostEnv) -> HostReport {
    let html_candidate = env
        .browsers
        .iter()
        .find(|candidate| candidate.html_preview_compatible(env.platform));
    let panel_candidate = html_candidate.or_else(|| env.browsers.first());

    let browser_needed_for = if matches!(env.platform, Platform::Linux | Platform::Macos) {
        vec!["Browser panel", "agent browser tools", "html_preview"]
    } else {
        vec!["Browser panel", "agent browser tools"]
    };

    let browser = match (env.platform, html_candidate, panel_candidate) {
        (Platform::Linux | Platform::Macos, Some(ok), _) => BrowserCheck {
            status: BrowserStatus::Ok,
            detail: format!("Installed ({})", ok.path.display()),
            path: Some(ok.path.clone()),
            html_preview_path: Some(ok.canonical.clone()),
            needed_for: browser_needed_for,
            fix: None,
        },
        (Platform::Linux, None, Some(limited)) => BrowserCheck {
            status: BrowserStatus::NotUsableForHtmlPreview,
            detail: format!(
                "Installed ({}), but not usable for HTML preview",
                limited.path.display()
            ),
            path: Some(limited.path.clone()),
            html_preview_path: None,
            needed_for: browser_needed_for,
            fix: Some(browser_fix(env)),
        },
        (Platform::Macos, None, Some(ok)) => BrowserCheck {
            status: BrowserStatus::Ok,
            detail: format!("Installed ({})", ok.path.display()),
            path: Some(ok.path.clone()),
            html_preview_path: Some(ok.canonical.clone()),
            needed_for: browser_needed_for,
            fix: None,
        },
        (_, _, None) => BrowserCheck {
            status: BrowserStatus::Missing,
            detail: "Not installed".into(),
            path: None,
            html_preview_path: None,
            needed_for: browser_needed_for,
            fix: Some(browser_fix(env)),
        },
        (Platform::Other, _, Some(ok)) => BrowserCheck {
            status: BrowserStatus::Ok,
            detail: format!("Installed ({})", ok.path.display()),
            path: Some(ok.path.clone()),
            html_preview_path: None,
            needed_for: browser_needed_for,
            fix: None,
        },
    };

    let bwrap_needed_for = if env.platform == Platform::Linux {
        vec!["Sandboxed agents", "html_preview", "Computer"]
    } else if env.platform == Platform::Macos {
        vec!["Computer"]
    } else {
        vec!["Sandboxed agents", "Computer"]
    };
    let bubblewrap = match env.bwrap {
        BwrapProbe::Ok => BubblewrapCheck {
            status: BubblewrapStatus::Ok,
            detail: "Installed and working".into(),
            needed_for: bwrap_needed_for,
            fix: None,
        },
        BwrapProbe::Missing => BubblewrapCheck {
            status: BubblewrapStatus::Missing,
            detail: "Not installed".into(),
            needed_for: bwrap_needed_for,
            fix: Some(bubblewrap_fix(env)),
        },
        BwrapProbe::Blocked => BubblewrapCheck {
            status: BubblewrapStatus::Blocked,
            detail: "Installed, but unprivileged user namespaces are blocked by this host".into(),
            needed_for: bwrap_needed_for,
            fix: Some(bubblewrap_fix(env)),
        },
        BwrapProbe::Unsupported => BubblewrapCheck {
            status: BubblewrapStatus::Unsupported,
            detail: "Not supported on this platform".into(),
            needed_for: bwrap_needed_for,
            fix: Some(bubblewrap_fix(env)),
        },
    };

    let pdftotext_needed_for = vec!["PDF text extraction"];
    let pdftotext = match &env.pdftotext {
        Some(path) => PdfToolsCheck {
            status: PdfToolsStatus::Ok,
            detail: format!("Installed ({})", path.display()),
            path: Some(path.clone()),
            needed_for: pdftotext_needed_for,
            fix: None,
        },
        None => PdfToolsCheck {
            status: PdfToolsStatus::Missing,
            detail: "Not installed".into(),
            path: None,
            needed_for: pdftotext_needed_for,
            fix: Some(pdftotext_fix(env)),
        },
    };

    let computer_needed_for = vec!["Computer"];
    let computer = if env.platform != Platform::Linux {
        ComputerCheck {
            status: ComputerStatus::Unsupported,
            detail: "Not supported on this platform".into(),
            missing_programs: Vec::new(),
            needed_for: computer_needed_for,
            fix: Some(computer_fix(env)),
        }
    } else if env.computer_missing_programs.is_empty() {
        ComputerCheck {
            status: ComputerStatus::Ok,
            detail: "Ready".into(),
            missing_programs: Vec::new(),
            needed_for: computer_needed_for,
            fix: None,
        }
    } else {
        ComputerCheck {
            status: ComputerStatus::Missing,
            detail: format!("Missing: {}", env.computer_missing_programs.join(", ")),
            missing_programs: env.computer_missing_programs.clone(),
            needed_for: computer_needed_for,
            fix: Some(computer_fix(env)),
        }
    };

    HostReport {
        platform: env.platform,
        arch: env.arch.clone(),
        distro: env.distro_name.clone(),
        distro_id: env.distro_id.clone(),
        is_wsl: env.is_wsl,
        package_manager: env.package_manager,
        browser,
        bubblewrap,
        seatbelt: env.seatbelt,
        pdftotext,
        computer,
    }
}
