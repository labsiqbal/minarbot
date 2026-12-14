//! Engines that end badly, and the threads fake Codex keeps.
//!
//! | Keyword | Codex | Claude |
//! |---|---|---|
//! | `EXIT_DURING_APPROVAL` | command approval, then exit 0 after 500 ms | `PreToolUse` hook for `Bash`, then exit 0 |
//! | `CHATTER` | `thread/status/changed` every 50 ms, never finishing | `system` status every 50 ms |
//! | `HOLD_DETACHED` | two logged descendants, one of them stubborn, in its own process group and orphaned; then wait | same |
//!
//! Codex keeps a rollout file per thread in its home; fake Codex records each
//! thread it starts in `fake-threads` of its working directory, under its
//! home (`CODEX_HOME`, else `~/.codex`), and leaves the home itself
//! untouched. It refuses `thread/resume` of a thread it has no record of for
//! that home the way Codex does: JSON-RPC error -32600, "no rollout found for
//! thread id <id>".

use super::{cwd, later, log, spawn_idle_child, uuid, Mode, Shared, LOG};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};

/// Scripts a turn that ends badly. Returns whether `text` asked for one.
pub(super) fn run(peer: &Shared, text: &str) -> bool {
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
    false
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

/// Codex's error for a `thread/resume` of a thread it has no record of.
pub(super) fn resume_refused(method: Option<&str>, params: &Value) -> Option<Value> {
    let id = params["threadId"].as_str()?;
    let known = threads().is_some_and(|folder| plain(id) && folder.join(id).exists());
    (method == Some("thread/resume") && !known)
        .then(|| json!({"code": -32600, "message": format!("no rollout found for thread id {id}")}))
}
