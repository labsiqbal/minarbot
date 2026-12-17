use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

fn linux_ubuntu_wsl() -> HostEnv {
    HostEnv {
        platform: Platform::Linux,
        arch: "x86_64".into(),
        distro_id: Some("ubuntu".into()),
        distro_like: vec!["debian".into()],
        distro_name: Some("Ubuntu 24.04 LTS".into()),
        is_wsl: true,
        package_manager: Some(PackageManager::Apt),
        is_root: false,
        has_sudo: true,
        sudo_noninteractive: false,
        browsers: Vec::new(),
        bwrap: BwrapProbe::Ok,
        seatbelt: false,
        pdftotext: Some(PathBuf::from("/usr/bin/pdftotext")),
        computer_missing_programs: vec!["Xvnc".into(), "google-chrome".into()],
    }
}

#[test]
fn browser_missing_on_wsl_ubuntu_proposes_chrome_deb_not_snap_chromium() -> crate::db::Result<()> {
    let report = evaluate(&linux_ubuntu_wsl());
    assert_eq!(report.browser.status, BrowserStatus::Missing);
    assert!(report.browser.path.is_none());
    assert!(report.browser.html_preview_path.is_none());
    let fix = report.browser.fix.as_ref().ok_or("missing browser fix")?;
    assert_eq!(fix.package.as_deref(), Some("google-chrome-stable"));
    assert_eq!(fix.recipe_id, Some(RecipeId::ChromeDebApt));
    assert!(fix.can_apply);
    assert!(fix.needs_sudo);
    assert!(fix.sudo_needs_password);
    let cmd = fix.command.as_deref().ok_or("command")?;
    assert!(cmd.starts_with("sudo sh -c '"));
    assert!(cmd.contains("mktemp -d /tmp/minarbot-chrome.XXXXXX"));
    assert!(cmd.contains("--proto =https --proto-redir =https"));
    assert!(cmd.contains(CHROME_DEB_URL));
    assert!(cmd.contains("cmp -s -n 8"));
    assert!(!cmd.contains("/tmp/google-chrome-stable.deb"));
    assert!(!cmd.contains("apt-get install -y chromium"));
    Ok(())
}

#[test]
fn snap_only_chromium_is_reported_not_usable_for_html_preview() -> crate::db::Result<()> {
    let mut env = linux_ubuntu_wsl();
    env.browsers = vec![BrowserCandidate {
        path: PathBuf::from("/snap/bin/chromium"),
        canonical: PathBuf::from("/snap/bin/chromium"),
        is_snap: true,
    }];
    let report = evaluate(&env);
    assert_eq!(
        report.browser.status,
        BrowserStatus::NotUsableForHtmlPreview
    );
    assert_eq!(
        report.browser.path.as_deref(),
        Some(std::path::Path::new("/snap/bin/chromium"))
    );
    assert!(report.browser.html_preview_path.is_none());
    assert!(report
        .browser
        .detail
        .contains("not usable for HTML preview"));
    let fix = report.browser.fix.as_ref().ok_or("snap fix")?;
    assert_eq!(fix.recipe_id, Some(RecipeId::ChromeDebApt));
    Ok(())
}

#[test]
fn browser_under_usr_or_opt_google_chrome_is_ok_and_preferred_over_snap() -> crate::db::Result<()> {
    let mut env = linux_ubuntu_wsl();
    env.browsers = vec![
        BrowserCandidate {
            path: PathBuf::from("/snap/bin/chromium"),
            canonical: PathBuf::from("/snap/bin/chromium"),
            is_snap: true,
        },
        BrowserCandidate {
            path: PathBuf::from("/usr/bin/google-chrome-stable"),
            canonical: PathBuf::from("/opt/google/chrome/chrome"),
            is_snap: false,
        },
    ];
    let report = evaluate(&env);
    assert_eq!(report.browser.status, BrowserStatus::Ok);
    assert_eq!(
        report.browser.path.as_deref(),
        Some(std::path::Path::new("/usr/bin/google-chrome-stable"))
    );
    assert_eq!(
        report.browser.html_preview_path.as_deref(),
        Some(std::path::Path::new("/opt/google/chrome/chrome"))
    );
    assert!(report.browser.fix.is_none());

    // Distro Chromium under /usr is also accepted.
    env.browsers = vec![BrowserCandidate {
        path: PathBuf::from("/usr/bin/chromium"),
        canonical: PathBuf::from("/usr/lib/chromium/chromium"),
        is_snap: false,
    }];
    let distro_report = evaluate(&env);
    assert_eq!(distro_report.browser.status, BrowserStatus::Ok);
    assert_eq!(
        distro_report.browser.html_preview_path.as_deref(),
        Some(std::path::Path::new("/usr/lib/chromium/chromium"))
    );
    Ok(())
}

