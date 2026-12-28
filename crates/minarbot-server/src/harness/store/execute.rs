//! One harness call for a turn, in stages: prepare, launch, start the harness
//! session, stream the reply, then persist it.

use super::background::{Background, Live};
use super::images::Image;
use super::launch;
use super::prepare::{self, Prepared, Prompt};
use super::sessions::save_session;
use super::usage::Usage;
use super::{acp, claude, codex, pi, steer};
use crate::data::{self, error, one, string};
use crate::harness::{config, process::Process, snapshot::Snapshot, Result};
use crate::{turns, web::Failure, AppState};
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path, time::Duration};

/// What every stage of one harness call reads.
pub(super) struct TurnContext<'a> {
    pub(super) state: &'a AppState,
    pub(super) turn: &'a Value,
    pub(super) profile: &'a Value,
    pub(super) runtime: &'a str,
    pub(super) model: &'a str,
    pub(super) messages: &'a [Value],
    pub(super) phase: &'a str,
    /// The `provider_calls` row of this call.
    pub(super) call: i64,
    /// The turn's MCP session token; empty for private completions.
    pub(super) token: &'a str,
    pub(super) binding: &'a crate::config::WorkspaceConfig,
    /// The harness session to resume.
    pub(super) saved: Option<String>,
    pub(super) secrets: Vec<String>,
    pub(super) model_options: Value,
    pub(super) meter: Option<&'a crate::hub::meter::Handle<'a>>,
    /// A memory completion, which also runs on finished turns.
    pub(super) memory: bool,
    /// A private completion (goal judge, memory, routing or compaction) that
    /// may use no tools.
    pub(super) judging: bool,
    /// The engine runs in a Sandboxed agent's sandbox.
    pub(super) sandboxed: bool,
    /// The background work the engine has running.
    pub(super) live: Live,
    /// The permission mode of a shell that uses this machine; `None` while
    /// the agent's switch is off.
    pub(super) host_shell: Option<super::approval::PermissionMode>,
    /// Minarbot origin reachable from inside the sandbox, when sandboxed.
    pub(super) sandbox_origin: Option<String>,
}

impl TurnContext<'_> {
    /// Minarbot's MCP endpoint as the engine reaches it.
    pub(super) fn mcp_url(&self) -> String {
        let url = crate::mcp::url(self.state);
        match &self.sandbox_origin {
            Some(origin) => crate::harness::sandbox::network::inside_origin(origin, &url),
            None => url,
        }
    }
}

/// Minarbot's MCP endpoint as an engine reaches it, inside a sandbox or not.
pub(super) fn mcp_url(
    state: &AppState,
    network: Option<&crate::harness::sandbox::network::Network>,
) -> String {
    let url = crate::mcp::url(state);
    match network {
        Some(network) => network.inside(&url),
        None => url,
    }
}

/// How the harness process is launched.
pub(super) struct Launch<'a> {
    pub(super) executable: Option<&'a Path>,
    pub(super) env: HashMap<String, String>,
    pub(super) args: Option<Vec<String>>,
    pub(super) antigravity_account: crate::harness::antigravity::Account,
    pub(super) sandbox_home: Option<std::path::PathBuf>,
    pub(super) sandbox_network: Option<crate::harness::sandbox::network::Network>,
}

/// Per-tool metadata tracked across ACP `tool_call` and `tool_call_update` events.
#[derive(Default)]
pub(super) struct AcpTool {
    pub(super) kind: Option<String>,
    pub(super) command: Option<String>,
    pub(super) own_minarbot: bool,
}

/// The state of the harness stream across prompts.
pub(super) struct Stream {
    /// The harness session or thread ID.
    pub(super) session: String,
    /// The last JSON-RPC request ID.
    pub(super) seq: i64,
    pub(super) snapshot: Snapshot,
    /// Token usage reported for the current prompt.
    pub(super) usage: Option<Usage>,
    /// The Codex thread total before the current prompt's first model call.
    pub(super) codex_start: Option<Usage>,
    pub(super) acp_segment: i64,
    pub(super) acp_tools: HashMap<String, AcpTool>,
    pub(super) pi_commands: HashMap<String, String>,
    pub(super) claude_message: String,
    pub(super) claude_message_seq: usize,
    pub(super) claude_text_indices: Vec<i64>,
    pub(super) claude_assistant_text: usize,
    /// Claude tool calls by ID: the tool name and, for Bash, its command.
    pub(super) claude_tools: HashMap<String, (String, Option<String>)>,
    /// Tool/item IDs blocked by a Minarbot rule (not declined by the owner),
    /// mapped to the rule's explanation.
    pub(super) rule_blocked: HashMap<String, &'static str>,
    /// Messages the owner sends into the running turn.
    pub(super) steering: steer::Steering,
    pub(super) background: Background,
    /// What the engine wrote before it answered the prompt request.
    pub(super) early: Vec<Value>,
    /// The tool calls an ACP engine made, each one more model call.
    pub(super) tool_calls: i64,
    /// The engine summarized the session during this call.
    pub(super) compacted: bool,
}

