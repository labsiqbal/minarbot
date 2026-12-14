//! Asynchronous subagent execution, cancellation, and lifecycle cleanup.

use super::{report, store, worktree};
use crate::data::{all, error, iso, one, string, transaction};
use crate::web::Failure;
use crate::AppState;
use rusqlite::params;
use serde_json::json;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Failure>;

const MAX_AUTO_SUMMARY_CHARS: usize = 1200;

/// Launch parameters for executing a single swarm subagent turn (initial or
/// peer-wakeup follow-up).
pub(crate) struct WorkerLaunch {
    pub(crate) swarm_id: String,
    pub(crate) worker_name: String,
    pub(crate) worker_turn: String,
    pub(crate) depth: i64,
    pub(crate) max_parallel: usize,
    pub(crate) workspace_root: String,
    pub(crate) worktree_path: String,
    pub(crate) trigger_sender: Option<String>,
    pub(crate) start_post_seq: i64,
}

/// Spawns an async task to execute a single swarm subagent worker turn,
/// bounded by the swarm's per-depth `max_parallel` Semaphore.
pub(crate) fn spawn_worker(state: AppState, launch: WorkerLaunch) {
    let WorkerLaunch {
        swarm_id,
        worker_name,
        worker_turn,
        depth,
        max_parallel,
        workspace_root,
        worktree_path,
        trigger_sender,
        start_post_seq,
    } = launch;
    let semaphore = state.turns.swarm.semaphore(&swarm_id, depth, max_parallel);
    let mut cancel_rx = state.turns.swarm.register_worker(&worker_turn);

    crate::supervisor::spawn("subagent", async move {
        let _permit = tokio::select! {
            permit = semaphore.acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => {
                    state.turns.swarm.unregister_worker(&worker_turn);
                    return;
                }
            },
            _ = cancel_rx.changed() => {
                state.turns.swarm.unregister_worker(&worker_turn);
                finalize_cancelled(&state, &swarm_id, &worker_name, &worker_turn);
                cleanup_worktree_async(workspace_root, worktree_path, false);
                return;
            }
        };

        // Ensure the worker wasn't stopped or superseded while waiting for a permit.
        let still_working = {
            state
                .database
                .lock()
                .ok()
                .and_then(|guard| {
                    one(
                        &guard.connection,
                        "SELECT state,worker_turn FROM swarm_workers WHERE swarm_id=? AND name=?",
                        [swarm_id.as_str(), worker_name.as_str()],
                    )
                    .ok()
                    .flatten()
                })
                .is_some_and(|row| row["state"] == "working" && row["worker_turn"] == worker_turn)
        };
        if !still_working {
            state.turns.swarm.unregister_worker(&worker_turn);
            return;
        }

        if let Ok(guard) = state.database.lock() {
            let now_iso = iso(&guard.connection, state.config.now()).ok();
            let _ = guard.connection.execute(
                "UPDATE turns SET status='running',started_at=coalesce(started_at,?) WHERE id=? AND status='queued'",
                params![now_iso, worker_turn],
            );
        }

        let exec_result = tokio::select! {
            result = crate::turns::guarded(crate::turns::execution::run(&state, &worker_turn)) => result,
            _ = cancel_rx.changed() => Err(error(409, "Subagent stopped.")),
        };
        crate::harness::settle_process(&state, &worker_turn).await;
        state.turns.swarm.unregister_worker(&worker_turn);

        let now = state.config.now();
        let ws_opt = (!workspace_root.is_empty()).then_some(workspace_root.as_str());
        if let Ok(guard) = state.database.lock() {
            let db = &guard.connection;
            let worker_row = one(
                db,
                "SELECT state,worker_turn,spawned_by,files_json,last_post_seq
                 FROM swarm_workers WHERE swarm_id=? AND name=?",
                [swarm_id.as_str(), worker_name.as_str()],
            )
            .ok()
            .flatten();
            let Some(row) = worker_row else {
                state.turns.swarm.notify(&swarm_id);
                cleanup_worktree_async(workspace_root, worktree_path, false);
                return;
            };
            if row["worker_turn"] != worker_turn {
                state.turns.swarm.notify(&swarm_id);
                return;
            }
            let current_state = string(&row, "state").to_owned();
            let spawned_by = row["spawned_by"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(store::COORDINATOR)
                .to_owned();
            let reply_target = trigger_sender
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&spawned_by)
                .to_owned();
            let existing_files: Vec<String> =
                serde_json::from_str(string(&row, "files_json")).unwrap_or_default();
            let last_post_seq = row["last_post_seq"].as_i64().unwrap_or(0);

            let stop_note = exec_result
                .is_err()
                .then(|| stop_note(state.turns.stopping(), db, &worker_turn))
                .flatten();
            if current_state == "stopped" {
                let _ = db.execute(
                    "UPDATE turns SET status='cancelled',stopped_at=coalesce(stopped_at,?) WHERE id=? AND status IN('queued','running')",
                    params![iso(db, now).ok(), worker_turn],
                );
                let _ = db.execute(
                    "UPDATE provider_calls SET status='cancelled',finished=? WHERE turn=? AND status='pending'",
                    params![iso(db, now).ok(), worker_turn],
                );
            } else if let Some(note) = stop_note {
                let _ = db.execute(
                    "UPDATE swarm_workers SET state='stopped',error=?,updated_at=? WHERE swarm_id=? AND name=? AND state='working'",
                    params![note, now, swarm_id, worker_name],
                );
                let text = format!("@{reply_target} [stopped] {note}");
                let _ =
                    store::append_event(db, &swarm_id, &worker_name, "stopped", &text, &[], now);
            } else {
                match exec_result {
                    Ok(()) => {
                        let reply = one(
                            db,
                            "SELECT coalesce(reply,'') AS reply FROM turns WHERE id=?",
                            [worker_turn.as_str()],
                        )
                        .ok()
                        .flatten()
                        .map(|r| string(&r, "reply").to_owned())
                        .unwrap_or_default();
                        let new_files = crate::data::history::swarm::collect_delivery_files(
                            db,
                            &worker_turn,
                            &reply,
                            ws_opt,
                        )
                        .unwrap_or_default();
                        let merged_files = merge_files(existing_files, &new_files);
                        let summary = compact_summary(&reply);
                        let posted_blocked = crate::data::exists(
                            db,
                            "SELECT 1 FROM swarm_events WHERE swarm_id=? AND sender=? AND kind='blocked' LIMIT 1",
                            params![swarm_id, worker_name],
                        )
                        .unwrap_or(false);
                        let blocked = posted_blocked || store::is_blocked_report(&reply);
                        let (worker_state, event_kind) = if blocked {
                            ("blocked", "blocked")
                        } else {
                            ("done", "done")
                        };
                        let err_note = if blocked { summary.as_str() } else { "" };
                        let _ = db.execute(
                            "UPDATE swarm_workers SET state=?,files_json=?,error=?,updated_at=? WHERE swarm_id=? AND name=?",
                            params![worker_state, json!(merged_files).to_string(), err_note, now, swarm_id, worker_name],
                        );
                        let needs_auto_post = if trigger_sender.is_some() {
                            last_post_seq <= start_post_seq
                        } else if blocked {
                            !posted_blocked
                        } else {
                            !store::worker_already_posted_done(db, &swarm_id, &worker_name)
                                .unwrap_or(false)
                        };
                        if needs_auto_post {
                            let text = format!("@{reply_target} [{event_kind}] {summary}");
                            let _ = store::append_event(
                                db,
                                &swarm_id,
                                &worker_name,
                                event_kind,
                                &text,
                                &new_files,
                                now,
                            );
                        }
                    }
                    Err(failure) => {
                        let msg = failure.message;
                        let now_iso = iso(db, now).ok();
                        let _ = db.execute(
                            "UPDATE turns SET status='failed',error=?,stopped_at=? WHERE id=? AND status IN('queued','running')",
                            params![msg, now_iso, worker_turn],
                        );
                        let _ = db.execute(
                            "UPDATE provider_calls SET status='failed',finished=? WHERE turn=? AND status='pending'",
                            params![now_iso, worker_turn],
                        );
                        let new_files = crate::data::history::swarm::collect_delivery_files(
                            db,
                            &worker_turn,
                            "",
                            ws_opt,
                        )
                        .unwrap_or_default();
                        let merged_files = merge_files(existing_files, &new_files);
                        let _ = db.execute(
                            "UPDATE swarm_workers SET state='failed',error=?,files_json=?,updated_at=? WHERE swarm_id=? AND name=?",
                            params![
                                msg,
                                json!(merged_files).to_string(),
                                now,
                                swarm_id,
                                worker_name
                            ],
                        );
                        let text = format!("@{reply_target} [failed] {msg}");
                        let _ = store::append_event(
                            db,
                            &swarm_id,
                            &worker_name,
                            "failed",
                            &text,
                            &new_files,
                            now,
                        );
                    }
                }
            }
            if report::close_if_settled(db, &swarm_id, now).unwrap_or(false) {
                state.turns.swarm.remove_semaphore(&swarm_id);
            }
        }
        state.turns.swarm.notify(&swarm_id);
        state.turns.schedule_soon();
        cleanup_worktree_async(workspace_root, worktree_path, false);
    });
}

