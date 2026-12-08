//! Concise, single-line summaries of tool arguments for collapsed work-group labels.

use crate::turns::diagnostics;
use serde_json::Value;

const MAX_SUMMARY_CHARS: usize = 72;

/// Attaches concise `summary` strings to serialized step rows while stripping raw `arguments`.
pub(crate) fn attach_all(mut items: Vec<Value>) -> Vec<Value> {
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            let raw = obj.remove("arguments").and_then(|v| match v {
                Value::String(s) => Some(s),
                Value::Null => None,
                other => Some(other.to_string()),
            });
            if let Some(summary) = summarize(
                obj.get("name").and_then(Value::as_str).unwrap_or(""),
                raw.as_deref(),
            ) {
                obj.insert("summary".into(), Value::String(summary));
            }
        }
    }
    items
}

/// Summarizes a tool invocation for display in the conversation work log.
/// Returns `None` if the tool has no useful argument summary or if redaction fired.
pub(crate) fn summarize(name: &str, arguments: Option<&str>) -> Option<String> {
    let raw = arguments?.trim();
    if raw.is_empty() {
        return None;
    }
    let clean = diagnostics::text(raw, &[]);
    if clean.contains("[REDACTED]") {
        return None;
    }
    let parsed = parse_arguments(&clean)?;
    let bare = name.rsplit("__").next().unwrap_or(name);
    let summary = match bare {
        "commandExecution" | "exec_command" | "Bash" | "bash" | "run_shell" => {
            summarize_shell(&parsed)
        }
        "fileChange"
        | "apply_patch"
        | "Edit"
        | "MultiEdit"
        | "replace_workspace_file"
        | "create_text_file"
        | "create_workspace_file" => summarize_edit(&parsed),
        "read_file"
        | "Read"
        | "read_workspace_file"
        | "inspect_workspace_file"
        | "read_attachment" => summarize_read(&parsed),
        "webSearch" | "WebSearch" | "web_search" => summarize_search(&parsed),
        "delegate_task" => summarize_delegate(&parsed),
        "wait_task" => summarize_wait_task(&parsed),
        _ => None,
    }?;
    if summary.contains("[REDACTED]") {
        return None;
    }
    let single_line = collapse_whitespace(&summary);
    if single_line.is_empty() {
        return None;
    }
    Some(truncate(&single_line, MAX_SUMMARY_CHARS))
}

fn parse_arguments(raw: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(raw).ok()?;
    match value {
        Value::String(inner) => serde_json::from_str(&inner).ok(),
        other => Some(other),
    }
}

fn summarize_shell(args: &Value) -> Option<String> {
    if let Some(description) = args
        .get("description")
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|text| !text.is_empty())
    {
        return Some(capitalize_first(&description));
    }
    let command = args
        .get("command")
        .or_else(|| args.get("cmd"))
        .and_then(Value::as_str)?;
    let stripped = strip_shell_wrapper(command);
    let normalized = collapse_whitespace(stripped);
    if normalized.is_empty() {
        return None;
    }
    if starts_with_run_verb(&normalized) {
        Some(capitalize_first(&normalized))
    } else {
        Some(format!("Run {normalized}"))
    }
}

fn strip_shell_wrapper(command: &str) -> &str {
    let mut current = command.trim();
    for prefix in [
        "/bin/bash -lc ",
        "/bin/bash -c ",
        "bash -lc ",
        "bash -c ",
        "/bin/sh -lc ",
        "/bin/sh -c ",
        "sh -lc ",
        "sh -c ",
        "zsh -lc ",
        "zsh -c ",
    ] {
        if let Some(rest) = current.strip_prefix(prefix) {
            current = rest.trim();
            break;
        }
    }
    if current.len() >= 2
        && ((current.starts_with('"') && current.ends_with('"'))
            || (current.starts_with('\'') && current.ends_with('\'')))
    {
        current = &current[1..current.len() - 1];
    }
    current.trim()
}

fn starts_with_run_verb(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case("run"))
}

fn summarize_edit(args: &Value) -> Option<String> {
    let paths = collect_paths(args);
    match paths.as_slice() {
        [] => None,
        [single] => Some(format!("Edit {single}")),
        many => Some(format!("Edit {} files", many.len())),
    }
}

fn summarize_read(args: &Value) -> Option<String> {
    let path = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .or_else(|| args.get("target_file"))
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)?;
    let base = basename(path)?;
    Some(format!("Read {base}"))
}

