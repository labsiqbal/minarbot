//! Steering a running fake turn, shared by the Codex, Claude Code and
//! gateway peers. Codex takes `turn/steer` while a turn runs and refuses it
//! once the turn completed. Claude Code reads a stdin message with a `uuid`
//! into the running reply and reports `command_lifecycle` `started` for it;
//! a message it reads after the reply finished starts the next reply.
//!
//! A prompt containing `STEER_LATE` keeps its turn from taking messages, as
//! if each arrived just after the turn finished.

use super::{log, Out};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};

#[derive(Default)]
struct Turn {
    open: bool,
    late: bool,
    /// Messages the running turn took and has not read yet (gateway).
    unread: Vec<String>,
}

static TURN: Mutex<Turn> = Mutex::new(Turn {
    open: false,
    late: false,
    unread: Vec::new(),
});

fn turn<T>(change: impl FnOnce(&mut Turn) -> T) -> T {
    change(&mut TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// A turn started on `prompt`.
pub fn open(prompt: &str) {
    turn(|turn| {
        *turn = Turn {
            open: true,
            late: prompt.contains("STEER_LATE"),
            unread: Vec::new(),
        }
    });
}

/// The peer sent `value`; a completed turn or a Claude result ends the turn.
pub fn sent(value: &Value) {
    if value["method"] == "turn/completed" || value["type"] == "result" {
        turn(|turn| turn.open = false);
    }
}

/// The turn stopped without finishing.
pub fn close() {
    turn(|turn| *turn = Turn::default());
}

/// After the answer `content`: whether the turn took messages it has not
/// read, which it answers next; otherwise it ends here.
pub fn more(messages: &mut Vec<Value>, content: &str) -> bool {
    turn(|turn| {
        turn.open = !turn.unread.is_empty();
        if turn.open {
            messages.push(json!({"role": "assistant", "content": content}));
        }
        turn.open
    })
}

/// Messages the turn took since it last read them, as user messages.
pub fn take() -> Vec<Value> {
    turn(|turn| std::mem::take(&mut turn.unread))
        .into_iter()
        .map(|text| json!({"role": "user", "content": text}))
        .collect()
}

/// Codex `turn/steer`, logged to `file`.
pub fn codex(out: &Out, file: &str, id: &Value, params: &Value) {
    let text = params["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let taken = turn(|turn| {
        let taken = turn.open && !turn.late && params["expectedTurnId"] == "fake-turn";
        if taken {
            turn.unread.push(text.clone());
        }
        taken
    });
    log(file, &json!({"steer": text, "taken": taken}));
    out.send(&if taken {
        json!({"id": id, "result": {"turnId": "fake-turn"}})
    } else {
        json!({"id": id, "error": {"code": -32600, "message": "no active turn to steer"}})
    });
}

/// A Claude Code stdin message `value` with `text`, logged to `file`. A
/// prompt is answered at once with `reply`. The running reply takes a steer;
/// otherwise `reply` answers it once no turn runs.
pub fn claude(
    out: &Out,
    file: &str,
    value: &Value,
    text: String,
    reply: impl FnOnce() + Send + 'static,
) {
    let Some(uuid) = value["uuid"].as_str().map(str::to_owned) else {
        return reply();
    };
    let taken = turn(|turn| turn.open && !turn.late);
    log(file, &json!({"steer": text, "taken": taken}));
    if taken {
        return started(out, &uuid);
    }
    let out = out.clone();
    super::spawn(async move {
        while turn(|turn| turn.open) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        started(&out, &uuid);
        reply();
    });
}

/// Claude Code starts on the message sent as `uuid`.
pub fn started(out: &Out, uuid: &str) {
    out.send(&json!({"type": "command_lifecycle", "command_uuid": uuid, "state": "started"}));
}
