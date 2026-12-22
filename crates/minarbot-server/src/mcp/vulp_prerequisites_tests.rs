use super::*;
use crate::{
    host_prerequisites::{
        evaluate, BrowserCandidate, BwrapProbe, HostEnv, PackageManager, Platform, RepairSecrets,
    },
    sync::Mutex,
};
use std::{path::PathBuf, sync::Arc};

fn ubuntu_wsl_env(has_chrome: bool, bwrap: BwrapProbe, sudo_noninteractive: bool) -> HostEnv {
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
        sudo_noninteractive,
        browsers: if has_chrome {
            vec![BrowserCandidate {
                path: PathBuf::from("/usr/bin/google-chrome-stable"),
                canonical: PathBuf::from("/opt/google/chrome/chrome"),
                is_snap: false,
            }]
        } else {
            Vec::new()
        },
        bwrap,
        seatbelt: false,
        pdftotext: Some(PathBuf::from("/usr/bin/pdftotext")),
        computer_missing_programs: vec!["Xvnc".into()],
    }
}

#[test]
fn read_tool_returns_host_checks_and_paired_machines() -> Result<()> {
    let report = evaluate(&ubuntu_wsl_env(false, BwrapProbe::Ok, false));
    let value = read_from(
        &report,
        vec![json!({
            "environmentId": "env-1",
            "name": "Mac Studio",
            "status": "online",
            "pairingState": "paired",
            "version": "0.35.1"
        })],
    );
    assert_eq!(value["host"]["platform"], "linux");
    assert_eq!(value["host"]["isWsl"], true);
    assert_eq!(value["host"]["browser"]["status"], "missing");
    assert_eq!(
        value["host"]["browser"]["fix"]["package"],
        "google-chrome-stable"
    );
    assert_eq!(value["host"]["bubblewrap"]["status"], "ok");
    let checks = value["host"]["checks"]
        .as_array()
        .ok_or_else(Failure::storage)?;
    assert_eq!(checks.len(), 4);
    assert_eq!(value["host"]["pdftotext"]["status"], "ok");
    assert_eq!(value["pairedMachines"][0]["name"], "Mac Studio");
    assert!(value["pairedMachines"][0]["prerequisites"].is_null());
    Ok(())
}

#[test]
fn sudo_password_is_required_via_request_secret_and_never_stored_in_plan() -> Result<()> {
    let report = evaluate(&ubuntu_wsl_env(false, BwrapProbe::Ok, false));
    // Without secretRef -> tells Chief of Staff to use request_secret first.
    let err = plan_with(&report, "browser", None, |_, _| Ok(String::new()))
        .err()
        .ok_or_else(|| error(500, "expected sudo prompt error"))?;
    assert_eq!(err.status, 409);
    assert!(err.message.contains("request_secret"));

    // With secretRef -> consumes secret, excludes it from serialized plan.
    let secret = "super-secret-sudo-pass-42";
    let expected_cmd = report
        .browser
        .fix
        .as_ref()
        .and_then(|f| f.command.as_deref())
        .ok_or_else(Failure::storage)?
        .to_owned();
    assert!(host_prerequisites::is_allowed_sudo_command(&expected_cmd));
    assert!(!host_prerequisites::is_allowed_sudo_command(
        "sudo rm -rf /"
    ));

    let (plan, staged) = plan_with(
        &report,
        "browser",
        Some("once:11111111-1111-4111-8111-111111111111"),
        |reference, command| {
            assert_eq!(reference, "once:11111111-1111-4111-8111-111111111111");
            assert_eq!(command, expected_cmd);
            Ok(secret.to_owned())
        },
    )?;
    assert_eq!(staged.as_deref(), Some(secret));
    assert!(!plan.to_string().contains(secret));
    assert_eq!(plan["recipe"], "chrome_deb_apt");
    assert_eq!(plan["settings"]["package"], "google-chrome-stable");
    assert_eq!(plan["settings"]["command"], expected_cmd);
    assert_eq!(plan["needsSudoPassword"], true);
    Ok(())
}

#[tokio::test]
async fn apply_runs_faked_installer_rechecks_and_clears_staged_secret() -> Result<()> {
    let before = evaluate(&ubuntu_wsl_env(false, BwrapProbe::Ok, false));
    let secret = "one-time-sudo-secret";
    let (plan, staged) = plan_with(
        &before,
        "browser",
        Some("once:22222222-2222-4222-8222-222222222222"),
        |_, _| Ok(secret.to_owned()),
    )?;
    let secrets = RepairSecrets::default();
    let change_id = "33333333-3333-4333-8333-333333333333";
    secrets.stage(
        change_id.into(),
        staged.ok_or_else(Failure::storage)?,
        Duration::from_secs(60),
    );

    let seen = Arc::new(Mutex::new(None::<(RecipeId, Option<String>)>));
    let seen_runner = seen.clone();
    let password = secrets.take(change_id);
    // Single-use: a second take returns None.
    assert!(secrets.take(change_id).is_none());

    let result = apply_with(
        &plan,
        password,
        move |recipe, pw| async move {
            *seen_runner.lock() = Some((recipe, pw));
            Ok(RepairOutput {
                detail: "ok".into(),
            })
        },
        || async { evaluate(&ubuntu_wsl_env(true, BwrapProbe::Ok, false)) },
    )
    .await?;

    let ran = seen.lock().clone().ok_or_else(Failure::storage)?;
    assert_eq!(ran.0, RecipeId::ChromeDebApt);
    assert_eq!(ran.1.as_deref(), Some(secret));
    assert_eq!(result["verified"], true);
    assert_eq!(result["host"]["browser"]["status"], "ok");
    assert!(result["message"]
        .as_str()
        .is_some_and(|m| m.contains("Installed google-chrome-stable") && m.contains("Verified")));
    assert!(!result.to_string().contains(secret));
    Ok(())
}