impl Stream {
    /// Whether the engine has nothing left to say or do for this prompt.
    pub(super) fn over(&self) -> bool {
        self.background.settled() && (!self.steering.pending() || self.steering.gave_up())
    }
}

/// Whether the reply to the current prompt is complete.
#[derive(PartialEq, Eq)]
pub(super) enum Flow {
    Next,
    Done,
}

/// Runs one harness call and returns the reply, or an empty reply when the
/// turn was paused meanwhile.
///
/// When the call fails or its future is dropped, locals drop in reverse order:
/// the stream's snapshot saves the partial reply first, then `child` schedules
/// the harness cancel, then the CodeGraph server stops.
pub(super) async fn execute(
    ctx: TurnContext<'_>,
    launch: Launch<'_>,
    clock: Option<config::TurnClock>,
) -> Result<String> {
    if ctx.runtime == crate::data::provider_instances::openai::KIND {
        return super::openai::execute(&ctx, &launch, clock).await;
    }
    let executable = launch.executable.ok_or_else(|| {
        error(
            503,
            "Coding runtime requires an installed executable on PATH.",
        )
    })?;
    let prepared = prepare::prepare(&ctx).await?;
    let mut session = ctx
        .saved
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let resolved_acp_args = if matches!(ctx.runtime, "antigravity" | "opencode" | "qwen") {
        Some(
            crate::harness::resolve_acp_args(
                ctx.runtime,
                executable,
                &crate::harness::path(ctx.state),
            )
            .await,
        )
    } else {
        None
    };
    let opencode_port = if ctx.sandboxed && cfg!(target_os = "macos") && ctx.runtime == "opencode" {
        Some(crate::harness::sandbox::macos::reserve_loopback_port()?)
    } else {
        None
    };
    let (args, _extension_home) = launch::args(
        &ctx,
        &prepared,
        &session,
        launch.args,
        resolved_acp_args,
        launch.sandbox_home.as_deref(),
        opencode_port,
    )?;
    let mut child = launch::spawn(
        &ctx,
        executable,
        &args,
        &launch.env,
        launch.sandbox_home.as_deref(),
        launch.sandbox_network,
        opencode_port,
    )?;
    let sandbox_shell_env = child.sandbox_shell_env.clone();
    let process = child.process.as_mut().ok_or_else(Failure::storage)?;
    if !ctx.judging {
        process.record_stderr(ctx.state, ctx.call, &ctx.secrets);
    }
    process.clock = clock;
    let mut seq = 0;
    // Whether the engine takes images beside the prompt text.
    let native = match ctx.runtime {
        "codex" => {
            session = codex::start(
                &ctx,
                process,
                &mut seq,
                &prepared,
                sandbox_shell_env.as_ref(),
            )
            .await?;
            true
        }
        "claude" => {
            claude::start(&ctx, process).await?;
            true
        }
        "pi" => {
            seq = 10;
            pi::start(process, &prepared.native_model).await?
        }
        _ => {
            let images;
            (session, images) = acp::start(
                &ctx,
                process,
                &mut seq,
                &mut child.notification,
                &prepared,
                launch.antigravity_account,
            )
            .await?;
            images
        }
    };
    let prompt = prepare::prompt(&ctx, native)?;
    let is_swarm_worker = ctx.state.database.lock().ok().is_some_and(|guard| {
        crate::swarm::is_worker_turn(&guard.connection, string(ctx.turn, "id")).unwrap_or(false)
    });
    if !ctx.judging && !is_swarm_worker {
        save_session(
            ctx.state,
            ctx.turn,
            ctx.runtime,
            &ctx.binding.directory,
            &session,
        )?;
    }
    let Prepared { instructions, .. } = prepared;
    // An ACP session keeps the instructions it was given in its prompt, so
    // they go once per session and again only when they change.
    let instructions_key = acp_runtime(ctx.runtime).then(|| {
        use sha2::{Digest, Sha256};
        format!("instructions:{:x}", Sha256::digest(instructions.as_bytes()))
    });
    let send_instructions = match &instructions_key {
        Some(key) => !prepare::seen(&ctx)?.contains(key),
        None => true,
    };
    // While this call runs, `read_attachment` knows the turn's own images
    // are already in front of the model.
    let _shown = (!prompt.images.is_empty() && ctx.phase == "answer" && !ctx.judging)
        .then(|| ctx.state.turns.shown_images.show(string(ctx.turn, "id")));
    let mut snapshot = Snapshot::new(
        ctx.state,
        ctx.call,
        string(ctx.turn, "id"),
        ctx.secrets.clone(),
    )
    .private(ctx.judging);
    if ctx.runtime == "pi" {
        snapshot.enable_tail_join();
    }
    let mut stream = Stream {
        session,
        seq,
        snapshot,
        usage: None,
        codex_start: None,
        acp_segment: 0,
        acp_tools: HashMap::new(),
        pi_commands: HashMap::new(),
        claude_message: String::new(),
        claude_message_seq: 0,
        claude_text_indices: Vec::new(),
        claude_assistant_text: 0,
        claude_tools: HashMap::new(),
        rule_blocked: HashMap::new(),
        steering: steer::Steering::default(),
        background: Background::new(ctx.live.clone()),
        early: Vec::new(),
        tool_calls: 0,
        compacted: false,
    };
    let sent = if send_instructions {
        instructions.as_str()
    } else {
        ""
    };
    let (usage, sent) = prompts(&ctx, process, &mut stream, sent, prompt).await?;
    let estimated_input = estimate(&ctx, usage, sent, stream.tool_calls)?;
    child.notification = None;
    // Routing and compaction calls may run in the session too, but only an
    // answer settles what the session has seen of the conversation.
    if ctx.phase == "answer" {
        super::sessions::remember_context(
            ctx.state,
            &stream.session,
            ctx.turn,
            ctx.messages,
            instructions_key.as_slice(),
        )?;
    }
    // An engine that summarized its session may have dropped the lasting
    // context from it, so the next message sends that context again.
    if stream.compacted {
        let db = ctx.state.database.lock().map_err(|_| Failure::storage())?;
        super::sessions::forget_lasting(&db.connection, &stream.session)?;
    }
    finish(&ctx, stream.snapshot, usage, estimated_input)
}

