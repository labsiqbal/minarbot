//! The work log a room reply opens under its status: streamed prose, tool steps from the
//! stream, the journal and the harness merged into one list, members that stayed quiet and
//! the fallback model.
use super::Activity;
use serde_json::Value;

/// One line of a reply's work log. Prose rows render as Markdown; step rows carry a state.
#[derive(Debug, PartialEq)]
pub(super) struct WorkRow {
    pub text: String,
    pub prose: bool,
    pub state: Option<&'static str>,
}

/// A tool call the server journaled for the turn.
#[derive(Clone)]
struct Journal<'a> {
    id: &'a str,
    name: &'a str,
    title: Option<&'a str>,
    state: Option<&'a str>,
    failed: bool,
    /// Whether the step belongs before the first coordination action; reply rows have none.
    leading: bool,
}

/// A step the harness reported, or a tool segment from the stream.
#[derive(Clone)]
struct Native<'a> {
    id: &'a str,
    name: &'a str,
    state: Option<&'a str>,
    failed: bool,
}

struct Step<'a> {
    id: &'a str,
    title: String,
    tool: Option<Journal<'a>>,
    native: Option<Native<'a>>,
}

/// JavaScript truthiness of a JSON value, as the server's `failed` flags are numbers.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn journal(value: &Value) -> Option<Journal<'_>> {
    Some(Journal {
        id: value["id"].as_str()?,
        name: value["name"].as_str()?,
        title: value["title"].as_str(),
        state: value["state"].as_str(),
        failed: truthy(&value["failed"]),
        leading: value["after_action"]
            .as_f64()
            .is_none_or(|after| after >= 0.0),
    })
}

fn native(value: &Value) -> Option<Native<'_>> {
    Some(Native {
        id: value["id"].as_str()?,
        name: value["name"].as_str()?,
        state: value["state"].as_str(),
        failed: truthy(&value["failed"]),
    })
}

/// Bookkeeping the harness and the model emit as steps; the log leaves them out.
fn hidden(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let joined = |first: &str, second: &str| {
        name.strip_prefix(first).is_some_and(|rest| {
            let rest = rest.strip_prefix([' ', '_', '-']).unwrap_or(rest);
            rest == second
        })
    };
    matches!(name.as_str(), "reasoning" | "plan")
        || ["user", "agent", "assistant"]
            .iter()
            .any(|first| joined(first, "message"))
        || joined("context", "compaction")
        || joined("verification", "reminder")
}

/// Journal names carry Minarbot's MCP prefix; harness names do not.
fn journal_name(name: &str) -> &str {
    name.strip_prefix("mcp__minarbot__").unwrap_or(name)
}

/// Sentence-case title from a tool name: its last `__` part with `_` and `-` runs as spaces.
pub(super) fn tool_title(name: &str) -> String {
    let last = name.split("__").last().unwrap_or_default();
    let mut spaced = String::with_capacity(last.len());
    let mut joiner = false;
    for char in last.chars() {
        if char == '_' || char == '-' {
            if !joiner {
                spaced.push(' ');
            }
            joiner = true;
        } else {
            spaced.push(char);
            joiner = false;
        }
    }
    let mut chars = spaced.chars();
    match chars.next() {
        // A line break or a character outside the Basic Multilingual Plane stays as it is.
        Some(first)
            if !matches!(first, '\n' | '\r' | '\u{2028}' | '\u{2029}')
                && first.len_utf16() == 1 =>
        {
            first.to_uppercase().chain(chars).collect()
        }
        _ => spaced,
    }
}

fn step_title(name: &str) -> String {
    if name.starts_with('/') || ["commandExecution", "exec_command", "Bash", "bash"].contains(&name)
    {
        return "Run shell".into();
    }
    if ["fileChange", "apply_patch", "Edit", "MultiEdit"].contains(&name) {
        return "Edit files".into();
    }
    let known = match name {
        "WebSearch" | "webSearch" => Some("Search web"),
        "imageView" => Some("View image"),
        "imageGeneration" => Some("Generate image"),
        "collabAgentToolCall" => Some("Coordinate with agent"),
        "dynamicToolCall" | "mcpToolCall" => Some("Call tool"),
        _ => None,
    };
    if let Some(title) = known {
        return title.into();
    }
    // camelCase names read as words.
    let mut words = String::with_capacity(name.len() + 4);
    let mut previous = None::<char>;
    for char in name.chars() {
        if previous.is_some_and(|last| last.is_ascii_lowercase()) && char.is_ascii_uppercase() {
            words.push(' ');
        }
        words.push(char);
        previous = Some(char);
    }
    tool_title(&words)
}

