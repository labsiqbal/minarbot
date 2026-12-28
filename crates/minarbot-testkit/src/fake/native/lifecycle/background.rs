//! `BACKGROUND_TASK`: a reply that leaves a shell command running.
//!
//! The reply ends with "Waiting for the build." while the command runs. Once
//! `stream-release` exists the command ends, with exit code 2 when the
//! prompt also holds `FAILS`. Claude Code then lists no more tasks and starts
//! one more reply by itself; Codex only completes the command's item. With
//! `ENDLESS` the command is a logged descendant that never ends.

use super::super::{later, log, released, result_message, spawn_idle_child, uuid};
use super::{command_item, turn, Mode, Shared, LOG};
use serde_json::{json, Value};
use std::time::Duration;

const COMMAND: &str = "make build";
const RUN: &str = "run-build";

pub(super) fn start_command(peer: &Shared) {
    peer.notify(
        "item/started",
        json!({"item": command_item("build", COMMAND, "inProgress", None)}),
    );
}

pub(super) fn run(peer: &Shared, text: &str) {
    match peer.mode {
        Mode::Codex => {
            if !text.contains("BACKGROUND_TASK EARLY_START") {
                start_command(peer);
            }
            peer.delta("Waiting for the build.");
            peer.notify("turn/completed", turn("completed"));
        }
        Mode::Claude => {
            assistant(
                peer,
                "build-call",
                json!({"type": "tool_use", "id": "build", "name": "Bash",
                    "input": {"command": COMMAND, "description": COMMAND,
                        "run_in_background": true}}),
            );
            tasks(
                peer,
                &[json!({"task_id": "task-build", "run_id": RUN,
                "task_type": "local_bash", "description": COMMAND, "start_time": 1})],
            );
            peer.send(
                json!({"type": "user", "uuid": uuid(), "session_id": peer.session(),
                "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "build", "is_error": false,
                     "content": "Command running in background with ID: task-build."}]}}),
            );
            say(peer, "waiting", "Waiting for the build.");
            peer.send(result_message(&peer.session(), "Waiting.", 11, 7));
        }
    }
    if text.contains("ENDLESS") {
        let pid = spawn_idle_child(false, false).unwrap_or(0);
        log(LOG, &json!({"type": "descendant", "pid": pid}));
        return;
    }
    let failed = text.contains("FAILS");
    let peer = peer.clone();
    super::super::super::spawn(async move {
        released().await;
        ended(&peer, failed);
    });
}

fn ended(peer: &Shared, failed: bool) {
    let (code, said) = if failed {
        (2, "Build failed.")
    } else {
        (0, "Build passed.")
    };
    let status = if failed { "failed" } else { "completed" };
    if peer.mode == Mode::Codex {
        let output = format!("{said}\n");
        peer.notify(
            "item/completed",
            json!({"item": command_item("build", COMMAND, status, Some((&output, code)))}),
        );
        return;
    }
    peer.send(
        json!({"type": "system", "subtype": "task_notification", "task_id": "task-build",
        "run_id": RUN, "tool_use_id": "build", "status": status, "output_file": "",
        "summary": format!("Background command ended with exit code {code}"),
        "duration_ms": 5, "session_id": peer.session(), "uuid": uuid()}),
    );
    tasks(peer, &[]);
    // The list is empty before the reply about the task starts.
    later(peer, Duration::from_millis(200), move |peer| {
        peer.send(
            json!({"type": "system", "subtype": "init", "session_id": peer.session(),
            "uuid": uuid(), "tools": [], "mcp_servers": [], "model": "fake"}),
        );
        say(peer, "report", said);
        let mut result = result_message(&peer.session(), said, 11, 7);
        result["origin"] =
            json!({"kind": "task-notification", "producer": "session-task", "runId": RUN});
        peer.send(result);
    });
}

fn tasks(peer: &Shared, tasks: &[Value]) {
    peer.send(
        json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks,
        "session_id": peer.session(), "uuid": uuid()}),
    );
}

fn say(peer: &Shared, id: &str, text: &str) {
    assistant(peer, id, json!({"type": "text", "text": text}));
}

fn assistant(peer: &Shared, id: &str, block: Value) {
    peer.send(
        json!({"type": "assistant", "uuid": uuid(), "session_id": peer.session(),
        "parent_tool_use_id": null,
        "message": {"id": id, "role": "assistant", "type": "message", "model": "fake",
            "content": [block], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 11, "output_tokens": 7}}}),
    );
}