/// Sends the prompt and its images and reads the reply, then again with the
/// outcome of background work Codex left running, and once with the
/// done-check reminder if the agent stopped early. Returns the summed
/// usage and the bytes of instructions and prompts sent.
async fn prompts(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    mut instructions: &str,
    prompt: Prompt,
) -> Result<(Option<Usage>, usize)> {
    let TurnContext {
        state,
        turn,
        profile,
        model,
        phase,
        meter,
        ..
    } = *ctx;
    let turn_id = string(turn, "id");
    let mut usage = None;
    let mut sent = 0;
    let (mut first, mut reminded) = (true, false);
    let Prompt {
        text: mut prompt,
        mut images,
    } = prompt;
    loop {
        if meter.is_none() {
            let effect = crate::computer::hub::before_effect(
                state,
                turn_id,
                "provider",
                json!({"model": model, "phase": phase}),
            )
            .await?;
            crate::computer::hub::finish_effect(state, effect, "succeeded").await?;
        }
        sent += instructions.len() + prompt.len();
        let prompt_id = send_prompt(ctx, process, stream, instructions, &prompt, &images).await?;
        (stream.usage, stream.codex_start) = (None, None);
        stream.background.replying();
        read_reply(ctx, process, stream, &prompt_id).await?;
        usage = if std::mem::take(&mut first) {
            stream.usage
        } else {
            usage.zip(stream.usage).map(|(a, b)| a + b)
        };
        if let Some(report) = stream.background.report() {
            prompt = report;
            images.clear();
            continue;
        }
        if !reminded {
            reminded = true;
            if let Some(reason) = reminder(state, turn, profile, phase)? {
                stream.snapshot.discard_unverified_reply()?;
                prompt = reason;
                images.clear();
                // The session took the instructions with the first prompt.
                if acp_runtime(ctx.runtime) {
                    instructions = "";
                }
                continue;
            }
        }
        break;
    }
    Ok((usage, sent))
}

/// The input tokens of a call whose engine reported no usage, estimated at
/// four bytes a token: everything sent (instructions, prompts and tool
/// definitions) once for each model call the engine made.
fn estimate(
    ctx: &TurnContext<'_>,
    usage: Option<Usage>,
    sent: usize,
    tool_calls: i64,
) -> Result<i64> {
    let tools = if usage.is_some() || ctx.judging {
        0
    } else {
        let db = ctx.state.database.lock().map_err(|_| Failure::storage())?;
        crate::turns::tools::offered(ctx.state, &db.connection, ctx.turn)?
            .iter()
            .map(|tool| tool.to_string().len())
            .sum()
    };
    Ok(((sent + tools) as i64 * (1 + tool_calls) + 3) / 4)
}

