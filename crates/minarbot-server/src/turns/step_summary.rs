//! Concise, single-line summaries of tool arguments for collapsed work-group labels.

use crate::turns::diagnostics;
use serde_json::Value;
use std::collections::HashMap;

const MAX_SUMMARY_CHARS: usize = 72;

/// Optional lookup tables used to turn agent and delegation task IDs into
/// human-readable names when rendering work-log step summaries.
#[derive(Default)]
pub(crate) struct StepContext {
    pub(crate) agents: HashMap<String, String>,
    pub(crate) tasks: HashMap<String, String>,
}

/// Attaches concise `summary` strings to serialized step rows while stripping raw `arguments`.
#[allow(dead_code)]
pub(crate) fn attach_all(items: Vec<Value>) -> Vec<Value> {
    attach_all_with_context(items, &StepContext::default())
}

/// Attaches concise `summary` strings using optional agent/task name lookups.
pub(crate) fn attach_all_with_context(mut items: Vec<Value>, ctx: &StepContext) -> Vec<Value> {
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            let raw = obj.remove("arguments").and_then(|v| match v {
                Value::String(s) => Some(s),
                Value::Null => None,
                other => Some(other.to_string()),
            });
            if let Some(summary) = summarize_with_context(
                obj.get("name").and_then(Value::as_str).unwrap_or(""),
                raw.as_deref(),
                ctx,
            ) {
                obj.insert("summary".into(), Value::String(summary));
            }
        }
    }
    items
}

/// Summarizes a tool invocation for display in the conversation work log.
/// Returns `None` if the tool has no useful argument summary or if redaction fired.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn summarize(name: &str, arguments: Option<&str>) -> Option<String> {
    summarize_with_context(name, arguments, &StepContext::default())
}

pub(crate) fn summarize_with_context(
    name: &str,
    arguments: Option<&str>,
    ctx: &StepContext,
) -> Option<String> {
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
        "delegate_task" => summarize_delegate(&parsed, ctx),
        "wait_task" => summarize_wait_task(&parsed, ctx),
        "swarm_spawn" => summarize_swarm_spawn(&parsed),
        "swarm_wait" => summarize_swarm_wait(&parsed),
        "swarm_post" => summarize_swarm_post(&parsed),
        "swarm_read" => summarize_swarm_read(&parsed),
        "swarm_stop" => summarize_swarm_stop(&parsed),
        "dev_server" => summarize_dev_server(&parsed),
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

fn looks_like_uuid(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() == 36
        && trimmed.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn strip_ci_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn strip_labeled_prefix<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let mut rest = strip_ci_prefix(text, label)?;
    let trimmed = rest.trim_start();
    if let Some(after_open) = trimmed.strip_prefix('(') {
        let (_, after_close) = after_open.split_once(')')?;
        rest = after_close;
    }
    rest.trim_start().strip_prefix(':')
}

fn strip_workspace_boilerplate(line: &str) -> &str {
    let mut current = line.trim();
    loop {
        if let Some(rest) = strip_ci_prefix(current, "delegate:") {
            current = rest.trim_start();
            continue;
        }
        let mut stripped = false;
        for label in [
            "workspace folder",
            "working directory",
            "project folder",
            "workspace root",
            "workspace",
        ] {
            if let Some(rest) = strip_labeled_prefix(current, label) {
                let rest = rest.trim_start();
                let after_path = if let Some(quoted) = rest.strip_prefix('`') {
                    quoted.split_once('`').map(|(_, tail)| tail).unwrap_or("")
                } else if let Some(quoted) = rest.strip_prefix('"') {
                    quoted.split_once('"').map(|(_, tail)| tail).unwrap_or("")
                } else {
                    match rest.find(char::is_whitespace) {
                        Some(idx) => &rest[idx..],
                        None => "",
                    }
                };
                current = after_path
                    .trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '-' | '—' | '·')
                    })
                    .trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    current
}

/// Removes boilerplate `"Delegate:"` and `"Workspace folder: <path>"` headers
/// from delegated task prompts so UI labels show the actual assignment.
pub(crate) fn clean_task_text(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let cleaned = strip_workspace_boilerplate(line);
        if !cleaned.is_empty() {
            kept.push(cleaned);
        }
    }
    collapse_whitespace(&kept.join(" "))
}

fn resolve_agent_label(args: &Value, ctx: &StepContext) -> Option<String> {
    for key in [
        "agentName",
        "agent_name",
        "targetName",
        "target_name",
        "name",
        "agent",
        "recipient",
        "target",
    ] {
        let Some(raw) = args.get(key).and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        if let Some(mapped) = ctx
            .agents
            .get(raw)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        {
            return Some(mapped.to_owned());
        }
        if !looks_like_uuid(raw) {
            return Some(raw.to_owned());
        }
    }
    None
}

