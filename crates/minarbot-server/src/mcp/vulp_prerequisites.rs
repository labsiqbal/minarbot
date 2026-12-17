//! Chief of Staff host prerequisite read and fixed-recipe repair tools.
//!
//! - `read_host_prerequisites`: returns the unified host prerequisite report
//!   for this host (and paired machine status) with exact distro fix recipes.
//! - `repair_host_prerequisite`: proposes one Apply card showing the exact
//!   package and fixed server-chosen command, stages any one-time `request_secret`
//!   sudo password strictly in memory, runs the fixed recipe on Apply, and
//!   re-checks the host to report the real post-install outcome.

use super::{guide, Result};
use crate::{
    computer::machines,
    data::{error, string},
    host_prerequisites::{
        self, BrowserStatus, BubblewrapStatus, FixRecipe, HostReport, PdfToolsStatus, RecipeId,
        RepairOutput,
    },
    web::Failure,
    AppState,
};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};

pub(crate) const READS: &[&str] = &["read_host_prerequisites"];
pub(crate) const WRITES: &[&str] = &["repair_host_prerequisite"];
const REPAIR_SECRET_TTL: Duration = Duration::from_secs(15 * 60);

pub(crate) fn declarations() -> Vec<Value> {
    let uuid = json!({"type":"string","pattern":"^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$"});
    let secret_ref = json!({"type":"string","pattern":"^once:[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$"});
    vec![
        json!({
            "name": "read_host_prerequisites",
            "description": "Check required host prerequisites (Chrome or Chromium, bubblewrap, pdftotext (Poppler), Computer desktop programs) on this host and list paired machines. Returns each prerequisite's status, what it is needed for, and the exact distro-specific fix recipe.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": "repair_host_prerequisite",
            "description": "Propose installing a missing or limited host prerequisite (browser, bubblewrap, or pdftotext) as one Apply card showing the exact package and server-chosen command. Never runs a command written by the model. When read_host_prerequisites reports sudoNeedsPassword: true for the fix, call request_secret first (kind: \"secret\", reason, and the exact command from read_host_prerequisites) and pass the returned secretRef. Requires Apply in Minarbot before installing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "target": {"type": "string", "enum": ["browser", "bubblewrap", "pdftotext"]},
                    "secretRef": secret_ref
                },
                "required": ["requestId", "target"],
                "additionalProperties": false
            }
        }),
    ]
}

fn read_from(report: &HostReport, paired: Vec<Value>) -> Value {
    let paired_machines: Vec<Value> = paired
        .into_iter()
        .take(30)
        .map(|machine| {
            json!({
                "id": machine["environmentId"],
                "name": machine["name"],
                "status": machine["status"],
                "pairingState": machine["pairingState"],
                "version": machine["version"],
                "prerequisites": Value::Null,
                "note": "Remote prerequisite checks are not yet synced over the machine-health channel."
            })
        })
        .collect();
    json!({
        "host": report.to_json(),
        "pairedMachines": paired_machines,
    })
}

pub(crate) async fn read(state: &AppState, name: &str) -> Result<Value> {
    if name != "read_host_prerequisites" {
        return Err(error(403, "Host prerequisite tool is unavailable."));
    }
    let report = host_prerequisites::check_fresh();
    let paired = machines::list(state).unwrap_or_default();
    Ok(read_from(&report, paired))
}

fn platform_label(report: &HostReport) -> String {
    let distro = report
        .distro
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(report.platform.as_str());
    if report.is_wsl {
        format!("{distro} (WSL, {})", report.arch)
    } else {
        format!("{distro} ({})", report.arch)
    }
}

fn select_fix<'a>(report: &'a HostReport, target: &str) -> Result<(&'static str, &'a FixRecipe)> {
    match target {
        "browser" => {
            if report.browser.status == BrowserStatus::Ok {
                return Err(error(
                    409,
                    "Chrome or Chromium is already installed and ready on this host.",
                ));
            }
            let fix = report
                .browser
                .fix
                .as_ref()
                .ok_or_else(|| error(409, "No browser installation fix is available."))?;
            Ok(("Chrome or Chromium", fix))
        }
        "bubblewrap" => match report.bubblewrap.status {
            BubblewrapStatus::Ok => Err(error(
                409,
                "bubblewrap is already installed and working on this host.",
            )),
            BubblewrapStatus::Unsupported => {
                Err(error(409, "bubblewrap is not supported on this platform."))
            }
            BubblewrapStatus::Blocked => Err(error(
                409,
                report
                    .bubblewrap
                    .fix
                    .as_ref()
                    .map(|f| f.summary.as_str())
                    .unwrap_or("bubblewrap is blocked by host user namespace policy."),
            )),
            BubblewrapStatus::Missing => {
                let fix =
                    report.bubblewrap.fix.as_ref().ok_or_else(|| {
                        error(409, "No bubblewrap installation fix is available.")
                    })?;
                Ok(("bubblewrap", fix))
            }
        },
        "pdftotext" => {
            if report.pdftotext.status == PdfToolsStatus::Ok {
                return Err(error(
                    409,
                    "pdftotext (Poppler) is already installed and ready on this host.",
                ));
            }
            let fix = report.pdftotext.fix.as_ref().ok_or_else(|| {
                error(409, "No pdftotext (Poppler) installation fix is available.")
            })?;
            Ok(("pdftotext (Poppler)", fix))
        }
        _ => Err(error(400, "Choose browser, bubblewrap, or pdftotext.")),
    }
}