#[tokio::test]
async fn apply_reports_honest_failure_when_recheck_stays_missing_or_installer_fails() -> Result<()>
{
    let before = evaluate(&ubuntu_wsl_env(true, BwrapProbe::Missing, true));
    let (plan, staged) = plan_with(&before, "bubblewrap", None, |_, _| {
        Err(error(500, "unexpected secret read"))
    })?;
    assert!(staged.is_none());
    assert_eq!(plan["recipe"], "bwrap_apt");
    assert_eq!(plan["needsSudoPassword"], false);

    // Installer succeeds but re-check still shows missing -> reported honestly.
    let still_missing = apply_with(
        &plan,
        None,
        |_, _| async {
            Ok(RepairOutput {
                detail: "ok".into(),
            })
        },
        || async { evaluate(&ubuntu_wsl_env(true, BwrapProbe::Missing, true)) },
    )
    .await
    .err()
    .ok_or_else(|| error(500, "expected error when recheck stays missing"))?;
    assert_eq!(still_missing.status, 409);
    assert!(still_missing
        .message
        .contains("still reports: Not installed"));

    // Installer returns an error -> reported with current status.
    let failed = apply_with(
        &plan,
        None,
        |_, _| async { Err("dpkg lock held".into()) },
        || async { evaluate(&ubuntu_wsl_env(true, BwrapProbe::Missing, true)) },
    )
    .await
    .err()
    .ok_or_else(|| error(500, "expected error on installer failure"))?;
    assert_eq!(failed.status, 409);
    assert!(failed.message.contains("dpkg lock held"));
    assert!(failed.message.contains("Not installed"));
    Ok(())
}

#[test]
fn rejects_unsupported_macos_bubblewrap_and_allows_macos_brew_chrome_without_sudo() -> Result<()> {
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
        browsers: Vec::new(),
        bwrap: BwrapProbe::Unsupported,
        seatbelt: true,
        pdftotext: None,
        computer_missing_programs: Vec::new(),
    });
    let bwrap_err = plan_with(&mac, "bubblewrap", None, |_, _| Ok(String::new()))
        .err()
        .ok_or_else(|| error(500, "expected unsupported error"))?;
    assert_eq!(bwrap_err.status, 409);
    assert!(bwrap_err.message.contains("not supported on this platform"));

    let (plan, staged) = plan_with(&mac, "browser", None, |_, _| {
        Err(error(500, "brew should not ask for sudo"))
    })?;
    assert!(staged.is_none());
    assert_eq!(plan["recipe"], "chrome_brew");
    assert_eq!(
        plan["settings"]["command"],
        "brew install --cask google-chrome"
    );
    assert_eq!(plan["settings"]["requiresSudo"], false);

    let (pdf_plan, pdf_staged) = plan_with(&mac, "pdftotext", None, |_, _| {
        Err(error(500, "brew should not ask for sudo"))
    })?;
    assert!(pdf_staged.is_none());
    assert_eq!(pdf_plan["recipe"], "poppler_brew");
    assert_eq!(pdf_plan["settings"]["command"], "brew install poppler");
    assert_eq!(pdf_plan["settings"]["requiresSudo"], false);
    Ok(())
}

#[test]
fn declarations_expose_read_and_write_tools_without_freeform_command() -> Result<()> {
    let specs = declarations();
    let read = specs
        .iter()
        .find(|s| s["name"] == "read_host_prerequisites")
        .ok_or_else(Failure::storage)?;
    assert_eq!(read["inputSchema"]["additionalProperties"], false);
    let repair = specs
        .iter()
        .find(|s| s["name"] == "repair_host_prerequisite")
        .ok_or_else(Failure::storage)?;
    let props = repair["inputSchema"]["properties"]
        .as_object()
        .ok_or_else(Failure::storage)?;
    assert!(props.contains_key("target"));
    assert!(props.contains_key("requestId"));
    assert!(props.contains_key("secretRef"));
    assert!(!props.contains_key("command"));

    let db = rusqlite::Connection::open_in_memory().map_err(|_| Failure::storage())?;
    let instructions = guide::instructions(
        &db,
        &json!({
            "agent": guide::ID,
            "channel": Value::Null,
            "thread": Value::Null,
            "parent": Value::Null,
            "origin": Value::Null,
            "workflow_run": Value::Null
        }),
    );
    assert!(instructions.contains("read_host_prerequisites"));
    assert!(instructions.contains("repair_host_prerequisite"));
    assert!(instructions.contains("request_secret"));
    Ok(())
}

#[test]
fn guide_declarations_include_host_prerequisite_tools() -> Result<()> {
    let specs = guide::declarations()?;
    assert!(specs.iter().any(|s| s["name"] == "read_host_prerequisites"));
    assert!(specs
        .iter()
        .any(|s| s["name"] == "repair_host_prerequisite"));
    Ok(())
}