#[test]
fn bubblewrap_missing_reports_distro_package_and_command() -> crate::db::Result<()> {
    let mut env = linux_ubuntu_wsl();
    env.browsers = vec![BrowserCandidate {
        path: PathBuf::from("/usr/bin/google-chrome-stable"),
        canonical: PathBuf::from("/opt/google/chrome/chrome"),
        is_snap: false,
    }];
    env.bwrap = BwrapProbe::Missing;
    let report = evaluate(&env);
    assert_eq!(report.browser.status, BrowserStatus::Ok);
    assert_eq!(report.bubblewrap.status, BubblewrapStatus::Missing);
    let fix = report.bubblewrap.fix.as_ref().ok_or("bwrap fix")?;
    assert_eq!(fix.package.as_deref(), Some("bubblewrap"));
    assert_eq!(fix.recipe_id, Some(RecipeId::BwrapApt));
    assert!(fix
        .command
        .as_deref()
        .is_some_and(|c| c.contains("apt-get install -y bubblewrap")));

    // Fedora uses dnf.
    env.distro_id = Some("fedora".into());
    env.distro_like = Vec::new();
    env.package_manager = Some(PackageManager::Dnf);
    let fedora = evaluate(&env);
    assert_eq!(
        fedora.bubblewrap.fix.as_ref().and_then(|f| f.recipe_id),
        Some(RecipeId::BwrapDnf)
    );
    Ok(())
}

#[test]
fn macos_reports_applications_chrome_ok_html_preview_ready_and_pdftotext_fix(
) -> crate::db::Result<()> {
    let env = HostEnv {
        platform: Platform::Macos,
        arch: "aarch64".into(),
        distro_id: Some("macos".into()),
        distro_like: Vec::new(),
        distro_name: Some("macOS".into()),
        is_wsl: false,
        package_manager: Some(PackageManager::Brew),
        is_root: false,
        has_sudo: false,
        sudo_noninteractive: true,
        browsers: vec![BrowserCandidate {
            path: PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            canonical: PathBuf::from(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            ),
            is_snap: false,
        }],
        bwrap: BwrapProbe::Unsupported,
        seatbelt: true,
        pdftotext: None,
        computer_missing_programs: Vec::new(),
    };
    let report = evaluate(&env);
    assert_eq!(report.browser.status, BrowserStatus::Ok);
    assert!(report.browser.fix.is_none());
    assert_eq!(
        report.browser.html_preview_path.as_deref(),
        Some(std::path::Path::new(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
        ))
    );
    assert!(report.html_preview_problem().is_none());
    assert_eq!(report.pdftotext.status, PdfToolsStatus::Missing);
    let pdf_fix = report.pdftotext.fix.as_ref().ok_or("mac poppler fix")?;
    assert_eq!(pdf_fix.recipe_id, Some(RecipeId::PopplerBrew));
    assert_eq!(pdf_fix.command.as_deref(), Some("brew install poppler"));
    assert!(report
        .pdf_problem()
        .as_deref()
        .is_some_and(|m| m.contains("pdftotext") && m.contains("brew install poppler")));
    assert_eq!(report.bubblewrap.status, BubblewrapStatus::Unsupported);
    assert_eq!(
        report.bubblewrap.fix.as_ref().map(|f| f.supported),
        Some(false)
    );
    assert_eq!(report.computer.status, ComputerStatus::Unsupported);
    assert_eq!(
        report.computer.fix.as_ref().map(|f| f.supported),
        Some(false)
    );

    // macOS without Chrome offers Homebrew install and reports missing browser for html_preview.
    let mut missing = env;
    missing.browsers.clear();
    missing.pdftotext = Some(PathBuf::from("/opt/homebrew/bin/pdftotext"));
    let missing_report = evaluate(&missing);
    assert_eq!(missing_report.browser.status, BrowserStatus::Missing);
    assert!(missing_report
        .html_preview_problem()
        .as_deref()
        .is_some_and(|m| m.contains("Chrome or Chromium") && !m.contains("bubblewrap")));
    assert_eq!(missing_report.pdftotext.status, PdfToolsStatus::Ok);
    assert!(missing_report.pdf_problem().is_none());
    let fix = missing_report.browser.fix.as_ref().ok_or("mac fix")?;
    assert_eq!(fix.recipe_id, Some(RecipeId::ChromeBrew));
    assert_eq!(
        fix.command.as_deref(),
        Some("brew install --cask google-chrome")
    );
    assert!(!fix.needs_sudo);
    assert!(fix.can_apply);
    Ok(())
}