fn step_state(state: Option<&str>, turn_status: &str) -> &'static str {
    match state.unwrap_or_default() {
        "completed" | "done" | "received" | "succeeded" => "Completed",
        "failed" | "error" | "uncertain" => "Failed",
        "declined" | "denied" | "rejected" => "Declined",
        "blocked" | "blocked_by_rule" => "Blocked by rule",
        "waiting" | "waiting_for_user" | "approval" | "paused" => "Waiting",
        "interrupted" | "aborted" => "Interrupted",
        "cancelled" | "canceled" | "closed" => "Stopped",
        state => match turn_status {
            "failed" => "Failed",
            "interrupted" => "Interrupted",
            "cancelled" => "Stopped",
            _ if matches!(state, "running" | "in_progress" | "inProgress") => "Running",
            _ => "Pending",
        },
    }
}

/// Inserts or replaces by ID while keeping the first position, as a JavaScript `Map` does.
fn upsert<'a, T>(entries: &mut Vec<(&'a str, T)>, id: &'a str, value: T) {
    match entries.iter_mut().find(|(key, _)| *key == id) {
        Some(entry) => entry.1 = value,
        None => entries.push((id, value)),
    }
}

/// Joins journal tool calls to harness steps: by ID, else the next journal call of the same name.
fn merge<'a>(tools: &[Journal<'a>], harness: &[Native<'a>]) -> Vec<Step<'a>> {
    let mut journal = Vec::<(&str, Option<Journal<'a>>)>::new();
    for tool in tools.iter().filter(|tool| !hidden(tool.name)) {
        upsert(&mut journal, tool.id, Some(tool.clone()));
    }
    let mut native = Vec::<(&str, Native<'a>)>::new();
    for step in harness
        .iter()
        .filter(|step| !hidden(step.name) && step.id != "verification-reminder")
    {
        upsert(&mut native, step.id, step.clone());
    }
    let mut by_name = Vec::<(&str, Vec<usize>)>::new();
    for (index, (id, tool)) in journal.iter().enumerate() {
        let Some(tool) = tool else { continue };
        if native.iter().any(|(native, _)| native == id) {
            continue;
        }
        let name = journal_name(tool.name);
        match by_name.iter_mut().find(|(key, _)| *key == name) {
            Some((_, matches)) => matches.push(index),
            None => by_name.push((name, vec![index])),
        }
    }
    let mut steps = native
        .into_iter()
        .map(|(id, step)| {
            let index = journal
                .iter()
                .position(|(key, tool)| *key == id && tool.is_some())
                .or_else(|| {
                    let (_, matches) = by_name
                        .iter_mut()
                        .find(|(key, _)| *key == journal_name(step.name))?;
                    (!matches.is_empty()).then(|| matches.remove(0))
                });
            Step {
                id,
                title: step_title(step.name),
                tool: index.and_then(|index| journal[index].1.take()),
                native: Some(step),
            }
        })
        .collect::<Vec<_>>();
    steps.extend(journal.into_iter().filter_map(|(id, tool)| {
        let tool = tool?;
        Some(Step {
            id,
            title: tool
                .title
                .map_or_else(|| step_title(tool.name), str::to_owned),
            tool: Some(tool),
            native: None,
        })
    }));
    steps
}

/// The rows of a room reply's work log, in the order the reply did the work.
pub(super) fn rows(
    status: &str,
    room: Option<&Value>,
    partial: Option<(u64, Option<&str>)>,
    activity: &Activity,
) -> Vec<WorkRow> {
    // The partial answer still streaming shows as the reply body, not in the log.
    let stream = activity
        .stream
        .iter()
        .filter(|segment| {
            segment.finished == 0
                && (segment.kind == "tool"
                    || !segment.text.is_empty()
                        && partial.is_none_or(|(seq, id)| {
                            seq != segment.seq || id != Some(segment.id.as_str())
                        }))
        })
        .collect::<Vec<_>>();
    let journal = activity
        .tools
        .iter()
        .filter_map(journal)
        .collect::<Vec<_>>();
    let mut harness = stream
        .iter()
        .filter(|segment| segment.kind == "tool")
        .filter_map(|segment| {
            let id = segment.id.strip_prefix("tool-")?;
            (!journal.iter().any(|tool| tool.id == id)).then_some(Native {
                id,
                name: &segment.text,
                state: segment.state.as_deref(),
                failed: false,
            })
        })
        .collect::<Vec<_>>();
    harness.extend(activity.harness.iter().filter_map(native));
    let merged = merge(&journal, &harness);
    let mut rows = Vec::new();
    let mut shown = Vec::<&str>::new();
    let mut show = |rows: &mut Vec<WorkRow>, id: &str| {
        let Some(step) = merged.iter().find(|step| step.id == id) else {
            return;
        };
        if shown.contains(&step.id) {
            return;
        }
        shown.push(step.id);
        let failed = step.tool.as_ref().is_some_and(|tool| tool.failed)
            || step.native.as_ref().is_some_and(|native| native.failed);
        let state = if failed {
            Some("failed")
        } else {
            step.native
                .as_ref()
                .and_then(|native| native.state)
                .or_else(|| step.tool.as_ref().and_then(|tool| tool.state))
                .or(Some("completed"))
        };
        rows.push(WorkRow {
            text: step.title.clone(),
            prose: false,
            state: Some(step_state(state, status)),
        });
    };
    for segment in &stream {
        if segment.kind == "text" {
            rows.push(WorkRow {
                text: segment.text.clone(),
                prose: true,
                state: None,
            });
        } else if let Some(id) = segment.id.strip_prefix("tool-") {
            // A step without a segment of its own, such as one a long reply
            // folded away, comes just before the next step that has one.
            if let Some(at) = activity.harness.iter().position(|step| step["id"] == id) {
                for earlier in &activity.harness[..at] {
                    if let Some(earlier) = earlier["id"].as_str() {
                        show(&mut rows, earlier);
                    }
                }
            }
            show(&mut rows, id);
        }
    }
    let quiet = room.and_then(|room| room["quiet"].as_array());
    for item in quiet.into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or_default();
        let note = if item["silent"] == "not_mentioned" {
            " (not mentioned)"
        } else {
            ""
        };
        rows.push(WorkRow {
            text: format!("{name} stayed quiet{note}"),
            prose: false,
            state: None,
        });
    }
    for step in &merged {
        if step.native.is_some() {
            show(&mut rows, step.id);
        }
    }
    for step in &merged {
        if step.tool.as_ref().is_none_or(|tool| tool.leading) {
            show(&mut rows, step.id);
        }
    }
    if let Some(model) = activity
        .fallback_model
        .as_deref()
        .filter(|model| !model.is_empty())
    {
        rows.push(WorkRow {
            text: format!("Fallback model used: {model}"),
            prose: false,
            state: None,
        });
    }
    for notice in &activity.notices {
        rows.push(WorkRow {
            text: notice.clone(),
            prose: false,
            state: None,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turns and the work log rows each one shows.
    const PARITY: &str = include_str!("fixtures/work_log.json");

    #[test]
    fn rows_match_the_typescript_work_log() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> = serde_json::from_str(PARITY)?;
        assert!(!cases.is_empty());
        for case in cases {
            let input = &case["input"];
            let activity: Activity = serde_json::from_value(input["activity"].clone())?;
            let partial = input["partial"].as_object().map(|partial| {
                (
                    partial["seq"].as_u64().unwrap_or_default(),
                    partial["segment"].as_str(),
                )
            });
            let room = Some(&input["room"]).filter(|room| !room.is_null());
            let status = input["status"].as_str().ok_or("status")?;
            let actual = rows(status, room, partial, &activity);
            let expected = case["output"]
                .as_array()
                .ok_or("output")?
                .iter()
                .map(|row| WorkRow {
                    text: row["text"].as_str().unwrap_or_default().to_owned(),
                    prose: row["prose"] == true,
                    state: [
                        "Completed",
                        "Failed",
                        "Declined",
                        "Blocked by rule",
                        "Waiting",
                        "Interrupted",
                        "Stopped",
                        "Running",
                        "Pending",
                    ]
                    .into_iter()
                    .find(|state| row["state"] == *state),
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "case {input}");
        }
        Ok(())
    }

    #[test]
    fn titles_follow_tool_names() {
        assert_eq!(step_title("someCamelCaseTool"), "Some Camel Case Tool");
        assert_eq!(
            step_title("mcp__github__create_pull-request"),
            "Create pull request"
        );
        assert_eq!(tool_title("a___b"), " b");
        assert_eq!(tool_title("ßeta"), "SSeta");
        assert_eq!(tool_title(""), "");
        assert_eq!(step_title("/usr/bin/env"), "Run shell");
        assert!(hidden("Agent-Message") && hidden("verificationreminder") && !hidden("plans"));
    }
}