fn summarize_delegate(args: &Value, ctx: &StepContext) -> Option<String> {
    let agent = resolve_agent_label(args, ctx);
    let task = args
        .get("task")
        .or_else(|| args.get("text"))
        .or_else(|| args.get("prompt"))
        .or_else(|| args.get("message"))
        .and_then(Value::as_str)
        .map(clean_task_text)
        .filter(|text| !text.is_empty());
    match (agent, task) {
        (Some(name), Some(task)) => Some(format!("{name} · {task}")),
        (None, Some(task)) => Some(task),
        (Some(name), None) => Some(format!("Delegate to {name}")),
        (None, None) => None,
    }
}

fn summarize_wait_task(args: &Value, ctx: &StepContext) -> Option<String> {
    let agent = resolve_agent_label(args, ctx).or_else(|| {
        args.get("taskId")
            .and_then(Value::as_str)
            .map(str::trim)
            .and_then(|id| ctx.tasks.get(id))
            .filter(|name| !name.is_empty())
            .cloned()
    });
    let timeout = args.get("timeoutSeconds").and_then(Value::as_u64);
    match (agent, timeout) {
        (Some(name), Some(secs)) => Some(format!("Wait for {name} ({secs}s)")),
        (Some(name), None) => Some(format!("Wait for {name}")),
        (None, Some(secs)) => Some(format!("Waiting up to {secs}s")),
        (None, None) => Some("Waiting for delegated tasks".to_owned()),
    }
}

fn summarize_swarm_spawn(args: &Value) -> Option<String> {
    let workers = args.get("workers").and_then(Value::as_array)?;
    if workers.is_empty() {
        return None;
    }
    let names: Vec<&str> = workers
        .iter()
        .filter_map(|w| w.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let noun = if workers.len() == 1 {
        "subagent"
    } else {
        "subagents"
    };
    if names.is_empty() {
        Some(format!("Spawn {} {noun}", workers.len()))
    } else {
        Some(format!(
            "Spawn {} {noun} ({})",
            workers.len(),
            names.join(", ")
        ))
    }
}

fn summarize_swarm_wait(args: &Value) -> Option<String> {
    let timeout = args
        .get("timeout_seconds")
        .or_else(|| args.get("timeoutSeconds"))
        .and_then(Value::as_u64);
    match timeout {
        Some(secs) => Some(format!("Wait for swarm updates ({secs}s)")),
        None => Some("Wait for swarm updates".to_owned()),
    }
}

fn summarize_swarm_post(args: &Value) -> Option<String> {
    let text = args
        .get("text")
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())?;
    Some(format!("Post to swarm: {text}"))
}

fn summarize_swarm_read(args: &Value) -> Option<String> {
    match args.get("since").and_then(Value::as_u64) {
        Some(seq) if seq > 0 => Some(format!("Read swarm board after #{seq}")),
        _ => Some("Read swarm board".to_owned()),
    }
}

fn summarize_swarm_stop(args: &Value) -> Option<String> {
    match args
        .get("worker")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        Some(name) => Some(format!("Stop swarm worker {name}")),
        None => Some("Stop all swarm workers".to_owned()),
    }
}