/// Why a subagent run that ended in an error was stopped rather than
/// failed: the server is shutting down, or its turn was cancelled.
fn stop_note(
    server_stopping: bool,
    db: &rusqlite::Connection,
    worker_turn: &str,
) -> Option<String> {
    if server_stopping {
        return Some(store::SERVER_STOPPED.to_owned());
    }
    let turn = one(
        db,
        "SELECT status,coalesce(error,'') AS error FROM turns WHERE id=?",
        [worker_turn],
    )
    .ok()
    .flatten()?;
    (turn["status"] == "cancelled").then(|| {
        Some(string(&turn, "error"))
            .filter(|error| !error.is_empty())
            .unwrap_or("Stopped.")
            .to_owned()
    })
}

fn merge_files(mut existing: Vec<String>, added: &[String]) -> Vec<String> {
    for path in added {
        if !existing.contains(path) {
            existing.push(path.clone());
        }
    }
    existing
}

fn finalize_cancelled(state: &AppState, swarm_id: &str, worker_name: &str, worker_turn: &str) {
    let now = state.config.now();
    if let Ok(guard) = state.database.lock() {
        let db = &guard.connection;
        let _ = db.execute(
            "UPDATE turns SET status='cancelled',error='Subagent stopped.',stopped_at=coalesce(stopped_at,?) WHERE id=? AND status IN('queued','running')",
            params![iso(db, now).ok(), worker_turn],
        );
        let _ = db.execute(
            "UPDATE swarm_workers SET state='stopped',updated_at=? WHERE swarm_id=? AND name=? AND state='working'",
            params![now, swarm_id, worker_name],
        );
        if report::close_if_settled(db, swarm_id, now).unwrap_or(false) {
            state.turns.swarm.remove_semaphore(swarm_id);
        }
    }
    state.turns.swarm.notify(swarm_id);
    state.turns.schedule_soon();
}