#[test]
fn detects_snap_wrapper_script_and_parses_os_release() -> crate::db::Result<()> {
    let dir = tempfile::tempdir()?;
    let snap_wrapper = dir.path().join("chromium");
    fs::write(&snap_wrapper, "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n")?;
    fs::set_permissions(&snap_wrapper, fs::Permissions::from_mode(0o755))?;
    assert!(detect::is_snap_browser(&snap_wrapper, &snap_wrapper));

    let native_script = dir.path().join("google-chrome-stable");
    fs::write(
        &native_script,
        "#!/bin/sh\nexec /opt/google/chrome/chrome \"$@\"\n",
    )?;
    fs::set_permissions(&native_script, fs::Permissions::from_mode(0o755))?;
    assert!(!detect::is_snap_browser(&native_script, &native_script));

    let (id, like, pretty) = detect::parse_os_release(
        "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n",
    );
    assert_eq!(id.as_deref(), Some("ubuntu"));
    assert_eq!(like, vec!["debian"]);
    assert_eq!(pretty.as_deref(), Some("Ubuntu 24.04.1 LTS"));
    Ok(())
}

#[test]
fn html_preview_error_and_monitor_health_distinguish_browser_sandbox_and_macos(
) -> crate::db::Result<()> {
    // 1. WSL Ubuntu with working bwrap and missing browser.
    let missing_browser = evaluate(&linux_ubuntu_wsl());
    let err = missing_browser
        .html_preview_problem()
        .ok_or("missing browser preview error")?;
    assert!(err.contains("Chrome or Chromium"));
    assert!(!err.contains("bubblewrap (/usr/bin/bwrap)"));
    assert!(missing_browser
        .browser_unavailable_note()
        .as_deref()
        .is_some_and(|n| n.contains("browser_*") && n.contains("google-chrome-stable")));
    let (items, alerts) = missing_browser.monitor_health(false, false);
    assert_eq!(alerts, 1);
    assert_eq!(items[0]["id"], "browser");
    assert_eq!(items[0]["status"], "error");
    assert_eq!(items[0]["fixCommand"], items[0]["fix"]);
    assert_eq!(items[1]["id"], "bubblewrap");
    assert_eq!(items[1]["status"], "ready");
    assert!(items[1]["fixCommand"].is_null());

    // 2. Snap-only Chromium raises a warning alert and explains why html_preview rejects it.
    let mut snap_env = linux_ubuntu_wsl();
    snap_env.browsers = vec![BrowserCandidate {
        path: PathBuf::from("/snap/bin/chromium"),
        canonical: PathBuf::from("/snap/bin/chromium"),
        is_snap: true,
    }];
    let snap = evaluate(&snap_env);
    let snap_err = snap.html_preview_problem().ok_or("snap preview error")?;
    assert!(snap_err.contains("snap Chromium"));
    assert!(snap.browser_unavailable_note().is_none());
    let (items, alerts) = snap.monitor_health(false, false);
    assert_eq!(alerts, 1);
    assert_eq!(items[0]["status"], "warn");

    // 3. Browser present under /opt/google/chrome, bwrap missing -> names sandbox, not browser.
    let mut no_bwrap_env = linux_ubuntu_wsl();
    no_bwrap_env.browsers = vec![BrowserCandidate {
        path: PathBuf::from("/usr/bin/google-chrome-stable"),
        canonical: PathBuf::from("/opt/google/chrome/chrome"),
        is_snap: false,
    }];
    no_bwrap_env.bwrap = BwrapProbe::Missing;
    let no_bwrap = evaluate(&no_bwrap_env);
    let bwrap_err = no_bwrap
        .html_preview_problem()
        .ok_or("bwrap preview error")?;
    assert!(bwrap_err.contains("bubblewrap"));
    assert!(!bwrap_err.contains("Chrome or Chromium, which is not installed"));
    let (items, alerts) = no_bwrap.monitor_health(false, false);
    assert_eq!(alerts, 1);
    assert_eq!(items[0]["status"], "ready");
    assert_eq!(items[1]["status"], "error");

    // 4. macOS with Chrome in /Applications and Seatbelt -> HTML preview ready, 0 alerts;
    // bwrap and Computer remain unsupported.
    let mac = evaluate(&HostEnv {
        platform: Platform::Macos,
        arch: "aarch64".into(),
        distro_id: Some("macos".into()),
        distro_like: Vec::new(),
        distro_name: Some("macOS".into()),
        is_wsl: false,
        package_manager: Some(PackageManager::Brew),
        is_root: false,
        has_sudo: false,
        sudo_noninteractive: true,
        browsers: vec![BrowserCandidate {
            path: PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            canonical: PathBuf::from(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            ),
            is_snap: false,
        }],
        bwrap: BwrapProbe::Unsupported,
        seatbelt: true,
        pdftotext: Some(PathBuf::from("/opt/homebrew/bin/pdftotext")),
        computer_missing_programs: Vec::new(),
    });
    assert!(mac.html_preview_problem().is_none());
    assert_eq!(mac.bubblewrap.needed_for, vec!["Computer"]);
    let (items, alerts) = mac.monitor_health(false, false);
    assert_eq!(alerts, 0);
    assert_eq!(items[0]["status"], "ready");
    assert_eq!(items[1]["status"], "unsupported");
    assert_eq!(items[2]["status"], "unsupported");
    Ok(())
}

