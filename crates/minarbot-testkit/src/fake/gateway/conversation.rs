//! The conversation the fake gateway sends its model: the Minarbot messages
//! in a prompt, merged with the thread a resumed session already holds.

use serde_json::{json, Value};

/// Messages in a prompt: `role: ` blocks separated by blank lines, the form
/// in which Minarbot writes a conversation into an engine prompt.
pub(super) fn transcript(prompt: &str) -> Vec<Value> {
    let mut markers = Vec::new();
    for role in ["system", "user", "assistant", "tool"] {
        let marker = format!("{role}: ");
        if prompt.starts_with(&marker) {
            markers.push((0, marker.len(), role));
        }
        let separated = format!("\n\n{marker}");
        let mut from = 0;
        while let Some(at) = prompt[from..].find(&separated) {
            let index = from + at;
            markers.push((index, separated.len(), role));
            from = index + separated.len();
        }
    }
    markers.sort_by_key(|marker| marker.0);
    let mut calls = 0;
    markers
        .iter()
        .enumerate()
        .map(|(position, (index, length, role))| {
            let end = markers
                .get(position + 1)
                .map_or(prompt.len(), |next| next.0);
            let content = &prompt[index + length..end];
            match *role {
                "assistant" => step(content, &mut calls),
                "tool" => json!({"role": role, "content": content,
                    "tool_call_id": format!("call-{calls}")}),
                _ => json!({"role": role, "content": content}),
            }
        })
        .collect()
}

/// An assistant message, with each `Called <name> with <arguments>` line
/// Minarbot writes for an earlier tool step read back as a tool call.
fn step(content: &str, calls: &mut usize) -> Value {
    let mut text = Vec::new();
    let mut tool_calls = Vec::new();
    for line in content.lines() {
        match line
            .strip_prefix("Called ")
            .and_then(|rest| rest.split_once(" with "))
        {
            Some((name, arguments)) => {
                *calls += 1;
                tool_calls.push(json!({"id": format!("call-{calls}"), "type": "function",
                    "function": {"name": name, "arguments": arguments}}));
            }
            None => text.push(line),
        }
    }
    let text = text.join("\n");
    let mut message = json!({"role": "assistant",
        "content": if text.is_empty() { Value::Null } else { json!(text) }});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    message
}

/// The model's view of a turn whose prompt carries Minarbot messages: Codex
/// puts `additionalContext` ahead of the prompt, and a resumed thread keeps
/// its earlier turns, so the prompt adds only what the thread has not seen.
/// The leading system message is the turn's own; later ones (a summary, a
/// restart note) stay in the thread like any other input.
pub(super) fn with_context(parsed: &[Value], context: &str, saved: Option<&[Value]>) -> Vec<Value> {
    let lead = parsed.first().filter(|message| message["role"] == "system");
    let rest = &parsed[usize::from(lead.is_some())..];
    let system: Vec<&str> = [Some(context), lead.and_then(|m| m["content"].as_str())]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .collect();
    let mut messages = Vec::new();
    if !system.is_empty() {
        messages.push(json!({"role": "system", "content": system.join("\n\n")}));
    }
    let earlier = saved.unwrap_or_default();
    let skip = usize::from(earlier.first().is_some_and(|m| m["role"] == "system"));
    // Earlier turns keep their requests and answers as the plain transcript
    // they replace: settled tool steps and image bytes stay out.
    messages.extend(
        earlier[skip..]
            .iter()
            .filter(|message| {
                ["system", "user", "assistant"]
                    .contains(&message["role"].as_str().unwrap_or_default())
                    && message["tool_calls"].as_array().is_none_or(Vec::is_empty)
            })
            .map(|message| {
                let mut message = message.clone();
                if let Some(fields) = message.as_object_mut() {
                    fields.remove("final");
                }
                if let Some(parts) = message["content"].as_array() {
                    let text: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                    message["content"] = json!(text.join("\n"));
                }
                message
            }),
    );
    messages.extend(rest.iter().cloned());
    messages
}

pub(super) fn last_index(messages: &[Value], before: usize, role: &str) -> Option<usize> {
    messages[..before.min(messages.len())]
        .iter()
        .rposition(|message| message["role"] == role)
}