/// Pure proposal planner used in production and unit tests.
/// Returns `(plan_json, optional_staged_password)` where `plan_json` never
/// contains the sudo password.
pub(crate) fn plan_with(
    report: &HostReport,
    target: &str,
    secret_ref: Option<&str>,
    take_secret: impl FnOnce(&str, &str) -> Result<String>,
) -> Result<(Value, Option<String>)> {
    let (label, fix) = select_fix(report, target)?;
    if !fix.supported {
        return Err(error(
            409,
            format!("{label} is not supported on this platform."),
        ));
    }
    let (Some(recipe_id), Some(command)) = (fix.recipe_id, fix.command.as_deref()) else {
        return Err(error(409, fix.summary.clone()));
    };
    if !fix.can_apply {
        return Err(error(
            409,
            format!(
                "Automatic install is unavailable on this host (sudo is missing). Run manually: {command}"
            ),
        ));
    }
    let package = fix.package.as_deref().unwrap_or(label);

    let staged_password = if fix.sudo_needs_password {
        let Some(reference) = secret_ref else {
            return Err(error(
                409,
                format!(
                    "Installing {package} requires a sudo password on this host. Call request_secret with kind \"secret\", a clear reason, and command set to the exact command from read_host_prerequisites, then call repair_host_prerequisite again with the returned secretRef."
                ),
            ));
        };
        Some(take_secret(reference, command)?)
    } else {
        None
    };

    let sudo_status = if fix.sudo_needs_password {
        "Provided privately (one-time)"
    } else if fix.needs_sudo {
        "Not required (passwordless or root)"
    } else {
        "Not required"
    };

    let plan = json!({
        "tool": "repair_host_prerequisite",
        "vulpPrerequisiteOperation": "repair_host_prerequisite",
        "prerequisiteId": target,
        "recipe": recipe_id.as_str(),
        "needsSudoPassword": fix.sudo_needs_password,
        "target": {
            "prerequisite": label,
            "platform": platform_label(report),
        },
        "settings": {
            "package": package,
            "command": command,
            "requiresSudo": fix.needs_sudo,
            "sudoPassword": sudo_status,
        },
    });
    Ok((plan, staged_password))
}

pub(crate) fn plan(
    state: &AppState,
    turn_id: &str,
    change_id: &str,
    args: &Value,
) -> Result<Value> {
    let target = string(args, "target");
    let secret_ref = args["secretRef"].as_str();
    let report = host_prerequisites::check_fresh();
    let (plan, staged) = plan_with(&report, target, secret_ref, |reference, command| {
        state
            .turns
            .private_inputs(turn_id)?
            .take_command_secret(guide::ID, reference, command)
    })?;
    if let Some(password) = staged {
        state
            .turns
            .repair_secrets
            .stage(change_id.to_owned(), password, REPAIR_SECRET_TTL);
    }
    Ok(plan)
}

pub(crate) fn cancel(state: &AppState, change_id: &str) {
    state.turns.repair_secrets.remove(change_id);
}

/// Executes the fixed recipe from `plan`, re-runs the prerequisite check, and
/// reports the real post-install status.
pub(crate) async fn apply_with<F, Fut, R, RFut>(
    plan: &Value,
    password: Option<String>,
    runner: F,
    recheck: R,
) -> Result<Value>
where
    F: FnOnce(RecipeId, Option<String>) -> Fut,
    Fut: Future<Output = std::result::Result<RepairOutput, String>>,
    R: FnOnce() -> RFut,
    RFut: Future<Output = HostReport>,
{
    let recipe = RecipeId::from_str(string(plan, "recipe")).ok_or_else(Failure::storage)?;
    let prerequisite = string(plan, "prerequisiteId");
    let package = string(&plan["settings"], "package");
    let needs_pw = plan["needsSudoPassword"] == true;
    if needs_pw && password.is_none() {
        return Err(error(
            409,
            "The one-time sudo password expired or is unavailable. Ask Vulp to propose the install again.",
        ));
    }

    let install_result = runner(recipe, password).await;
    let after = recheck().await;
    let (verified, detail) = match prerequisite {
        "browser" => (
            after.browser.status == BrowserStatus::Ok,
            after.browser.detail.clone(),
        ),
        "bubblewrap" => (
            after.bubblewrap.status == BubblewrapStatus::Ok,
            after.bubblewrap.detail.clone(),
        ),
        "pdftotext" => (
            after.pdftotext.status == PdfToolsStatus::Ok,
            after.pdftotext.detail.clone(),
        ),
        _ => return Err(Failure::storage()),
    };

    match install_result {
        Err(reason) => Err(error(
            409,
            format!("Could not install {package}: {reason}. Current check: {detail}."),
        )),
        Ok(_) if verified => Ok(json!({
            "message": format!("Installed {package}. Verified: {detail}."),
            "verified": true,
            "host": after.to_json(),
        })),
        Ok(_) => Err(error(
            409,
            format!(
                "Installer finished for {package}, but the prerequisite check still reports: {detail}."
            ),
        )),
    }
}

pub(crate) async fn apply(state: &AppState, change_id: &str, plan: &Value) -> Result<Value> {
    let password = state.turns.repair_secrets.take(change_id);
    let result = apply_with(
        plan,
        password,
        host_prerequisites::execute_recipe,
        || async {
            crate::supervisor::spawn_blocking("host prerequisite recheck", || {
                host_prerequisites::invalidate_cache();
                host_prerequisites::check_fresh()
            })
            .await
            .unwrap_or_else(|_| host_prerequisites::check_fresh())
        },
    )
    .await;
    host_prerequisites::invalidate_cache();
    result
}

#[cfg(test)]
#[path = "vulp_prerequisites_tests.rs"]
mod tests;
