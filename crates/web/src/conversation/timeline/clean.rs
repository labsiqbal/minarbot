//! Client-side cleanup for historical step summaries and legacy error strings
//! persisted in older conversation turns.

/// Replaces legacy "Coding harness" terminology with clearer product wording.
pub(crate) fn clean_harness_jargon(text: &str) -> String {
    text.replace("Coding harness", "Agent engine")
        .replace("coding harness", "agent engine")
}

/// Cleans historical `delegate_task` and `wait_task` step summaries so older
/// persisted turns never display raw `Delegate: Workspace folder: ...` paths
/// or hex task IDs like `Wait for task 64dbdd1e (30s)`.
pub(super) fn clean_step_summary(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = clean_harness_jargon(trimmed);
    if let Some(cleaned) = clean_wait_summary(&normalized) {
        return Some(cleaned);
    }
    clean_delegate_summary(&normalized)
}

fn clean_wait_summary(text: &str) -> Option<String> {
    let rest = strip_prefix_ignore_ascii_case(text, "wait for task")?;
    let rest = rest.trim();
    let (head, timeout) = extract_trailing_timeout(rest);
    let head = head.trim();
    if head.is_empty() || is_task_id_token(head) {
        return Some(match timeout {
            Some(secs) => format!("Waiting up to {secs}"),
            None => "Waiting for delegated tasks".to_owned(),
        });
    }
    Some(match timeout {
        Some(secs) => format!("Wait for {head} ({secs})"),
        None => format!("Wait for {head}"),
    })
}

fn clean_delegate_summary(text: &str) -> Option<String> {
    let mut current = text.trim();
    let mut stripped_delegate = false;
    if let Some(rest) = strip_prefix_ignore_ascii_case(current, "delegate:") {
        current = rest.trim_start();
        stripped_delegate = true;
    }
    while let Some(after_label) = strip_prefix_ignore_ascii_case(current, "workspace folder:") {
        let after_ws = after_label.trim_start();
        // Skip the path token (stopping at whitespace or newline).
        let after_path = match after_ws.find(char::is_whitespace) {
            Some(idx) => &after_ws[idx..],
            None => "",
        };
        current = after_path.trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, '.' | ';' | '|' | '-' | '—' | ':')
        });
        stripped_delegate = true;
    }
    let collapsed = current.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if stripped_delegate {
        Some(capitalize_first(&collapsed))
    } else {
        Some(collapsed)
    }
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

fn extract_trailing_timeout(value: &str) -> (&str, Option<&str>) {
    let trimmed = value.trim_end();
    if !trimmed.ends_with(')') {
        return (trimmed, None);
    }
    let Some(open) = trimmed.rfind('(') else {
        return (trimmed, None);
    };
    let inside = trimmed[open + 1..trimmed.len() - 1].trim();
    let is_duration = !inside.is_empty()
        && inside.ends_with('s')
        && inside[..inside.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_digit());
    if is_duration {
        (trimmed[..open].trim_end(), Some(inside))
    } else {
        (trimmed, None)
    }
}

fn is_task_id_token(token: &str) -> bool {
    let clean = token.trim_end_matches('…');
    clean.len() >= 6
        && clean.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && clean.bytes().any(|b| b.is_ascii_digit())
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    #[test]
    fn cleans_historical_delegate_and_wait_summaries() -> Result<(), Box<dyn Error>> {
        assert_eq!(
            clean_step_summary("Delegate: Workspace folder: /home/iqbal/.gemini/anti…"),
            None
        );
        assert_eq!(
            clean_step_summary(
                "Delegate: Workspace folder: /home/iqbal/demo\n\nWrite product brief in brief.md"
            )
            .as_deref(),
            Some("Write product brief in brief.md")
        );
        assert_eq!(
            clean_step_summary("Delegate: build landing page").as_deref(),
            Some("Build landing page")
        );
        assert_eq!(
            clean_step_summary("Wait for task 64dbdd1e (30s)").as_deref(),
            Some("Waiting up to 30s")
        );
        assert_eq!(
            clean_step_summary("Wait for task 64dbdd1e").as_deref(),
            Some("Waiting for delegated tasks")
        );
        assert_eq!(
            clean_step_summary("Wait for task (45s)").as_deref(),
            Some("Waiting up to 45s")
        );
        assert_eq!(
            clean_step_summary("Wait for task Sora (30s)").as_deref(),
            Some("Wait for Sora (30s)")
        );
        assert_eq!(
            clean_step_summary("Run workspace clippy check").as_deref(),
            Some("Run workspace clippy check")
        );
        assert_eq!(
            clean_harness_jargon("Coding harness stopped before completion."),
            "Agent engine stopped before completion."
        );
        Ok(())
    }
}