/// Whether `runtime` speaks ACP (Antigravity, OpenCode, Qwen Code).
fn acp_runtime(runtime: &str) -> bool {
    !matches!(runtime, "codex" | "claude" | "pi")
}

/// Sends one prompt with its images, each engine in its own image blocks.
/// Returns the request ID that completes it, if any.
async fn send_prompt(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    instructions: &str,
    prompt: &str,
    images: &[Image],
) -> Result<Value> {
    match ctx.runtime {
        "codex" => {
            codex::prompt(ctx, process, stream, instructions, prompt, images).await?;
            Ok(Value::Null)
        }
        "claude" => {
            let content = if images.is_empty() {
                json!(prompt)
            } else {
                std::iter::once(json!({"type":"text","text":prompt}))
                    .chain(super::images::claude(images))
                    .collect()
            };
            process
                .send(json!({"type":"user","message":{"role":"user","content":content}}))
                .await?;
            Ok(Value::Null)
        }
        "pi" => {
            stream.seq += 1;
            let id = stream.seq;
            let mut command = json!({"id": id, "type": "prompt", "message": prompt});
            if !images.is_empty() {
                command["images"] = super::images::acp(images).collect();
            }
            process.send(command).await?;
            Ok(json!(id))
        }
        _ => acp::prompt(process, stream, instructions, prompt, images).await,
    }
}

/// Reads harness output until the reply to the current prompt is complete,
/// saving the partial reply while the harness is quiet.
async fn read_reply(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    prompt_id: &Value,
) -> Result<()> {
    // Messages that steer this turn are sent about four times a second.
    let mut steered = std::time::Instant::now();
    loop {
        if steered.elapsed() >= Duration::from_millis(250) {
            steered = std::time::Instant::now();
            steer::deliver(ctx, process, stream).await?;
        }
        if stream.over() {
            return Ok(());
        }
        let value = if stream.early.is_empty() {
            tokio::select! {value=process.next()=>value?,_=tokio::time::sleep(Duration::from_millis(40))=>{stream.snapshot.flush()?;continue;}}
        } else {
            stream.early.remove(0)
        };
        let flow = match ctx.runtime {
            "codex" => codex::event(ctx, process, stream, &value).await?,
            "claude" => claude::event(ctx, process, stream, &value).await?,
            "pi" => pi::event(ctx, process, stream, &value).await?,
            _ => acp::event(ctx, process, stream, prompt_id, &value).await?,
        };
        if flow == Flow::Done {
            return Ok(());
        }
    }
}

/// Saves the reply and its usage, unless the turn was paused meanwhile.
pub(super) fn finish(
    ctx: &TurnContext<'_>,
    mut snapshot: Snapshot,
    usage: Option<Usage>,
    estimated_input: i64,
) -> Result<String> {
    let TurnContext {
        state,
        turn,
        call,
        memory,
        ..
    } = *ctx;
    // Coordination tools can pause turn while harness process reports its
    // terminal event. Preserve stream receipt and let scheduler resume turn.
    // Memory calls run on finished turns, so the turn state does not apply.
    let paused = !memory && {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        one(
            &guard.connection,
            "SELECT status,paused FROM turns WHERE id=?",
            [string(turn, "id")],
        )?
        .is_some_and(|row| row["status"] != "running" || row["paused"] == 1)
    };
    if paused {
        snapshot.save()?;
        return Ok(String::new());
    }
    let reply = snapshot.finish()?;
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    db.connection.execute(
        "UPDATE provider_calls SET status='received',finished=?,input_tokens=?,output_tokens=?,total_tokens=?,cache_read_tokens=?,cache_write_tokens=? WHERE seq=? AND status='pending'",
        rusqlite::params![
            data::iso(&db.connection, state.config.now())?,
            usage.map(|u| u.input),
            usage.map(|u| u.output),
            usage.map(|u| u.input + u.output),
            usage.map(|u| u.cache_read),
            usage.map(|u| u.cache_write),
            call
        ],
    )?;
    if state.auth.is_none() && !memory {
        turns::goals::account_unmetered(
            &db.connection,
            string(turn, "id"),
            call,
            estimated_input + (reply.len() as i64 + 3) / 4,
        )?;
    }
    Ok(reply)
}

pub(super) fn reminder(
    state: &AppState,
    turn: &Value,
    profile: &Value,
    phase: &str,
) -> Result<Option<String>> {
    if phase != "answer" {
        return Ok(None);
    }
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    turns::harness::reminder(&db.connection, turn, profile)
}
