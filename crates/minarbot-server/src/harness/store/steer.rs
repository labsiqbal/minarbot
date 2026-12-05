//! Steering a running harness turn: a message the owner sends into the
//! running reply reaches the agent before its next step, instead of
//! stopping it. Codex takes it with `turn/steer`; Claude Code reads it from
//! stdin and reports when it starts on it. The message counts as delivered
//! only once the harness takes it. Until then it stays queued, so a turn
//! that ends first runs it as the next message.

use super::execute::{Stream, TurnContext};
use crate::data::{all, string};
use crate::harness::{process::Process, Result};
use crate::web::Failure;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// How long a finished Claude reply waits for Claude to start on a message
/// sent just before it finished.
const LATE: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Steering {
    /// Messages sent to the harness and not yet taken, by the key the
    /// harness answers with: a JSON-RPC ID for Codex, the message's UUID
    /// for Claude.
    pending: HashMap<String, String>,
    /// Every message sent in this call, so none is sent twice.
    sent: HashSet<String>,
    /// When a Claude reply finished while messages were still pending.
    pub(super) late: Option<Instant>,
    /// The running Codex turn, which a steer must name.
    pub(super) codex_turn: String,
}

impl Steering {
    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether a finished reply has waited long enough for a late message.
    pub(super) fn gave_up(&self) -> bool {
        self.late.is_some_and(|since| since.elapsed() > LATE)
    }
}

/// Runtimes that take a message into a running turn.
pub fn steers(runtime: &str) -> bool {
    matches!(runtime, "codex" | "claude")
}

/// Sends the messages waiting to steer this turn.
pub(super) async fn deliver(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
) -> Result<()> {
    if !steers(ctx.runtime) || ctx.judging || ctx.memory {
        return Ok(());
    }
    if ctx.runtime == "codex" && stream.steering.codex_turn.is_empty() {
        return Ok(());
    }
    let waiting = {
        let guard = ctx.state.database.lock().map_err(|_| Failure::storage())?;
        all(&guard.connection,"SELECT id,text FROM turns WHERE dispatch_mode='steer' AND dispatch_target=? AND status='queued' ORDER BY seq",[string(ctx.turn, "id")])?
    };
    for message in waiting {
        let id = string(&message, "id").to_owned();
        if !stream.steering.sent.insert(id.clone()) {
            continue;
        }
        let text = string(&message, "text");
        let key = if ctx.runtime == "codex" {
            stream.seq += 1;
            process
                .send(
                    json!({"jsonrpc":"2.0","id":stream.seq,"method":"turn/steer","params":{
                    "threadId":stream.session,"expectedTurnId":stream.steering.codex_turn,
                    "clientUserMessageId":id,"input":[{"type":"text","text":text}]}}),
                )
                .await?;
            stream.seq.to_string()
        } else {
            process
                .send(json!({"type":"user","uuid":id,"message":{"role":"user","content":text}}))
                .await?;
            id.clone()
        };
        stream.steering.pending.insert(key, id);
    }
    Ok(())
}

/// The harness took the message sent under `key`, or refused it. A taken
/// message is done; a refused one stays queued for after this turn.
pub(super) fn answered(
    ctx: &TurnContext<'_>,
    stream: &mut Stream,
    key: &str,
    taken: bool,
) -> Result<()> {
    let Some(id) = stream.steering.pending.remove(key) else {
        return Ok(());
    };
    if taken {
        let guard = ctx.state.database.lock().map_err(|_| Failure::storage())?;
        guard.connection.execute("UPDATE turns SET status='done',dispatch_label='Delivered while turn was running',revision=revision+1 WHERE id=? AND status='queued' AND dispatch_mode='steer'",[id])?;
    }
    if stream.steering.pending.is_empty() {
        stream.steering.late = None;
    }
    Ok(())
}

/// A Codex response: only steers are sent without waiting for one.
pub(super) fn codex_response(
    ctx: &TurnContext<'_>,
    stream: &mut Stream,
    value: &Value,
) -> Result<()> {
    let key = match &value["id"] {
        Value::Number(id) => id.to_string(),
        Value::String(id) => id.clone(),
        _ => return Ok(()),
    };
    answered(ctx, stream, &key, value.get("error").is_none())
}