fn cleanup_worktree_async(workspace_root: String, worktree_path: String, force: bool) {
    if worktree_path.is_empty() || workspace_root.is_empty() {
        return;
    }
    drop(crate::supervisor::spawn_blocking("subagent", move || {
        worktree::cleanup_if_safe(
            &PathBuf::from(workspace_root),
            &PathBuf::from(worktree_path),
            force,
        );
    }));
}

fn compact_summary(reply: &str) -> String {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return "Completed assigned task.".to_owned();
    }
    if trimmed.chars().count() <= MAX_AUTO_SUMMARY_CHARS {
        return trimmed.to_owned();
    }
    let keep = MAX_AUTO_SUMMARY_CHARS.saturating_sub(1);
    let prefix: String = trimmed.chars().take(keep).collect();
    format!("{prefix}…")
}

/// Stops one named worker or `"all"` active workers in `swarm_id`.
pub(crate) fn stop_workers(
    state: &AppState,
    swarm_id: &str,
    target: &str,
    reason: Option<&str>,
) -> Result<Vec<String>> {
    let note = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Stopped by coordinator.");
    let stopped = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        transaction(db, || {
            stop_in(db, swarm_id, target, note, true, state.config.now())
        })?
    };
    let names = stopped.names.clone();
    signal(state, stopped);
    Ok(names)
}

/// Subagents stopped in storage whose runs still have to be told.
pub(crate) struct Stopped {
    swarm_id: String,
    names: Vec<String>,
    turns: Vec<String>,
    worktrees: Vec<(String, String)>,
}

