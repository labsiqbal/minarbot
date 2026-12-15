//! Pure platform evaluation and distro-specific fix recipes for host
//! prerequisites.

use super::{
    BrowserCheck, BrowserStatus, BubblewrapCheck, BubblewrapStatus, BwrapProbe, ComputerCheck,
    ComputerStatus, FixRecipe, HostEnv, HostReport, PackageManager, Platform, RecipeId,
    CHROME_DEB_URL,
};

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
    let sudo = sudo_prefix(env);
    match env.platform {
        Platform::Macos => {
            if env.package_manager == Some(PackageManager::Brew) {
                FixRecipe {
                    summary: "Install Google Chrome with Homebrew".into(),
                    package: Some("google-chrome".into()),
                    command: Some("brew install --cask google-chrome".into()),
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
                        command: Some(format!(
                            "curl -fsSL -o /tmp/google-chrome-stable.deb {CHROME_DEB_URL} && {sudo}apt-get update && {sudo}apt-get install -y /tmp/google-chrome-stable.deb && rm -- /tmp/google-chrome-stable.deb"
                        )),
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
                        command: Some(format!(
                            "{sudo}apt-get update && {sudo}apt-get install -y chromium"
                        )),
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
                command: Some(format!("{sudo}dnf install -y chromium")),
                recipe_id: Some(RecipeId::ChromiumDnf),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Pacman) => FixRecipe {
                summary: "Install Chromium (pacman)".into(),
                package: Some("chromium".into()),
                command: Some(format!("{sudo}pacman -S --needed --noconfirm chromium")),
                recipe_id: Some(RecipeId::ChromiumPacman),
                needs_sudo,
                sudo_needs_password,
                can_apply: can_run_sudo(env),
                supported: true,
            },
            Some(PackageManager::Zypper) => FixRecipe {
                summary: "Install Chromium (zypper)".into(),
                package: Some("chromium".into()),
                command: Some(format!("{sudo}zypper --non-interactive install chromium")),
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
    let sudo = sudo_prefix(env);
    match env.package_manager {
        Some(PackageManager::Apt) => FixRecipe {
            summary: "Install bubblewrap (apt)".into(),
            package: Some("bubblewrap".into()),
            command: Some(format!(
                "{sudo}apt-get update && {sudo}apt-get install -y bubblewrap"
            )),
            recipe_id: Some(RecipeId::BwrapApt),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Dnf) => FixRecipe {
            summary: "Install bubblewrap (dnf)".into(),
            package: Some("bubblewrap".into()),
            command: Some(format!("{sudo}dnf install -y bubblewrap")),
            recipe_id: Some(RecipeId::BwrapDnf),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Pacman) => FixRecipe {
            summary: "Install bubblewrap (pacman)".into(),
            package: Some("bubblewrap".into()),
            command: Some(format!("{sudo}pacman -S --needed --noconfirm bubblewrap")),
            recipe_id: Some(RecipeId::BwrapPacman),
            needs_sudo,
            sudo_needs_password,
            can_apply: can_run_sudo(env),
            supported: true,
        },
        Some(PackageManager::Zypper) => FixRecipe {
            summary: "Install bubblewrap (zypper)".into(),
            package: Some("bubblewrap".into()),
            command: Some(format!("{sudo}zypper --non-interactive install bubblewrap")),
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

    let browser_needed_for = if env.platform == Platform::Linux {
        vec!["Browser panel", "agent browser tools", "html_preview"]
    } else {
        vec!["Browser panel", "agent browser tools"]
    };

    let browser = match (env.platform, html_candidate, panel_candidate) {
        (Platform::Linux, Some(ok), _) => BrowserCheck {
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
        (Platform::Macos, _, Some(ok)) => BrowserCheck {
            status: BrowserStatus::Ok,
            detail: format!("Installed ({})", ok.path.display()),
            path: Some(ok.path.clone()),
            html_preview_path: None,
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

    let bwrap_needed_for = vec!["Sandboxed agents", "html_preview", "Computer"];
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
        computer,
    }
}
