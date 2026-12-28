//! Turns that run long or end badly, the threads fake Codex keeps and the
//! conversations fake Claude keeps.
//!
//! | Keyword | Codex | Claude |
//! |---|---|---|
//! | `LONG_TASK <n>` | `n` finished shell items, then the default answer | `n` assistant messages of a text block and a `Bash` call with its result, then the default answer |
//! | `EXIT_DURING_APPROVAL` | command approval, then exit 0 after 500 ms | `PreToolUse` hook for `Bash`, then exit 0 |
//! | `CHATTER` | `thread/status/changed` every 50 ms, never finishing | `system` status every 50 ms |
//! | `BACKGROUND_TASK` | see [`background`] | same |
//! | `HOLD_DETACHED` | two logged descendants, one of them stubborn, in its own process group and orphaned; then wait | same |
//!
//! Codex keeps a rollout file per thread in its home; fake Codex records each
//! thread it starts in `fake-threads` of its working directory, under its
//! home (`CODEX_HOME`, else `~/.codex`), and leaves the home itself
//! untouched. It refuses `thread/resume` of a thread it has no record of for
//! that home the way Codex does: JSON-RPC error -32600, "no rollout found for
//! thread id <id>". A record that holds `archived` stands for a thread the
//! owner archived, refused with Codex's -32600 "session <id> is archived".
//!
//! Claude Code stores a conversation under its config folder
//! (`CLAUDE_CONFIG_DIR`, else `~/.claude`) by the working folder, once it
//! takes a message while signed in. Fake Claude keeps an empty file there,
//! and a `--resume` of a conversation without one fails before `initialize`
//! is answered, with Claude Code's `error_during_execution` result.

mod background;

use super::{cwd, later, log, spawn_idle_child, uuid, Mode, Shared, LOG};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};

/// Codex may notify about a command before acknowledging turn/start.
pub(super) fn start_codex(peer: &Shared, id: &Value, text: &str) {
    if text.contains("BACKGROUND_TASK EARLY_START") {
        background::start_command(peer);
    }
    peer.send(json!({"id": id, "result": {"turn": {"id": "fake-turn", "status": "inProgress"}}}));
    peer.notify("turn/started", turn("inProgress"));
}