fn summarize_search(args: &Value) -> Option<String> {
    let query = args
        .get("query")
        .or_else(|| args.get("q"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|text| !text.is_empty())?;
    let bounded = truncate(&query, MAX_SUMMARY_CHARS.saturating_sub(9));
    Some(format!("Search \"{bounded}\""))
}

fn summarize_delegate(args: &Value) -> Option<String> {
    let text = args
        .get("task")
        .or_else(|| args.get("text"))
        .or_else(|| args.get("prompt"))
        .or_else(|| args.get("message"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|text| !text.is_empty())?;
    let bounded = truncate(&text, MAX_SUMMARY_CHARS.saturating_sub(10));
    Some(format!("Delegate: {bounded}"))
}

fn summarize_wait_task(args: &Value) -> Option<String> {
    let task_id = args
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let timeout = args.get("timeoutSeconds").and_then(Value::as_u64);
    match (task_id, timeout) {
        (Some(id), Some(secs)) => {
            let short: String = id.chars().take(8).collect();
            Some(format!("Wait for task {short} ({secs}s)"))
        }
        (Some(id), None) => {
            let short: String = id.chars().take(8).collect();
            Some(format!("Wait for task {short}"))
        }
        (None, Some(secs)) => Some(format!("Wait for task ({secs}s)")),
        (None, None) => None,
    }
}

fn collect_paths(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = args.as_array() {
        for item in items {
            if let Some(base) = item
                .get("path")
                .or_else(|| item.get("file_path"))
                .and_then(Value::as_str)
                .and_then(basename)
            {
                push_unique(&mut out, base);
            }
        }
        return out;
    }
    for key in ["path", "file_path", "target_file", "name"] {
        if let Some(base) = args.get(key).and_then(Value::as_str).and_then(basename) {
            push_unique(&mut out, base);
        }
    }
    if let Some(changes) = args.get("changes").and_then(Value::as_array) {
        for change in changes {
            if let Some(base) = change
                .get("path")
                .or_else(|| change.get("file_path"))
                .and_then(Value::as_str)
                .and_then(basename)
            {
                push_unique(&mut out, base);
            }
        }
    }
    if let Some(edits) = args.get("edits").and_then(Value::as_array) {
        for edit in edits {
            if let Some(base) = edit
                .get("path")
                .or_else(|| edit.get("file_path"))
                .and_then(Value::as_str)
                .and_then(basename)
            {
                push_unique(&mut out, base);
            }
        }
    }
    if let Some(patch) = args.get("patch").and_then(Value::as_str) {
        for line in patch.lines() {
            for prefix in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
                if let Some(path) = line.strip_prefix(prefix) {
                    if let Some(base) = basename(path.trim()) {
                        push_unique(&mut out, base);
                    }
                }
            }
        }
    }
    out
}

fn push_unique(items: &mut Vec<String>, item: String) {
    if !items.iter().any(|existing| existing == &item) {
        items.push(item);
    }
}

fn basename(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    let base = trimmed.rsplit(['/', '\\']).next()?.trim();
    (!base.is_empty()).then(|| base.to_owned())
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_claude_bash_description() {
        let args = r#"{"command":"cargo clippy --workspace --all-targets","description":"run workspace clippy check"}"#;
        assert_eq!(
            summarize("Bash", Some(args)).as_deref(),
            Some("Run workspace clippy check")
        );
    }

    #[test]
    fn summarizes_codex_command_execution_stripping_shell_wrapper() {
        let args = r#"{"command":"/bin/bash -lc \"cargo xtask file-size\"","cwd":"/repo"}"#;
        assert_eq!(
            summarize("commandExecution", Some(args)).as_deref(),
            Some("Run cargo xtask file-size")
        );
    }

    #[test]
    fn drops_summaries_with_redacted_secrets() {
        let args = r#"{"command":"curl -H 'Authorization: Bearer secret-token-123456' https://example.com"}"#;
        assert_eq!(summarize("run_shell", Some(args)), None);

        let pre_redacted = r#"{"command":"echo [REDACTED]"}"#;
        assert_eq!(summarize("Bash", Some(pre_redacted)), None);
    }

    #[test]
    fn summarizes_file_edits_and_reads() {
        assert_eq!(
            summarize(
                "Edit",
                Some(r#"{"file_path":"crates/web/src/conversation/vnc.rs"}"#)
            )
            .as_deref(),
            Some("Edit vnc.rs")
        );
        assert_eq!(
            summarize("fileChange", Some(r#"[{"path":"a.rs"},{"path":"b.css"}]"#)).as_deref(),
            Some("Edit 2 files")
        );
        assert_eq!(
            summarize(
                "fileChange",
                Some(
                    r#"{"changes":[{"path":"src/a.rs"},{"path":"src/b.css"},{"path":"src/c.rs"}]}"#
                )
            )
            .as_deref(),
            Some("Edit 3 files")
        );
        assert_eq!(
            summarize(
                "read_workspace_file",
                Some(r#"{"path":"crates/web/src/conversation/turn.rs"}"#)
            )
            .as_deref(),
            Some("Read turn.rs")
        );
    }

    #[test]
    fn summarizes_web_search_and_truncates_long_commands() {
        assert_eq!(
            summarize("webSearch", Some(r#"{"query":"leptos keyed for loop"}"#)).as_deref(),
            Some("Search \"leptos keyed for loop\"")
        );
        let long_cmd = format!(
            r#"{{"command":"cargo test --package {}"}}"#,
            "x".repeat(120)
        );
        let out = summarize("exec_command", Some(&long_cmd)).unwrap_or_default();
        assert_eq!(out.chars().count(), MAX_SUMMARY_CHARS);
        assert!(out.ends_with('…'));
        assert_eq!(summarize("mcp__minarbot__list_agents", Some("{}")), None);
    }

    #[test]
    fn summarizes_delegate_and_wait_task() {
        assert_eq!(
            summarize(
                "mcp__minarbot__delegate_task",
                Some(r#"{"agent":"agent-1","task":"Build the hero section and verify mobile layout"}"#)
            )
            .as_deref(),
            Some("Delegate: Build the hero section and verify mobile layout")
        );
        assert_eq!(
            summarize(
                "mcp__minarbot__wait_task",
                Some(r#"{"taskId":"8f3a1b2c-1234-4567-89ab-0123456789ab","timeoutSeconds":60}"#)
            )
            .as_deref(),
            Some("Wait for task 8f3a1b2c (60s)")
        );
        assert_eq!(
            summarize(
                "wait_task",
                Some(r#"{"taskId":"8f3a1b2c-1234-4567-89ab-0123456789ab"}"#)
            )
            .as_deref(),
            Some("Wait for task 8f3a1b2c")
        );
    }
}