/// Records one named worker or `"all"` active workers of `swarm_id` as
/// stopped; [`signal`] then stops their runs.
pub(crate) fn stop_in(
    db: &rusqlite::Connection,
    swarm_id: &str,
    target: &str,
    note: &str,
    mark_run_stopped: bool,
    now: i64,
) -> Result<Stopped> {
    let stop_all = target.is_empty() || target.eq_ignore_ascii_case("all");
    let mut stopped = Stopped {
        swarm_id: swarm_id.to_owned(),
        names: Vec::new(),
        turns: Vec::new(),
        worktrees: Vec::new(),
    };
    let run = one(
        db,
        "SELECT id,workspace_root FROM swarm_runs WHERE id=?",
        [swarm_id],
    )?
    .ok_or_else(|| error(404, "Swarm run not found."))?;
    let workspace_root = string(&run, "workspace_root").to_owned();
    let workers = if stop_all {
        all(
            db,
            "SELECT name,state,worker_turn,worktree_path FROM swarm_workers WHERE swarm_id=? ORDER BY created_at,name",
            [swarm_id],
        )?
    } else {
        let row = one(
            db,
            "SELECT name,state,worker_turn,worktree_path FROM swarm_workers WHERE swarm_id=? AND name=?",
            [swarm_id, target],
        )?
        .ok_or_else(|| error(404, "Swarm worker not found."))?;
        vec![row]
    };
    let now_iso = iso(db, now)?;
    for worker in &workers {
        if worker["state"] != "working" {
            continue;
        }
        let name = string(worker, "name").to_owned();
        db.execute(
            "UPDATE swarm_workers SET state='stopped',error=?,updated_at=? WHERE swarm_id=? AND name=?",
            params![note, now, swarm_id, name],
        )?;
        if let Some(turn_id) = worker["worker_turn"].as_str().filter(|s| !s.is_empty()) {
            db.execute(
                "UPDATE turns SET status='cancelled',error=?,stopped_at=? WHERE id=? AND status IN('queued','running')",
                params![note, now_iso, turn_id],
            )?;
            stopped.turns.push(turn_id.to_owned());
        }
        let wt = string(worker, "worktree_path").to_owned();
        if !wt.is_empty() {
            stopped.worktrees.push((workspace_root.clone(), wt));
        }
        let text = format!("@{name} [stopped] {note}");
        store::append_event(db, swarm_id, store::COORDINATOR, "stopped", &text, &[], now)?;
        stopped.names.push(name);
    }
    if mark_run_stopped && stop_all {
        db.execute(
            "UPDATE swarm_runs SET state='stopped',updated_at=? WHERE id=? AND state='running'",
            params![now, swarm_id],
        )?;
    } else {
        report::close_if_settled(db, swarm_id, now)?;
    }
    Ok(stopped)
}

/// Stops the runs of subagents [`stop_in`] recorded as stopped.
pub(crate) fn signal(state: &AppState, stopped: Stopped) {
    for turn_id in &stopped.turns {
        state.turns.swarm.cancel_worker(turn_id);
        state.turns.cancel(turn_id);
    }
    for (ws, wt) in stopped.worktrees {
        cleanup_worktree_async(ws, wt, false);
    }
    state.turns.swarm.notify(&stopped.swarm_id);
}

/// Settles the swarms a coordinator turn started once that turn's run ends.
/// The owner cancelling the turn stops its subagents; otherwise they keep
/// working, and their outcomes come back to the conversation in a new turn
/// once the last of them settles.
pub(crate) fn cleanup_parent_turn(state: &AppState, parent_turn: &str) {
    let now = state.config.now();
    let mut stopped = Vec::new();
    let mut ended = Vec::new();
    {
        let Ok(guard) = state.database.lock() else {
            return;
        };
        let db = &guard.connection;
        if !store::has_swarm_tables(db).unwrap_or(false) {
            return;
        }
        let cancelled = crate::data::exists(
            db,
            "SELECT 1 FROM turns WHERE id=? AND status='cancelled'",
            [parent_turn],
        )
        .unwrap_or(false);
        let runs = all(
            db,
            "SELECT id FROM swarm_runs WHERE parent_turn=?",
            [parent_turn],
        )
        .unwrap_or_default();
        for run in runs {
            let swarm_id = string(&run, "id").to_owned();
            if cancelled {
                if let Ok(result) = transaction(db, || {
                    stop_in(db, &swarm_id, "all", "Parent turn was stopped.", true, now)
                }) {
                    stopped.push(result);
                }
            }
            if report::close_if_settled(db, &swarm_id, now).unwrap_or(false) {
                ended.push(swarm_id);
            }
        }
    }
    for result in stopped {
        signal(state, result);
    }
    for swarm_id in ended {
        state.turns.swarm.remove_semaphore(&swarm_id);
        state.turns.swarm.notify(&swarm_id);
    }
    state.turns.schedule_soon();
}