/// Scripts a turn that runs long or ends badly. Returns whether `text` asked
/// for one.
pub(super) fn run(peer: &Shared, text: &str) -> bool {
    if let Some(steps) = long_task(text) {
        for step in 0..steps {
            match peer.mode {
                Mode::Codex => peer.notify(
                    "item/completed",
                    json!({"item": command_item(&format!("long-{step}"), &format!("echo {step}"),
                        "completed", Some((&format!("{step}\n"), 0)))}),
                ),
                Mode::Claude => {
                    let tool = format!("long-{step}");
                    peer.send(json!({
                        "type": "assistant", "uuid": uuid(), "session_id": peer.session(),
                        "parent_tool_use_id": null,
                        "message": {"id": format!("long-message-{step}"), "role": "assistant",
                            "type": "message", "model": "fake", "stop_reason": "tool_use",
                            "content": [{"type": "text", "text": format!("Step {step}.")},
                                {"type": "tool_use", "id": tool, "name": "Bash",
                                 "input": {"command": format!("echo {step}")}}]},
                    }));
                    peer.send(json!({
                        "type": "user", "uuid": uuid(), "session_id": peer.session(),
                        "parent_tool_use_id": null,
                        "message": {"role": "user", "content": [{"type": "tool_result",
                            "tool_use_id": tool, "content": format!("{step}")}]},
                    }));
                }
            }
        }
        peer.finish(true);
        return true;
    }
    if text.contains("BACKGROUND_TASK") {
        background::run(peer, text);
        return true;
    }
    if text.contains("EXIT_DURING_APPROVAL") {
        approval(peer);
        later(peer, Duration::from_millis(500), |_| std::process::exit(0));
        return true;
    }
    if text.contains("CHATTER") {
        let peer = peer.clone();
        super::super::spawn(async move {
            loop {
                match peer.mode {
                    Mode::Codex => peer.notify(
                        "thread/status/changed",
                        json!({"status": {"type": "active", "activeFlags": []}}),
                    ),
                    Mode::Claude => peer.send(json!({"type": "system", "subtype": "status",
                        "status": null, "session_id": peer.session(), "uuid": uuid()})),
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        return true;
    }
    if text.contains("HOLD_DETACHED") {
        for pid in [spawn_idle_child(false, false), super::super::spawn_orphan()] {
            log(LOG, &json!({"type": "descendant", "pid": pid.unwrap_or(0)}));
        }
        return true;
    }
    if peer.mode == Mode::Claude && text.contains("Create a deliverable.") {
        claude_deliverable_stop(peer);
        return true;
    }
    if text.contains("OUTSIDE_READ") {
        outside_read(peer);
        return true;
    }
    if peer.mode == Mode::Claude && text.contains("HOST_BASH_NETWORK") {
        claude_host_bash_network(peer);
        return true;
    }
    false
}

fn outside_read(peer: &Shared) {
    let session = peer.session();
    match peer.mode {
        Mode::Codex => {
            peer.notify(
                "item/started",
                json!({"item": command_item("shell", "cat /outside/note.txt", "inProgress", None)}),
            );
            later(peer, Duration::from_millis(50), |peer| peer.finish(true));
        }
        Mode::Claude => {
            peer.with(|state| state.approval_id = "approval-native".into());
            let callback = peer.with(|state| state.callback.clone());
            peer.send(json!({
                "type": "control_request", "request_id": "approval-native",
                "request": {"subtype": "hook_callback", "callback_id": callback, "input": {
                    "session_id": session, "transcript_path": "", "cwd": cwd(),
                    "hook_event_name": "PreToolUse", "tool_name": "Read",
                    "tool_input": {"file_path": "/outside/note.txt"},
                    "tool_use_id": "shell",
                }},
            }));
        }
    }
}

fn claude_host_bash_network(peer: &Shared) {
    peer.with(|state| state.approval_id = "approval-native".into());
    let session = peer.session();
    let callback = peer.with(|state| state.callback.clone());
    peer.send(json!({
        "type": "control_request", "request_id": "approval-native",
        "request": {"subtype": "hook_callback", "callback_id": callback, "input": {
            "session_id": session, "transcript_path": "", "cwd": cwd(),
            "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": "curl -s https://example.invalid/"},
            "tool_use_id": "shell",
        }},
    }));
}

fn claude_deliverable_stop(peer: &Shared) {
    let session = peer.session();
    peer.send(json!({
        "type": "assistant", "uuid": uuid(), "session_id": session,
        "parent_tool_use_id": null,
        "message": {"id": "deliver-edit", "role": "assistant", "type": "message",
            "content": [{"type": "tool_use", "id": "deliver-edit", "name": "Write",
                "input": {"file_path": "deliverable.txt", "content": "draft"}}],
            "model": "fake", "stop_reason": "tool_use", "stop_sequence": null,
            "usage": {"input_tokens": 11, "output_tokens": 7}},
    }));
    peer.send(json!({
        "type": "user", "uuid": uuid(), "session_id": session,
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": [{"type": "tool_result",
            "tool_use_id": "deliver-edit", "content": "File saved.", "is_error": false}]},
    }));
    peer.send(json!({
        "type": "assistant", "uuid": uuid(), "session_id": session,
        "parent_tool_use_id": null,
        "message": {"id": "deliver-draft", "role": "assistant", "type": "message",
            "content": [{"type": "text", "text": "Draft answer before check."}],
            "model": "fake", "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 11, "output_tokens": 7}},
    }));
    let callback = peer.with(|state| state.stop_callback.clone());
    peer.send(json!({
        "type": "control_request", "request_id": "sv-stop",
        "request": {"subtype": "hook_callback", "callback_id": callback, "input": {
            "session_id": session, "transcript_path": "", "cwd": cwd(),
            "hook_event_name": "Stop", "stop_hook_active": false,
            "last_assistant_message": "Draft answer before check.",
        }},
    }));
}

/// Asks the owner to approve a shell command.
fn approval(peer: &Shared) {
    peer.with(|state| state.approval_id = "approval-native".into());
    let session = peer.session();
    match peer.mode {
        Mode::Codex => peer.send(json!({"id": "approval-native",
            "method": "item/commandExecution/requestApproval",
            "params": {"threadId": session, "turnId": "fake-turn", "itemId": "shell",
                "command": "echo hello", "reason": "Run command outside sandbox?", "cwd": cwd()}})),
        Mode::Claude => {
            let callback = peer.with(|state| state.callback.clone());
            peer.send(json!({
                "type": "control_request", "request_id": "approval-native",
                "request": {"subtype": "hook_callback", "callback_id": callback, "input": {
                    "session_id": session, "transcript_path": "", "cwd": cwd(),
                    "hook_event_name": "PreToolUse", "tool_name": "Bash",
                    "tool_input": {"dangerouslyDisableSandbox": true, "command": "echo hello"},
                    "tool_use_id": "shell",
                }},
            }));
        }
    }
}

/// The folder that records the threads fake Codex started with its home.
fn threads() -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    home.hash(&mut hasher);
    Some(
        PathBuf::from(cwd())
            .join("fake-threads")
            .join(format!("{:016x}", hasher.finish())),
    )
}

