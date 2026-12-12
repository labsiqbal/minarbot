use super::*;

pub(super) fn valid(command: &Command) -> bool {
    let route = format!("^/api/(connected-apps/(key(/remove)?|connect/[a-z0-9_-]{{1,100}}|grant-all/[a-z0-9_-]{{1,100}}|disconnect/[a-z0-9_-]{{1,160}})|agents/{UUID}/(connected-apps/[a-z0-9_-]{{1,100}}|connected-app-policies)|(agents|channels|threads)/{UUID}/turns/{UUID}/app-approvals/[^/]{{1,500}})$");
    if !command.valid(
        &route,
        &[
            "revision",
            "enabled",
            "fingerprint",
            "decision",
            "confirmed",
        ],
    ) {
        return false;
    }
    let revision = command.body["revision"]
        .as_u64()
        .filter(|value| *value < (1 << 53));
    if matches!(
        command.path.as_str(),
        KEY | "/api/connected-apps/key/remove"
    ) {
        revision.is_some() && command.valid("^/api/connected-apps/key(/remove)?$", &["revision"])
    } else if command.path.contains("/app-approvals/") {
        revision.is_some_and(|value| value > 0)
            && matches!(
                command.body["decision"].as_str(),
                Some("allow" | "always" | "deny")
            )
    } else if command.path.starts_with("/api/agents/") && command.path.contains("/connected-apps/")
    {
        revision.is_some() && command.body["enabled"].is_boolean()
    } else if command.path.ends_with("/connected-app-policies") {
        command.body["fingerprint"].as_str().is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    } else {
        true
    }
}
