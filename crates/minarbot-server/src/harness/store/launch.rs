//! Launching the harness process for a turn.

use super::execute::TurnContext;
use super::prepare::Prepared;
use super::{acp, claude};
use crate::data::{error, exists, string};
use crate::harness::{config, process::Process, Result};
use crate::{turns, web::Failure};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};

/// The harness command line.
pub(super) fn args(
    ctx: &TurnContext<'_>,
    prepared: &Prepared,
    session: &str,
    launch_args: Option<Vec<String>>,
) -> Result<Vec<String>> {
    let mut args = match ctx.runtime {
        "codex" => vec!["app-server".into()],
        "claude" => claude::args(ctx, prepared, session)?,
        "antigravity" => acp::acp_args(),
        _ => return Err(error(400, "Provider kind is not supported.")),
    };
    if let Some(extra) = launch_args {
        args.extend(extra);
    }
    if let Some((meter, provider)) = ctx.meter.and_then(|meter| {
        meter
            .codex_provider
            .as_deref()
            .map(|provider| (meter, provider))
    }) {
        let key = format!("model_providers.{provider}");
        for option in [
            format!("model_provider={}", json!(provider)),
            format!("{key}.base_url={}", json!(meter.url)),
            format!("{key}.supports_websockets=false"),
        ] {
            args.extend(["-c".into(), option]);
        }
    }
    Ok(args)
}

pub(super) struct TurnProcess<'a> {
    pub(super) process: Option<Process>,
    /// Sent to cancel the harness session when the turn stops early.
    pub(super) notification: Option<Value>,
    config: &'a config::Config,
    turn: &'a str,
}
impl Drop for TurnProcess<'_> {
    fn drop(&mut self) {
        if let Some(notification) = self.notification.take() {
            if let Ok(mut processes) = self.config.stopping_processes.lock() {
                if let Some(process) = self.process.take() {
                    processes.insert(
                        self.turn.to_owned(),
                        tokio::spawn(process.cancel(notification)),
                    );
                }
            }
        }
    }
}

/// Launches the harness, under the database lock so a stop cannot slip in
/// between the final turn check and the spawn.
pub(super) fn spawn<'a>(
    ctx: &TurnContext<'a>,
    executable: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    sandbox_home: Option<&Path>,
) -> Result<TurnProcess<'a>> {
    let TurnContext {
        state,
        turn,
        phase,
        memory,
        binding,
        ..
    } = *ctx;
    let workspace = &binding.directory;
    let turn_id = string(turn, "id");
    let wrapped = sandbox_home.and_then(|home| {
        crate::harness::sandbox::wrap_command(executable, args, workspace, binding.write, home, env)
    });
    let (launch_bin, launch_args): (&Path, &[String]) = match &wrapped {
        Some((bin, wrapped_args)) => (bin.as_path(), wrapped_args.as_slice()),
        None => (executable, args),
    };
    Ok(TurnProcess {
        process: Some({
            // Serialize the final state check and spawn with Stop.
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            if memory {
                turns::memory::completion_agent(&db.connection, turn_id, phase)?;
                Process::launch(launch_bin, launch_args, workspace, env)?
            } else {
                launch_turn(&db.connection, turn_id, || {
                    Process::launch(launch_bin, launch_args, workspace, env)
                })?
            }
        }),
        notification: None,
        config: &state.config.harness,
        turn: turn_id,
    })
}

pub(super) fn launch_turn(
    db: &rusqlite::Connection,
    turn: &str,
    launch: impl FnOnce() -> Result<Process>,
) -> Result<Process> {
    if !exists(
        db,
        "SELECT 1 FROM turns WHERE id=? AND status IN('queued','running') AND paused=0",
        [turn],
    )? {
        return Err(error(409, "Task has stopped."));
    }
    launch()
}
