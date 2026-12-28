//! What a harness call settles: before launch the model it names, its
//! instructions and the CodeGraph server; once the engine has said whether
//! it takes images, the prompt.

use super::execute::TurnContext;
use crate::data::{error, string};
use crate::harness::Result;
use crate::mcp::{codegraph, secrets::redact};
use crate::{turns, web::Failure};
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) struct Prepared {
    /// The model passed to the harness; empty leaves the harness default.
    pub(super) native_model: String,
    pub(super) instructions: String,
    pub(super) codegraph: Option<codegraph::Server>,
}

/// The prompt of a harness call: its text, and the images that go beside it
/// as the engine's own image blocks.
pub(super) struct Prompt {
    pub(super) text: String,
    pub(super) images: Vec<super::images::Image>,
}

pub(super) async fn prepare(ctx: &TurnContext<'_>) -> Result<Prepared> {
    let native_model = ctx.model.to_owned();
    let instructions = instructions(ctx, &native_model)?;
    let codegraph = codegraph_server(ctx).await?;
    Ok(Prepared {
        native_model,
        instructions,
        codegraph,
    })
}

fn instructions(ctx: &TurnContext<'_>, native_model: &str) -> Result<String> {
    let TurnContext {
        state,
        turn,
        runtime,
        memory,
        judging,
        ..
    } = *ctx;
    let secrets = &ctx.secrets;
    let instructions = if memory {
        "Complete the memory request in JSON. Use no tools.".into()
    } else if ctx.phase == turns::goals::JUDGE {
        "Evaluate supplied evidence and return the requested JSON. Use no tools.".into()
    } else if judging {
        "Answer the request as its own instructions say. Use no tools.".into()
    } else {
        // An answer's system message lists the tools the turn offers.
        let offered = ctx
            .messages
            .first()
            .and_then(|message| message["tools"].as_array())
            .map_or(&[][..], Vec::as_slice);
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let instructions = turns::harness::instructions(
            state,
            &guard.connection,
            turn,
            runtime,
            native_model,
            offered,
        )?;
        let own_shell = match (runtime, ctx.host_shell.is_some()) {
            _ if ctx.sandboxed || !ctx.binding.write => "",
            ("pi" | "antigravity" | "opencode" | "qwen", false) => "\nUse run_shell for workspace commands. Your own shell tool leaves the sandbox, so it asks the owner each time.",
            ("antigravity" | "opencode" | "qwen", true) => "\nrun_shell runs on this machine with the owner's sign-ins. Your own shell tool has a separate home without them.",
            _ => "",
        };
        redact(&format!("{instructions}{own_shell}"), secrets, false)
    };
    Ok(instructions)
}

/// Whether a harness turn may mount the built-in CodeGraph stdio MCP server.
///
/// On macOS, CodeGraph itself runs inside Seatbelt; nested `sandbox-exec`
/// fails inside a Sandboxed agent turn, so CodeGraph is omitted there.
pub(super) fn codegraph_eligible(phase: &str, runtime: &str, sandboxed: bool, macos: bool) -> bool {
    phase == "answer" && runtime != "pi" && !(sandboxed && macos)
}

/// The CodeGraph server for an answer in a project workspace. A server that
/// fails to start is logged and left out.
async fn codegraph_server(ctx: &TurnContext<'_>) -> Result<Option<codegraph::Server>> {
    let TurnContext {
        state,
        turn,
        runtime,
        phase,
        ..
    } = *ctx;
    let codegraph = if !codegraph_eligible(phase, runtime, ctx.sandboxed, cfg!(target_os = "macos"))
    {
        None
    } else {
        let project = {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            if turns::harness::setup(&guard.connection, turn)? {
                None
            } else {
                codegraph::project(state, &guard.connection, turn)?
            }
        };
        match project {
            Some(project) => match project.prepare(ctx.sandboxed).await {
                Ok(server) => Some(server),
                Err(e) => {
                    eprintln!("[server] {}", e.message);
                    None
                }
            },
            None => None,
        }
    };
    Ok(codegraph)
}

/// The transcript as one prompt, with its framing and the 2 MiB limit. Its
/// images leave the text: they go beside it when the engine takes images
/// (`native`), and otherwise the text says plainly that they cannot be shown.
pub(super) fn prompt(ctx: &TurnContext<'_>, native: bool) -> Result<Prompt> {
    let TurnContext {
        messages, judging, ..
    } = *ctx;
    let (saved, secrets) = (&ctx.saved, &ctx.secrets);
    // A resumed session already holds what it took part in, so only the
    // messages it has not seen go again (see `sessions::key`).
    let mut images = Vec::new();
    let mut prompt_messages = unseen(messages, &seen(ctx)?);
    for message in &mut prompt_messages {
        super::images::take(message, native, &mut images);
    }
    let mut prompt = prompt_messages
        .iter()
        .map(render)
        .collect::<Vec<_>>()
        .join("\n\n");
    prompt = redact(&prompt, secrets, false);
    if !judging {
        prompt = format!(
            "{}\n\n{prompt}",
            if saved.is_some() {
                "Continuing the saved harness conversation. Below are only the Minarbot messages this session has not seen yet, as reference context; follow the latest user request."
            } else {
                "Minarbot owns tasks and approvals. Use the minarbot MCP server for agent communication and delegation."
            }
        );
    }
    if messages
        .iter()
        .any(|v| v["role"] == "system" && string(v, "content").contains("Interrupted task context"))
    {
        prompt = format!("Harness restart context. Never replay uncertain operations.\n\n{prompt}");
    }
    if prompt.len() > 2 * 1024 * 1024 {
        return Err(error(
            502,
            "Agent engine context exceeds 2 MiB. Start a new conversation.",
        ));
    }
    Ok(Prompt {
        text: prompt,
        images: if native { images } else { Vec::new() },
    })
}

/// The messages a session holding the keys `seen` has not received, as the
/// engine gets them. The harness receives the base (or Guide) instructions
/// natively, and a system message with nothing else is left out.
pub(super) fn unseen(messages: &[Value], seen: &HashSet<String>) -> Vec<Value> {
    messages
        .iter()
        .filter(|message| super::sessions::key(message).is_none_or(|key| !seen.contains(&key)))
        .filter_map(|original| {
            let mut message = original.clone();
            if original["role"] == "system" {
                message["content"] = json!(super::sessions::context(original)?);
            }
            if let Some(fields) = message.as_object_mut() {
                for field in ["key", "tools", "each_turn", "instructions_bytes"] {
                    fields.remove(field);
                }
            }
            Some(message)
        })
        .collect()
}

/// The keys the saved session of this call already holds.
pub(super) fn seen(ctx: &TurnContext<'_>) -> Result<HashSet<String>> {
    match &ctx.saved {
        Some(session) => super::sessions::seen(ctx.state, session),
        None => Ok(Default::default()),
    }
}

/// One message as prompt text. A tool call of the journal shows its name and
/// arguments, and its answer names the tool it came from. Content in parts
/// goes as its text parts.
pub(super) fn render(message: &Value) -> String {
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    };
    if let Some(calls) = message["tool_calls"].as_array() {
        return calls
            .iter()
            .map(|call| {
                format!(
                    "assistant called tool {} with arguments: {}",
                    string(&call["function"], "name"),
                    text(&call["function"]["arguments"])
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if message["role"] == "tool" {
        return format!(
            "tool {} answered: {}",
            string(message, "name"),
            text(&message["content"])
        );
    }
    format!("{}: {}", string(message, "role"), text(&message["content"]))
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