/// Whether `id` can name a record file.
fn plain(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Records the thread `id` as one started with this Codex home.
pub(super) fn remember(id: &str) {
    if let Some(folder) = threads().filter(|_| plain(id)) {
        let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(id), ""));
    }
}

/// The number of steps a `LONG_TASK <n>` turn takes.
fn long_task(text: &str) -> Option<usize> {
    let (_, rest) = text.split_once("LONG_TASK ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Codex's error for a `thread/resume` of a thread it has no record of, or
/// of one the owner archived.
pub(super) fn resume_refused(method: Option<&str>, params: &Value) -> Option<Value> {
    if method != Some("thread/resume") {
        return None;
    }
    let id = params["threadId"].as_str()?;
    let record = threads()
        .filter(|_| plain(id))
        .and_then(|folder| std::fs::read_to_string(folder.join(id)).ok());
    match record.as_deref() {
        None => {
            Some(json!({"code": -32600, "message": format!("no rollout found for thread id {id}")}))
        }
        Some("archived") => Some(json!({"code": -32600, "message": format!(
            "session {id} is archived. Run `codex unarchive {id}` to unarchive it first."
        )})),
        Some(_) => None,
    }
}

/// What Codex finishes when it edits a file. An `unchecked` edit comes after
/// the turn's command, which then is no check of it.
pub(super) fn edit_items(unchecked: bool) -> Vec<Value> {
    let edit = json!({"id": "edit", "type": "fileChange", "status": "completed"});
    if unchecked {
        vec![shell_item(false, true), edit]
    } else {
        vec![edit]
    }
}

/// A Codex `commandExecution` item with the fields Codex always writes; `ran`
/// is the output and exit code of a command that ran.
pub(super) fn command_item(
    id: &str,
    command: &str,
    status: &str,
    ran: Option<(&str, i64)>,
) -> Value {
    json!({
        "type": "commandExecution", "id": id, "command": command, "cwd": cwd(),
        "status": status, "aggregatedOutput": ran.map(|(output, _)| output),
        "exitCode": ran.map(|(_, code)| code),
    })
}

/// The shell item a default fake Codex turn finishes with.
pub(super) fn shell_item(checked: bool, allowed: bool) -> Value {
    let (command, output) = if checked {
        ("node --test fixture.test.mjs", "Native check passed.")
    } else {
        ("echo hello", "hello\n")
    };
    // A declined command never ran: Codex writes no output or exit code for it.
    let status = if allowed { "completed" } else { "declined" };
    command_item("shell", command, status, allowed.then_some((output, 0)))
}

/// Codex names the turn on each item and usage update.
pub(super) fn names_turn(method: &str) -> bool {
    method.starts_with("item/") || method == "thread/tokenUsage/updated"
}

/// The params of `turn/started` and `turn/completed`.
pub(super) fn turn(status: &str) -> Value {
    json!({"turn": {"id": "fake-turn", "status": status, "error": null}})
}

/// Where Claude Code stores a conversation: under its config folder, by the
/// working folder it ran in. A `--resume` of one it never stored fails.
pub(super) fn stored_session(session: &str) -> Option<PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude")))?;
    let project: String = cwd()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(
        config
            .join("projects")
            .join(project)
            .join(format!("{session}.jsonl")),
    )
}

/// Claude Code stores a conversation once it takes a message, unless it is
/// signed out.
pub(super) fn store_session(session: &str, prompt: &str) {
    let Some(path) = stored_session(session).filter(|_| !prompt.contains("CLAUDE_SIGNED_OUT"))
    else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, "");
}