#[test]
fn all_recipes_match_shown_and_executed_commands_and_pass_shell_syntax() -> crate::db::Result<()> {
    use recipes::RecipeExec;
    use std::process::Command;

    assert!(!is_allowed_sudo_command(
        "curl -fsSL -o /tmp/google-chrome-stable.deb https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb && sudo apt-get update && sudo apt-get install -y /tmp/google-chrome-stable.deb && rm -- /tmp/google-chrome-stable.deb"
    ));

    for recipe in RecipeId::ALL {
        let non_root = recipe.command(false);
        let as_root = recipe.command(true);
        assert_eq!(
            is_allowed_sudo_command(&non_root),
            recipe.is_privileged(),
            "allowed sudo mismatch for {recipe:?}: {non_root}"
        );
        match recipe.exec() {
            RecipeExec::Direct {
                program,
                args,
                privileged,
            } => {
                let joined = format!("{program} {}", args.join(" "));
                assert_eq!(as_root, joined);
                if privileged {
                    assert_eq!(non_root, format!("sudo {joined}"));
                } else {
                    assert_eq!(non_root, joined);
                }
            }
            RecipeExec::PrivilegedShell { script } => {
                assert!(
                    !script.contains('\''),
                    "single quote breaks sh -c '...' quoting in {recipe:?}"
                );
                assert_eq!(non_root, format!("sudo sh -c '{script}'"));
                assert_eq!(as_root, format!("sh -c '{script}'"));
                // Verify both the inner script and the outer `sh -c '...'` form parse cleanly.
                let inner = Command::new("/bin/sh")
                    .args(["-n", "-c", script])
                    .status()?;
                assert!(inner.success(), "sh -n failed for {recipe:?} inner script");
                let outer = Command::new("/bin/sh")
                    .args(["-n", "-c", &as_root])
                    .status()?;
                assert!(outer.success(), "sh -n failed for {recipe:?} outer command");
            }
        }
    }
    Ok(())
}
