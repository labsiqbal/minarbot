//! Launching the harness process for a turn.

use super::execute::TurnContext;
use super::prepare::Prepared;
use super::{acp, claude, pi};
use crate::data::{error, exists, string};
use crate::harness::{
    config,
    process::{ProbeHome, Process},
    Result,
};
use crate::{turns, web::Failure};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path};

/// The harness command line, and any temporary directory Pi loads its
/// permission extension from.
pub(super) fn args(
    ctx: &TurnContext<'_>,
    prepared: &Prepared,
    session: &str,
    launch_args: Option<Vec<String>>,
    resolved_acp_args: Option<Vec<String>>,
    sandbox_home: Option<&Path>,
    opencode_port: Option<u16>,
) -> Result<(Vec<String>, Option<ProbeHome>)> {
    let (mut args, extension_home) = match ctx.runtime {
        "codex" => (vec!["app-server".into()], None),
        "claude" => (claude::args(ctx, prepared, session)?, None),
        "pi" => pi::args(ctx, prepared, session, sandbox_home)?,
        "antigravity" | "opencode" => (resolved_acp_args.unwrap_or_else(acp::acp_args), None),
        "qwen" => (
            resolved_acp_args.unwrap_or_else(|| vec!["--acp".into()]),
            None,
        ),
        _ => return Err(error(400, "Provider kind is not supported.")),
    };
    let has_custom_model = launch_args.as_ref().is_some_and(|extra| {
        extra
            .iter()
            .any(|arg| arg == "--model" || arg == "-m" || arg.starts_with("--model="))
    });
    if let Some(extra) = launch_args {
        args.extend(extra);
    }
    if ctx.runtime == "opencode" {
        if let Some(port) = opencode_port {
            if !args
                .iter()
                .any(|arg| arg == "--port" || arg.starts_with("--port="))
            {
                args.extend(["--port".into(), port.to_string()]);
            }
        }
    }
    if ctx.runtime == "qwen" && !prepared.native_model.is_empty() && !has_custom_model {
        args.extend(["--model".into(), prepared.native_model.clone()]);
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
    Ok((args, extension_home))
}

pub(super) struct TurnProcess<'a> {
    pub(super) process: Option<Process>,
    /// Sent to cancel the harness session when the turn stops early.
    pub(super) notification: Option<Value>,
    /// Sandboxed shell variables for Codex's `shell_environment_policy.set`.
    pub(super) sandbox_shell_env: Option<HashMap<String, String>>,
    config: &'a config::Config,
    turn: &'a str,
}
impl Drop for TurnProcess<'_> {
    fn drop(&mut self) {
        if let Some(notification) = self.notification.take() {
            {
                let mut processes = self.config.stopping_processes.lock();
                if let Some(process) = self.process.take() {
                    processes.insert(
                        self.turn.to_owned(),
                        crate::supervisor::spawn("harness stop", process.cancel(notification)),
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
    launch: &mut super::execute::Launch<'_>,
    prepared: &Prepared,
    opencode_port: Option<u16>,
) -> Result<TurnProcess<'a>> {
    let env = &launch.env;
    let sandbox_home = launch.sandbox_home.as_deref();
    let sandbox_network = launch.sandbox_network.take();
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
    // A Sandboxed agent runs inside its sandbox, on its own network, or not
    // at all.
    let (wrapped, sandbox_shell_env, network) = match (sandbox_home, sandbox_network) {
        (Some(home), Some(network)) => {
            use crate::harness::sandbox::{missing, sandboxed_launch, wrap_command};
            if let Some(missing) = missing() {
                sandboxed_launch::<()>(None, Some(missing))?;
            }
            let wrapped = sandboxed_launch(
                wrap_command(
                    ctx.runtime,
                    executable,
                    args,
                    workspace,
                    binding.write,
                    home,
                    env,
                    &network,
                    opencode_port,
                    prepared.codegraph.as_ref(),
                ),
                missing(),
            )?;
            (
                Some((wrapped.program, wrapped.args)),
                wrapped.env,
                Some(network),
            )
        }
        (Some(_), None) => {
            crate::harness::sandbox::sandboxed_launch::<()>(
                None,
                crate::harness::sandbox::missing(),
            )?;
            unreachable!()
        }
        (None, _) => (None, None, None),
    };
    let (launch_bin, launch_args): (&Path, &[String]) = match &wrapped {
        Some((bin, wrapped_args)) => (bin.as_path(), wrapped_args.as_slice()),
        None => (executable, args),
    };
    let effective_env = sandbox_shell_env.as_ref().unwrap_or(env);
    let launch = || {
        let mut process = Process::launch(launch_bin, launch_args, workspace, effective_env)?;
        process.network = network;
        Ok(process)
    };
    Ok(TurnProcess {
        process: Some({
            // Serialize the final state check and spawn with Stop.
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            if memory {
                turns::memory::completion_agent(&db.connection, turn_id, phase)?;
                launch()?
            } else {
                launch_turn(&db.connection, turn_id, launch)?
            }
        }),
        notification: None,
        sandbox_shell_env: sandbox_shell_env.or_else(|| {
            // Linux Codex shells have an explicit environment and a
            // workspace HOME. Forward only the isolated toolchain roots.
            (ctx.sandboxed && ctx.runtime == "codex").then(|| {
                ["CARGO_HOME", "RUSTUP_HOME"]
                    .into_iter()
                    .filter_map(|name| env.get(name).map(|value| (name.to_owned(), value.clone())))
                    .collect()
            })
        }),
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
