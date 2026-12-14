//! What a harness call settles: before launch the model it names, its
//! instructions and the CodeGraph server; once the engine has said whether
//! it takes images, the prompt.

use super::execute::TurnContext;
use crate::data::{error, string};
use crate::harness::Result;
use crate::mcp::{codegraph, secrets::redact};
use crate::{turns, web::Failure};
use serde_json::{json, Value};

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
        redact(&instructions, secrets, false)
    };
    Ok(instructions)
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
    let codegraph = if phase != "answer" || runtime == "pi" {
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
            Some(project) => match project.prepare().await {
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
        state,
        messages,
        judging,
        ..
    } = *ctx;
    let (saved, secrets) = (&ctx.saved, &ctx.secrets);
    // A resumed session already holds the earlier turns it took part in, so
    // only the keyed messages it has not seen go again.
    let seen = match saved {
        Some(session) => super::sessions::seen(state, session)?,
        None => Default::default(),
    };
    let mut images = Vec::new();
    let prompt_messages: Vec<Value> = messages
        .iter()
        .filter(|message| {
            message["key"]
                .as_str()
                .is_none_or(|key| !seen.contains(key))
        })
        .map(|message| {
            let mut message = message.clone();
            if let Some(fields) = message.as_object_mut() {
                fields.remove("key");
                fields.remove("tools");
                // The harness receives the base (or Guide) instructions natively.
                let leading = fields.remove("instructions_bytes").and_then(|n| n.as_u64());
                if let (Some(n), Some(content)) = (leading, fields["content"].as_str()) {
                    if let Some(rest) = content.get(n as usize..) {
                        fields["content"] = json!(rest.trim_start());
                    }
                }
            }
            super::images::take(&mut message, native, &mut images);
            message
        })
        .collect();
    let mut prompt = if state.config.harness.test_mode {
        prompt_messages
            .iter()
            .map(|v| format!("<minarbot-message>{}</minarbot-message>", v))
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        prompt_messages
            .iter()
            .map(|v| {
                format!(
                    "{}: {}",
                    string(v, "role"),
                    v["content"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v["content"].to_string())
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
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
