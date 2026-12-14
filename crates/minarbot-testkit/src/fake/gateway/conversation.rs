//! The conversation the fake gateway sends its model: the Minarbot messages
//! in a prompt, merged with the thread a resumed session already holds.

use serde_json::{json, Value};

/// What leads a message in a prompt.
enum Lead<'a> {
    /// `<role>: `.
    Role(&'a str),
    /// `assistant called tool <name> with arguments: `.
    Call(&'a str),
    /// `tool <name> answered: `.
    Answer(&'a str),
}

const CALL: &str = "assistant called tool ";
const ARGUMENTS: &str = " with arguments: ";
const ANSWERED: &str = " answered: ";

/// The lead `text` starts with, and its length.
fn lead(text: &str) -> Option<(usize, Lead<'_>)> {
    for role in ["system", "user", "assistant"] {
        if text
            .strip_prefix(role)
            .is_some_and(|rest| rest.starts_with(": "))
        {
            return Some((role.len() + 2, Lead::Role(role)));
        }
    }
    let named = |rest: &'_ str, end: &str| {
        let name = rest.split_once(end)?.0;
        (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name.len())
    };
    if let Some(rest) = text.strip_prefix(CALL) {
        let name = named(rest, ARGUMENTS)?;
        return Some((
            CALL.len() + name + ARGUMENTS.len(),
            Lead::Call(&rest[..name]),
        ));
    }
    let rest = text.strip_prefix("tool ")?;
    let name = named(rest, ANSWERED)?;
    Some((
        "tool ".len() + name + ANSWERED.len(),
        Lead::Answer(&rest[..name]),
    ))
}

/// Messages in a prompt: blocks separated by blank lines, the form in which
/// Minarbot writes a conversation into an engine prompt. A block is led by
/// `<role>: `, or for an earlier tool step by
/// `assistant called tool <name> with arguments: <arguments>` (one line per
/// call) and `tool <name> answered: <answer>`.
pub(super) fn transcript(prompt: &str) -> Vec<Value> {
    // Every place after a blank line, so a message that ends in a line
    // break still ends where the next one starts.
    let after_blank = prompt
        .as_bytes()
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair == b"\n\n")
        .map(|(at, _)| at + 2);
    let starts = std::iter::once(0).chain(after_blank);
    let blocks: Vec<(usize, usize, Lead<'_>)> = starts
        .filter_map(|at| lead(&prompt[at..]).map(|(length, lead)| (at, length, lead)))
        .collect();
    // Each call's name, in order: a call's id is its place, and an answer
    // goes to the latest call of its tool.
    let mut called: Vec<&str> = Vec::new();
    blocks
        .iter()
        .enumerate()
        .map(|(position, (at, length, lead))| {
            let end = blocks
                .get(position + 1)
                .map_or(prompt.len(), |next| next.0 - 2);
            let content = &prompt[at + length..end];
            match lead {
                Lead::Role(role) => json!({"role": role, "content": content}),
                Lead::Call(name) => {
                    let next = format!("\n{CALL}");
                    let mut lines = content.split(next.as_str());
                    let first = (*name, lines.next().unwrap_or_default());
                    let further = lines.filter_map(|line| line.split_once(ARGUMENTS));
                    let tool_calls: Vec<Value> = std::iter::once(first)
                        .chain(further)
                        .map(|(name, arguments)| {
                            called.push(name);
                            json!({"id": format!("call-{}", called.len()), "type": "function",
                                "function": {"name": name, "arguments": arguments}})
                        })
                        .collect();
                    json!({"role": "assistant", "content": null, "tool_calls": tool_calls})
                }
                Lead::Answer(name) => {
                    let call = called
                        .iter()
                        .rposition(|called| called == name)
                        .map_or(called.len(), |index| index + 1);
                    json!({"role": "tool", "name": name, "content": content,
                        "tool_call_id": format!("call-{call}")})
                }
            }
        })
        .collect()
}

/// The model's view of a turn whose prompt carries Minarbot messages: Codex
/// puts `additionalContext` ahead of the prompt, and a resumed thread keeps
/// its earlier turns, so the prompt adds only what the thread has not seen.
/// The leading system message of a new thread is the turn's own; later ones
/// (a summary, a restart note) stay in the thread like any other input. A
/// resumed thread keeps the context it already holds, and what the prompt
/// adds follows the thread.
pub(super) fn with_context(parsed: &[Value], context: &str, saved: Option<&[Value]>) -> Vec<Value> {
    let held = saved
        .and_then(<[Value]>::first)
        .filter(|message| message["role"] == "system")
        .and_then(|message| message["content"].as_str())
        .map(|held| {
            held.strip_prefix(context)
                .map_or(held, |rest| rest.trim_start_matches('\n'))
        });
    let lead = parsed
        .first()
        .filter(|message| held.is_none() && message["role"] == "system");
    let rest = &parsed[usize::from(lead.is_some())..];
    let system: Vec<&str> = [
        Some(context),
        lead.and_then(|m| m["content"].as_str()).or(held),
    ]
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

#[cfg(test)]
mod tests {
    use super::transcript;
    use serde_json::json;

    #[test]
    fn a_prompt_reads_as_its_messages_and_tool_steps() {
        let prompt = "Continuing.\n\nsystem: Recalled memory:\n\"north\"\n\n\n\
                      assistant called tool shell with arguments: {\"command\":\"ls\"}\n\
                      assistant called tool read with arguments: {}\n\n\
                      tool shell answered: a\n\nb\n\nuser: tool chest answered: no\n\nuser: Go";
        assert_eq!(
            json!(transcript(prompt)),
            json!([
                {"role": "system", "content": "Recalled memory:\n\"north\"\n"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call-1", "type": "function",
                     "function": {"name": "shell", "arguments": "{\"command\":\"ls\"}"}},
                    {"id": "call-2", "type": "function",
                     "function": {"name": "read", "arguments": "{}"}},
                ]},
                {"role": "tool", "name": "shell", "content": "a\n\nb", "tool_call_id": "call-1"},
                {"role": "user", "content": "tool chest answered: no"},
                {"role": "user", "content": "Go"},
            ])
        );
        assert!(transcript("Reflect tags").is_empty());
    }
}
