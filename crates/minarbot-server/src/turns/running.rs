//! The task that runs one turn, from its reserved slot to its final status.

use super::*;
use std::future::Future;

/// Runs `turn` and turns a panic in it into a failure with a plain message,
/// so the turn ends as failed instead of staying "running".
pub(crate) fn guarded(turn: impl Future<Output = Result<()>>) -> impl Future<Output = Result<()>> {
    use futures_util::FutureExt;
    crate::supervisor::caught(turn).map(|outcome| {
        outcome.unwrap_or_else(|| Err(error(500, crate::supervisor::INTERNAL_ERROR)))
    })
}

pub(super) fn run_reserved(state: &AppState, active: &mut HashMap<String, Active>, id: String) {
    run_reserved_with(state, active, id, |state, id| async move {
        execution::run(&state, &id).await
    });
}

/// Frees the turn's slot when its task ends, even if the work after the run
/// panics, and lets the scheduler start the next turn.
struct Slot {
    state: AppState,
    id: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.state.turns.active.lock().remove(&self.id);
        self.state.turns.wake.notify_one();
    }
}

pub(super) fn run_reserved_with<R, F>(
    state: &AppState,
    active: &mut HashMap<String, Active>,
    id: String,
    run: R,
) -> tokio::task::JoinHandle<()>
where
    R: FnOnce(AppState, String) -> F + Send + 'static,
    F: Future<Output = Result<()>> + Send + 'static,
{
    let (cancel, mut receiver) = watch::channel(false);
    let (started, _) = watch::channel(false);
    active.insert(
        id.clone(),
        Active {
            cancel,
            started,
            inputs: Inputs::default(),
        },
    );
    let task_state = state.clone();
    crate::supervisor::spawn_for("turn", id.clone(), async move {
        let _slot = Slot {
            state: task_state.clone(),
            id: id.clone(),
        };
        let run = guarded(run(task_state.clone(), id.clone()));
        let result = tokio::select! { result = run => result, _ = receiver.changed() => Err(error(409, "Turn stopped.")) };
        crate::harness::settle_process(&task_state, &id).await;
        if let Err(failure) = result {
            if let Ok(db) = task_state.database.lock() {
                if failure.message == "Turn stopped."
                    && exists(
                        &db.connection,
                        // A tool parked the turn (question, transfer,
                        // event or delegation wait, Computer hand-off) and
                        // stopped its run; it stays queued for its resume.
                        "SELECT 1 FROM computer_waits WHERE turn=?1
                         UNION ALL SELECT 1 FROM turns WHERE id=?1 AND status='queued'",
                        [&id],
                    )
                    .unwrap_or(false)
                {
                    return;
                }
                let status = if task_state.turns.stopping.load(Ordering::Acquire) {
                    "interrupted"
                } else {
                    "failed"
                };
                let connection = &db.connection;
                let stopped = iso(connection, task_state.config.now()).ok();
                let saved = transaction(connection, || {
                    connection.execute("UPDATE turns SET status=?,error=?,stopped_at=? WHERE id=? AND status IN('queued','running') AND paused=0 AND(status='running' OR ?='failed')",params![status,failure.message,stopped,id,status])?;
                    connection.execute("UPDATE provider_calls SET status=?,finished=? WHERE turn=? AND status='pending'",params![status,stopped,id])?;
                    Ok(())
                });
                // The turn shows as running until the next start sweeps it.
                if let Err(saving) = saved {
                    eprintln!(
                        "Minarbot: could not record that turn {id} {status}: {}",
                        saving.message
                    );
                }
            }
        }
        crate::swarm::cleanup_parent_turn(&task_state, &id);
        crate::mcp::vulp_report::notify_outcome(&task_state, &id);
        crate::mcp::guide::notify_settled_for_turn(&task_state, &id);
        learning::scoring::score_turn_best_effort(&task_state, &id);
    })
}
