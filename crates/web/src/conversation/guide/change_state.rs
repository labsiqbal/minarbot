//! Pure display state for Chief of Staff proposal cards across live apply,
//! in-progress reload, verified completion, and failure states.

pub(super) fn badge_label(tool: &str, status: &str, applying: bool) -> String {
    if applying {
        return if tool == "repair_host_prerequisite" {
            "Installing…".to_owned()
        } else {
            "Applying…".to_owned()
        };
    }
    match status {
        "pending" => "Ready for review",
        "applied" => "Applied",
        "applying" => "Applying…",
        "cancelled" => "Cancelled",
        "expired" => "Expired",
        "failed" => "Failed",
        "unknown" => "Check settings to confirm",
        other => other,
    }
    .to_owned()
}

pub(super) fn progress_message(tool: &str, package: &str) -> String {
    if tool == "repair_host_prerequisite" {
        if package.is_empty() {
            "Installing prerequisite… Downloading and installing system packages can take a few minutes."
                .to_owned()
        } else {
            format!(
                "Installing {package}… Downloading and installing system packages can take a few minutes."
            )
        }
    } else {
        "Applying change…".to_owned()
    }
}

pub(super) fn resolved_outcome(
    status: &str,
    local_notice: Option<&str>,
    local_error: &str,
    stored_message: Option<&str>,
) -> (Option<String>, Option<String>) {
    let non_empty = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let local_err = non_empty(Some(local_error));
    match status {
        "applied" => (
            non_empty(local_notice).or_else(|| non_empty(stored_message)),
            local_err,
        ),
        "failed" | "unknown" => (None, local_err.or_else(|| non_empty(stored_message))),
        _ => (non_empty(local_notice), local_err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prerequisite_repair_shows_installing_progress_and_minutes_hint() -> Result<(), String> {
        let label = badge_label("repair_host_prerequisite", "applying", true);
        if label != "Installing…" {
            return Err(format!("unexpected applying label: {label}"));
        }
        let progress = progress_message("repair_host_prerequisite", "google-chrome-stable");
        if !progress.contains("google-chrome-stable") || !progress.contains("few minutes") {
            return Err(format!("unexpected progress message: {progress}"));
        }
        let generic = badge_label("create_agent", "applying", true);
        if generic != "Applying…" {
            return Err(format!("unexpected generic applying label: {generic}"));
        }
        Ok(())
    }

    #[test]
    fn persisted_outcome_renders_for_success_failure_and_still_missing_after_reload(
    ) -> Result<(), String> {
        let verified =
            "Installed google-chrome-stable. Verified: Installed (/usr/bin/google-chrome-stable).";
        let (notice, err) = resolved_outcome("applied", None, "", Some(verified));
        if notice.as_deref() != Some(verified) || err.is_some() {
            return Err(format!(
                "applied after reload: notice={notice:?} err={err:?}"
            ));
        }

        let failed_reason =
            "Could not install google-chrome-stable: dpkg lock held. Current check: Not installed.";
        let (notice, err) = resolved_outcome("failed", None, "", Some(failed_reason));
        if notice.is_some() || err.as_deref() != Some(failed_reason) {
            return Err(format!(
                "failed after reload: notice={notice:?} err={err:?}"
            ));
        }

        // Live error + SSE stored message must not duplicate or leak into notice.
        let (notice, err) = resolved_outcome("failed", None, failed_reason, Some(failed_reason));
        if notice.is_some() || err.as_deref() != Some(failed_reason) {
            return Err(format!("live failure: notice={notice:?} err={err:?}"));
        }

        let unverified = "Installer finished for bubblewrap, but the prerequisite check still reports: Not installed.";
        let (notice, err) = resolved_outcome("failed", None, "", Some(unverified));
        if notice.is_some() || err.as_deref() != Some(unverified) {
            return Err(format!(
                "unverified after reload: notice={notice:?} err={err:?}"
            ));
        }

        // Conflict while another install is running keeps pending card error visible.
        let busy = "Another prerequisite installation is already running.";
        let (notice, err) = resolved_outcome("pending", None, busy, None);
        if notice.is_some() || err.as_deref() != Some(busy) {
            return Err(format!("pending conflict: notice={notice:?} err={err:?}"));
        }
        Ok(())
    }
}