fn summarize_dev_server(args: &Value) -> Option<String> {
    let action = args.get("action").and_then(Value::as_str).map(str::trim)?;
    let port = args
        .get("port")
        .and_then(Value::as_u64)
        .filter(|p| (1..=65535).contains(p));
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "dev");
    let suffix = match (port, name) {
        (Some(p), _) => format!(" (:{p})"),
        (None, Some(n)) if !n.eq_ignore_ascii_case("all") => format!(" ({n})"),
        _ => String::new(),
    };
    match action {
        "start" => Some(format!("Start dev server{suffix}")),
        "stop" if name.is_some_and(|n| n.eq_ignore_ascii_case("all")) => {
            Some("Stop all dev servers".to_owned())
        }
        "stop" => Some(format!("Stop dev server{suffix}")),
        "status" => Some(format!("Check dev server{suffix}")),
        "logs" => Some(format!("Read dev server logs{suffix}")),
        _ => None,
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
    fn summarizes_delegate_and_wait_task() -> std::result::Result<(), String> {
        assert_eq!(
            summarize(
                "mcp__minarbot__delegate_task",
                Some(r#"{"agent":"Sora","task":"Workspace folder: /home/iqbal/.gemini/antigravity/demo\nWrite product brief in brief.md"}"#)
            )
            .as_deref(),
            Some("Sora · Write product brief in brief.md")
        );
        assert_eq!(
            summarize(
                "delegate_task",
                Some(r#"{"agent":"8f3a1b2c-1234-4567-89ab-0123456789ab","task":"Delegate: Workspace folder: /tmp/work. Build hero section"}"#)
            )
            .as_deref(),
            Some("Build hero section")
        );
        assert_eq!(
            clean_task_text(
                "Workspace folder (exact path): /home/iqbal/demo\nWrite Aurora Studio brief.md"
            ),
            "Write Aurora Studio brief.md"
        );

        let mut ctx = StepContext::default();
        ctx.agents
            .insert("8f3a1b2c-1234-4567-89ab-0123456789ab".into(), "Sora".into());
        ctx.tasks
            .insert("64dbdd1e-1234-4567-89ab-0123456789ab".into(), "Sora".into());
        assert_eq!(
            summarize_with_context(
                "mcp__minarbot__delegate_task",
                Some(r#"{"agent":"8f3a1b2c-1234-4567-89ab-0123456789ab","task":"Write brief.md"}"#),
                &ctx
            )
            .as_deref(),
            Some("Sora · Write brief.md")
        );
        assert_eq!(
            summarize_with_context(
                "mcp__minarbot__wait_task",
                Some(r#"{"taskId":"64dbdd1e-1234-4567-89ab-0123456789ab","timeoutSeconds":30}"#),
                &ctx
            )
            .as_deref(),
            Some("Wait for Sora (30s)")
        );
        assert_eq!(
            summarize(
                "mcp__minarbot__wait_task",
                Some(r#"{"taskId":"64dbdd1e-1234-4567-89ab-0123456789ab","timeoutSeconds":30}"#)
            )
            .as_deref(),
            Some("Waiting up to 30s")
        );
        assert_eq!(
            summarize(
                "wait_task",
                Some(r#"{"taskId":"64dbdd1e-1234-4567-89ab-0123456789ab"}"#)
            )
            .as_deref(),
            Some("Waiting for delegated tasks")
        );
        Ok(())
    }

    #[test]
    fn summarizes_swarm_tools() -> std::result::Result<(), String> {
        assert_eq!(
            summarize(
                "mcp__minarbot__swarm_spawn",
                Some(r#"{"workers":[{"name":"design-tokens","brief":"tokens"},{"name":"app-js","brief":"js"}]}"#)
            )
            .as_deref(),
            Some("Spawn 2 subagents (design-tokens, app-js)")
        );
        assert_eq!(
            summarize("swarm_wait", Some(r#"{"since":3,"timeout_seconds":60}"#)).as_deref(),
            Some("Wait for swarm updates (60s)")
        );
        assert_eq!(
            summarize(
                "swarm_post",
                Some(r#"{"text":"@coordinator [done] Built tokens.css"}"#)
            )
            .as_deref(),
            Some("Post to swarm: @coordinator [done] Built tokens.css")
        );
        assert_eq!(
            summarize("swarm_read", Some(r#"{"since":4}"#)).as_deref(),
            Some("Read swarm board after #4")
        );
        assert_eq!(
            summarize("swarm_stop", Some(r#"{"worker":"design-tokens"}"#)).as_deref(),
            Some("Stop swarm worker design-tokens")
        );
        assert_eq!(
            summarize("swarm_stop", Some(r#"{"worker":"all"}"#)).as_deref(),
            Some("Stop all swarm workers")
        );
        Ok(())
    }

    #[test]
    fn summarizes_dev_server_actions() {
        assert_eq!(
            summarize(
                "mcp__minarbot__dev_server",
                Some(r#"{"action":"start","command":"npm run dev","port":3000}"#)
            )
            .as_deref(),
            Some("Start dev server (:3000)")
        );
        assert_eq!(
            summarize("dev_server", Some(r#"{"action":"status"}"#)).as_deref(),
            Some("Check dev server")
        );
        assert_eq!(
            summarize("dev_server", Some(r#"{"action":"logs","name":"web"}"#)).as_deref(),
            Some("Read dev server logs (web)")
        );
        assert_eq!(
            summarize("dev_server", Some(r#"{"action":"stop","port":8000}"#)).as_deref(),
            Some("Stop dev server (:8000)")
        );
        assert_eq!(
            summarize("dev_server", Some(r#"{"action":"stop","name":"all"}"#)).as_deref(),
            Some("Stop all dev servers")
        );
    }
}
