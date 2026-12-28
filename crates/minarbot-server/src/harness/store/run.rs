//! The entry point of a harness call: resolve the provider instance and the
//! environment, record the call, lease an MCP session, then run the call under
//! the turn's deadline.

use super::execute::{execute, Launch, TurnContext};
use crate::config::WorkspaceConfig;
use crate::data::{self, agents, error, exists, one, string};
use crate::harness::{config, label, process, Result};
use crate::hub::meter::Handle;
use crate::{turns, web::Failure, AppState};
use serde_json::{json, Value};
use std::{collections::HashMap, fs::DirBuilder, os::unix::fs::DirBuilderExt, time::Duration};

/// The turn's MCP session. Dropping it revokes the session.
struct Lease {
    state: AppState,
    id: String,
    external: bool,
}
impl Drop for Lease {
    fn drop(&mut self) {
        crate::mcp::revoke_session(&self.state, &self.id);
        let state = self.state.clone();
        let id = self.id.clone();
        let external = self.external;
        if external {
            let tasks = self.state.config.harness.revocations.clone();
            let task = crate::supervisor::spawn("harness revoke", async move {
                let _ = bridge(&state, "revoke", json!({"id":id})).await;
            });
            {
                let mut tasks = tasks.lock();
                tasks.push(task);
            };
        }
    }
}
async fn bridge(state: &AppState, operation: &str, args: Value) -> Result<Value> {
    let bridge = state
        .config
        .harness
        .test_harness_bridge
        .as_ref()
        .ok_or_else(Failure::storage)?;
    let value: Value = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| Failure::storage())?
        .post(&bridge.origin)
        .bearer_auth(&bridge.token)
        .json(&json!({"operation":operation,"args":args}))
        .send()
        .await
        .map_err(|_| error(502, "Harness fixture bridge unavailable."))?
        .json()
        .await
        .map_err(|_| Failure::storage())?;
    if value.get("error").is_some() {
        return Err(error(502, "Harness fixture bridge failed."));
    }
    Ok(value["value"].clone())
}

#[derive(Clone, Debug)]
pub struct FallbackOverride {
    pub provider_instance: String,
    pub model: String,
    pub model_options: Value,
}

/// Runs one harness call for `turn_id` in `phase` and returns the reply.
#[cfg(test)]
pub async fn run(
    state: &AppState,
    turn_id: &str,
    model: &str,
    messages: &[Value],
    phase: &str,
    judging: bool,
) -> Result<Option<String>> {
    run_with_override(state, turn_id, model, messages, phase, judging, None).await
}

/// Runs one harness call with an optional fallback provider/model override.
pub async fn run_with_override(
    state: &AppState,
    turn_id: &str,
    model: &str,
    messages: &[Value],
    phase: &str,
    judging: bool,
    override_target: Option<FallbackOverride>,
) -> Result<Option<String>> {
    let memory = judging && phase.starts_with("memory_");
    // Every engine reads the same prepared pictures: upright, scaled down
    // and within the byte budget, decoded off the async runtime.
    let prepared_messages = crate::media::model_image::messages(messages).await;
    let messages = prepared_messages.as_deref().unwrap_or(messages);
    let mut judge_home = judging
        .then(process::ProbeHome::new)
        .transpose()
        .map_err(|_| Failure::storage())?;
    let (turn, profile, binding) = load(state, turn_id, phase, memory, &mut judge_home)?;
    let fallback_override = (!judging).then_some(override_target).flatten();
    let is_fallback_override = fallback_override.is_some();
    let (original_owned, override_options, override_model, is_swarm_worker) =
        if let Some(ov) = fallback_override {
            let inst = if !ov.provider_instance.is_empty() {
                ov.provider_instance
            } else {
                string(&profile, "provider_instance").to_owned()
            };
            (inst, Some(ov.model_options), Some(ov.model), false)
        } else {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            if let Some(ov) = crate::swarm::worker_harness_override(&db.connection, turn_id)? {
                let inst = if !ov.provider_instance.is_empty() {
                    ov.provider_instance
                } else {
                    string(&profile, "provider_instance").to_owned()
                };
                (inst, Some(ov.model_options), None, true)
            } else {
                (
                    string(&profile, "provider_instance").to_owned(),
                    None,
                    None,
                    false,
                )
            }
        };
    let original = original_owned.as_str();
    let (instance_id, instance, model_owned) = {
        use data::provider_instances::{
            background_target, instance_from_db, launch_config_from_db,
        };
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        let current = instance_from_db(&db.connection, original)?.ok_or_else(|| {
            error(
                503,
                if is_fallback_override {
                    "Backup provider instance was not found."
                } else {
                    "Choose a provider instance before starting this task."
                },
            )
        })?;
        let target_model = override_model.as_deref().unwrap_or(model);
        let selected = if judging {
            background_target(&db.connection, &current, target_model, |kind| {
                crate::harness::executable(state, kind)
            })?
        } else {
            Some((original.to_owned(), target_model.to_owned()))
        };
        let Some((id, chosen_model)) = selected else {
            return Ok(None);
        };
        if id == original && current["enabled"] != 1 {
            return Err(error(
                503,
                if is_fallback_override {
                    "Backup provider instance is disabled."
                } else {
                    "This provider instance is disabled."
                },
            ));
        }
        let instance = launch_config_from_db(state, &db.connection, &id)?;
        (id, instance, chosen_model)
    };
    let runtime = instance
        .as_ref()
        .map(|instance| instance.0.as_str())
        .ok_or_else(|| error(503, "Choose a provider instance before starting this task."))?;
    // Background work the owner chose no model for runs on the smallest
    // model of its provider instance; the agent's own model is the fallback
    // on the agent's own instance.
    let model_owned =
        if judging && model_owned.is_empty() && runtime != data::provider_instances::openai::KIND {
            let fallback = if instance_id == original {
                string(&profile, "model")
            } else {
                ""
            };
            crate::harness::background_model::choose(state, &instance_id, fallback).await
        } else {
            model_owned
        };
    let instance_id = instance_id.as_str();
    let model = model_owned.as_str();
    let executable = instance
        .as_ref()
        .and_then(|instance| instance.1.clone())
        .or_else(|| crate::harness::executable(state, runtime));
    let instance_args = instance
        .as_ref()
        .and_then(|instance| (!instance.2.is_empty()).then(|| instance.2.clone()));
    let instance_environment = instance
        .as_ref()
        .map(|instance| instance.3.clone())
        .unwrap_or_default();
    let model_options = if let Some(opts) = override_options {
        opts
    } else if instance_id == original {
        serde_json::from_str(string(&profile, "model_options")).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };
    let mise = executable.as_deref().is_some_and(process::mise_shim);
    let conversation = turn["channel"]
        .as_str()
        .or(turn["thread"].as_str())
        .unwrap_or("direct");
    let sandboxed = !judging && !memory && string(&profile, "isolationMode") == "sandboxed";
    let key = home_key(
        &turn,
        conversation,
        runtime,
        &binding,
        memory,
        judging,
        sandboxed,
    );
    let fingerprint = home_fingerprint(&instance, instance_id, model)?;
    let mut env = environment(state, &turn, turn_id, judging, &instance_environment)?;
    let mut meter = crate::hub::meter::start(
        state,
        turn_id,
        runtime,
        &env,
        instance_args.as_deref().unwrap_or_default(),
        json!({"model": model, "phase": phase}),
    )?;
    tool_budget(state, &profile, turn_id, &mut env)?;
    let (same_home, sandbox_home) = home_matches(
        state,
        &binding,
        runtime,
        &key,
        fingerprint,
        sandboxed,
        &mut env,
    )
    .await?;
    let saved = {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        if judging
            || is_swarm_worker
            || is_fallback_override
            || exists(
                &db.connection,
                "SELECT 1 FROM dispatch_links WHERE target_turn=? AND mode='restart'",
                [turn_id],
            )?
        {
            None
        } else if !sandboxed || same_home {
            one(&db.connection,"SELECT session FROM harness_sessions WHERE agent=? AND conversation=? AND runtime=? AND workspace=?",rusqlite::params![turn["agent"].as_str(),conversation,runtime,binding.directory.to_str()])?.map(|v|string(&v,"session").to_owned())
        } else {
            None
        }
    };
    let call = start_call(state, &turn, turn_id, model, phase, runtime, memory)?;
    let (mut lease, token) = mcp_session(state, &turn, turn_id, judging).await?;
    let sandbox_network = if sandboxed {
        use crate::harness::sandbox::{missing, network::Network, sandboxed_launch};
        // A host that cannot build the sandbox refuses before anything starts.
        if let Some(missing) = missing() {
            sandboxed_launch(None, Some(missing))?;
        }
        let root = config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
        Some(Network::start(state, &root, turn_id, &token)?)
    } else {
        None
    };
    if let Some(meter) = &mut meter {
        if let Some(network) = &sandbox_network {
            meter.url = network.inside(&meter.url);
        }
        meter_environment(&mut env, meter, runtime);
    }
    let mcp_endpoint = super::execute::mcp_url(state, sandbox_network.as_ref());
    let session = (!judging).then_some((token.as_str(), mcp_endpoint));
    // Every non-sandboxed Codex or ACP (Antigravity, OpenCode, Qwen) launch
    // runs in an isolated HOME + engine config dir holding only the owner's
    // sign-in and provider routing config, so personal MCP servers, skills
    // (~/.agents/skills, ~/.codex/skills, ~/.gemini/skills, etc.), plugins,
    // hooks, and global instructions never load.
    let mut codex_home = (!sandboxed && runtime == "codex")
        .then(|| {
            super::background_home::codex_turn(state, &mut env, &key, judging, is_swarm_worker)
        })
        .transpose()?;
    let mut acp_home = (!sandboxed && matches!(runtime, "antigravity" | "opencode" | "qwen"))
        .then(|| {
            super::acp_home::prepare_turn(state, runtime, &mut env, &key, judging, is_swarm_worker)
        })
        .transpose()?;
    session_environment(state, &mut env, runtime, session, mise, &key)?;
    // On macOS there is no in-sandbox supervisor, so apply the turn's proxy
    // environment here — AFTER `meter_environment` — so `NO_PROXY` keeps the
    // turn's Minarbot endpoint direct while everything else uses the proxy.
    #[cfg(target_os = "macos")]
    if let Some(network) = &sandbox_network {
        for (k, v) in network.environment() {
            env.insert(k.to_owned(), v);
        }
    }
    let secrets = turn_secrets(state, &token, meter.as_ref(), instance_id)?;
    let sandbox_origin = sandbox_network
        .as_ref()
        .map(crate::harness::sandbox::network::Network::origin);
    let live = super::background::Live::default();
    let known = secrets.clone();
    let interrupted = |failure| live.interrupted(state, turn_id, &known, failure);
    let host_shell = if judging || memory || !binding.write {
        None
    } else {
        super::approval::host_shell_mode(state, &turn, &profile)?
    };
    let operation = |clock| {
        execute(
            TurnContext {
                state,
                turn: &turn,
                profile: &profile,
                runtime,
                model,
                messages,
                phase,
                call,
                token: &token,
                binding: &binding,
                saved,
                secrets,
                model_options: model_options.clone(),
                meter: meter.as_ref(),
                memory,
                judging,
                sandboxed,
                live: live.clone(),
                host_shell,
                sandbox_origin: sandbox_origin.clone(),
            },
            Launch {
                executable: executable.as_deref(),
                env,
                args: instance_args.clone(),
                antigravity_account: crate::harness::antigravity::Account::from_environment(
                    &instance_environment,
                ),
                sandbox_home: sandbox_home.clone(),
                sandbox_network,
            },
            clock,
        )
    };
    // Dropping execute flushes partial output and schedules the ACP cancel. The turn worker
    // awaits that cleanup before releasing its slot.
    let result = if memory {
        let ms = state.config.data.timeout.unwrap_or(90_000).min(90_000);
        tokio::time::timeout(Duration::from_millis(ms), operation(None))
            .await
            .unwrap_or_else(|_| Err(error(502, "Memory engine timed out.")))
    } else if let Some(ms) = state.config.data.timeout {
        tokio::time::timeout(Duration::from_millis(ms), operation(None)).await.map_err(|_|error(502,"Agent engine timed out. Check workspace changes before retrying; this turn was not replayed.")).map_err(&interrupted)?
    } else {
        let active = config::ActiveClock::new(state, turn_id)?;
        let result = tokio::select! {
            biased;
            failure = active.clock.expired() => return Err(interrupted(failure)),
            result = operation(Some(active.clock.clone())) => result,
            never = super::stall::watch(state, turn_id, &active.clock) => match never {},
        };
        if result.is_ok() {
            super::stall::settle(state, turn_id);
        }
        result
    };
    let result = result.map_err(interrupted);
    let result = metered(state, turn_id, meter.as_ref(), result)?;
    drop(meter);
    if codex_home
        .as_mut()
        .is_some_and(|home| home.settle().is_err())
    {
        eprintln!("[server] Codex isolated home could not return a refreshed sign-in");
    }
    drop(codex_home);
    if acp_home.as_mut().is_some_and(|home| home.settle().is_err()) {
        eprintln!("[server] ACP isolated home could not return a refreshed sign-in");
    }
    drop(acp_home);
    if memory && result.is_err() {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection.execute(
            "UPDATE provider_calls SET status='failed',finished=? WHERE seq=? AND status='pending'",
            rusqlite::params![data::iso(&db.connection, state.config.now())?, call],
        )?;
    }
    if let Some(lease) = lease.as_mut().filter(|lease| lease.external) {
        bridge(state, "revoke", json!({"id":lease.id})).await?;
        lease.external = false;
    }
    result.map(Some)
}

/// Reads the turn, its agent and the folder the harness works in.
fn load(
    state: &AppState,
    turn_id: &str,
    phase: &str,
    memory: bool,
    judge_home: &mut Option<process::ProbeHome>,
) -> Result<(Value, Value, WorkspaceConfig)> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    if memory {
        turns::memory::completion_agent(db, turn_id, phase)?;
    }
    let turn = one(
        db,
        "SELECT * FROM turns WHERE id=? AND (? OR status IN('queued','running') AND paused=0)",
        rusqlite::params![turn_id, memory],
    )?
    .ok_or_else(|| error(409, "Task has stopped."))?;
    let profile = agents::read(db, string(&turn, "agent"))?;
    if judge_home.is_none() && turns::profile::setup(db, &turn)? {
        *judge_home = Some(process::ProbeHome::new().map_err(|_| Failure::storage())?);
    }
    let binding = if let Some(home) = judge_home.as_ref() {
        crate::config::WorkspaceConfig {
            agent: string(&turn, "agent").into(),
            directory: home.0.clone(),
            write: false,
            managed: false,
        }
    } else if let Some(ws) = turns::harness::workspace(state, db, &turn)? {
        ws
    } else {
        let is_openai =
            data::provider_instances::instance_from_db(db, string(&profile, "provider_instance"))?
                .is_some_and(|row| string(&row, "kind") == data::provider_instances::openai::KIND);
        if !is_openai {
            return Err(error(403, "Agent engine requires a host workspace folder."));
        }
        let home = process::ProbeHome::new().map_err(|_| Failure::storage())?;
        let dir = home.0.clone();
        *judge_home = Some(home);
        crate::config::WorkspaceConfig {
            agent: string(&turn, "agent").into(),
            directory: dir,
            write: false,
            managed: false,
        }
    };
    if string(&profile, "provider_instance").is_empty() {
        return Err(error(
            503,
            "Choose a provider instance before starting this task.",
        ));
    }
    Ok((turn, profile, binding))
}

/// The key of this agent's harness home for the conversation and runtime.
fn home_key(
    turn: &Value,
    conversation: &str,
    runtime: &str,
    binding: &WorkspaceConfig,
    memory: bool,
    judging: bool,
    sandboxed: bool,
) -> String {
    json!([
        turn["agent"],
        if memory {
            "memory"
        } else if judging {
            "goal-judge"
        } else {
            conversation
        },
        runtime,
        (!judging).then_some(&binding.directory),
        sandboxed
    ])
    .to_string()
}

/// What a harness home was made from; a change makes a new home.
fn home_fingerprint(
    instance: &Option<data::provider_instances::LaunchConfig>,
    instance_id: &str,
    model: &str,
) -> Result<String> {
    let fingerprint = if let Some(instance) = instance {
        json!([
            "instance",
            instance_id,
            instance.0,
            instance.1,
            instance.2,
            instance.3,
            model
        ])
    } else {
        return Err(error(
            503,
            "Choose a provider instance before starting this task.",
        ));
    }
    .to_string();
    Ok(fingerprint)
}

/// The harness environment before metering: the configured variables, the
/// agent's environment values and the provider instance's environment.
fn environment(
    state: &AppState,
    turn: &Value,
    turn_id: &str,
    judging: bool,
    instance_environment: &HashMap<String, String>,
) -> Result<HashMap<String, String>> {
    let mut env = state.config.harness.environment.clone();
    if !judging {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        env.extend(data::environment::values(
            state,
            &guard.connection,
            turn_id,
            string(turn, "agent"),
        )?);
    }
    env.extend(instance_environment.clone());
    Ok(env)
}

/// Points the provider client at the in-process meter.
fn meter_environment(env: &mut HashMap<String, String>, meter: &Handle<'_>, runtime: &str) {
    if runtime == "claude" {
        env.insert("ANTHROPIC_BASE_URL".into(), meter.url.clone());
    }
    // Provider clients must reach the in-process meter directly.
    env.insert("NO_PROXY".into(), "*".into());
    env.insert("no_proxy".into(), "*".into());
}

/// Passes the agent's remaining tool budget to the harness.
fn tool_budget(
    state: &AppState,
    profile: &Value,
    turn_id: &str,
    env: &mut HashMap<String, String>,
) -> Result<()> {
    if let Some(tool_budget) = profile["tool_budget"].as_i64() {
        // A continuation (question answer, restart) keeps the attempt's
        // budget; resume and reassign reset `tool_budget_used` first.
        let used = {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            one(
                &guard.connection,
                "SELECT tool_budget_used FROM turns WHERE id=?",
                [turn_id],
            )?
            .and_then(|row| row["tool_budget_used"].as_i64())
            .unwrap_or(0)
        };
        env.insert(
            "MINARBOT_TOOL_BUDGET".into(),
            (tool_budget - used).max(0).to_string(),
        );
    }
    Ok(())
}

/// Whether the harness home for `key` still matches `fingerprint`. With
/// private homes, makes a new home when it does not.
async fn home_matches(
    state: &AppState,
    binding: &WorkspaceConfig,
    runtime: &str,
    key: &str,
    fingerprint: String,
    sandboxed: bool,
    env: &mut HashMap<String, String>,
) -> Result<(bool, Option<std::path::PathBuf>)> {
    let mut homes = state.config.harness.homes.lock().await;
    let same_home = homes.get(key).is_some_and(|h| h.fingerprint == fingerprint);
    let mut sandbox_path = None;
    if sandboxed {
        if !same_home {
            let root =
                config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
            if std::iter::once(binding)
                .chain(&state.config.workspaces)
                .any(|workspace| {
                    root.starts_with(&workspace.directory) || workspace.directory.starts_with(&root)
                })
            {
                return Err(error(409, "Harness homes must be outside working folders."));
            }
            homes.remove(key);
            homes.insert(
                key.to_owned(),
                crate::harness::sandbox::prepare_home(&root, runtime, env, fingerprint)?,
            );
        }
        let home = homes.get(key).ok_or_else(Failure::storage)?;
        sandbox_path = Some(home.path.clone());
        env.extend(home.environment.clone());
    }
    Ok((same_home, sandbox_path))
}

/// Marks the turn running and records the pending provider call. Returns
/// the call's sequence number.
fn start_call(
    state: &AppState,
    turn: &Value,
    turn_id: &str,
    model: &str,
    phase: &str,
    runtime: &str,
    memory: bool,
) -> Result<i64> {
    let call = {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        if memory {
            turns::memory::completion_agent(&db.connection, turn_id, phase)?;
        } else if db.connection.execute("UPDATE turns SET status='running',started_at=coalesce(started_at,?) WHERE id=? AND status IN('queued','running') AND paused=0",rusqlite::params![data::iso(&db.connection,state.config.now())?,turn_id])? == 0 {
            return Err(process::stopped());
        }
        db.connection.execute("INSERT INTO provider_calls(turn,agent,model,origin,purpose,phase,family,account,status,created) VALUES(?,?,?,'local-harness',?,? ,?,'','pending',?)",rusqlite::params![turn_id,turn["agent"].as_str(),if model.is_empty(){label(runtime)}else{model},if phase=="routing"{"routing"}else{"completion"},phase,runtime,data::iso(&db.connection,state.config.now())?])?;
        if !memory {
            state.events.turn(&db.connection, turn_id)?;
        }
        db.connection.last_insert_rowid()
    };
    if !memory {
        state.turns.mark_started(turn_id);
    }
    Ok(call)
}

/// Mints the turn's MCP session. Returns its lease and token; private
/// completions get neither.
async fn mcp_session(
    state: &AppState,
    turn: &Value,
    turn_id: &str,
    judging: bool,
) -> Result<(Option<Lease>, String)> {
    let external = if !judging && state.config.harness.test_harness_bridge.is_some() {
        bridge(
            state,
            "mint",
            json!({"agent":turn["agent"],"turn":turn_id,"scopes":["orchestration"],"ttlMs":120000}),
        )
        .await?
    } else {
        Value::Null
    };
    let (id, token) = if judging {
        (String::new(), String::new())
    } else if external.is_null() {
        crate::mcp::mint_session(state, string(turn, "agent"), turn_id)?
    } else {
        (
            string(&external, "id").to_owned(),
            string(&external, "token").to_owned(),
        )
    };
    if !judging && !external.is_null() {
        crate::mcp::register_external_session(state, &id, &token, string(turn, "agent"), turn_id)?;
    }
    if !judging && (id.is_empty() || token.is_empty() || token.len() > 4096) {
        return Err(error(
            502,
            "Minarbot MCP issuer returned an invalid session.",
        ));
    }
    let lease = (!judging).then(|| Lease {
        state: state.clone(),
        id,
        external: !external.is_null(),
    });
    Ok((lease, token))
}

/// Adds the MCP session (its token and URL, none for a private
/// completion), runtime and mise variables to the environment.
fn session_environment(
    state: &AppState,
    env: &mut HashMap<String, String>,
    runtime: &str,
    session: Option<(&str, String)>,
    mise: bool,
    key: &str,
) -> Result<()> {
    if let Some((token, url)) = session {
        if runtime == "claude" {
            env.insert(
                "MCP_TOOL_TIMEOUT".into(),
                ((crate::files::components::FORM_WAIT_SECONDS + 10) * 1000).to_string(),
            );
        }
        env.insert("MINARBOT_MCP_TOKEN".into(), token.to_owned());
        env.insert("MINARBOT_MCP_URL".into(), url);
    }
    if mise {
        // mise records trust in its state dir. A turn on the owner's HOME keeps
        // that HOME, where device sign-ins such as Claude's live, and gets a
        // private mise state dir per binding so the owner's state is untouched.
        if !env.contains_key("HOME") {
            use sha2::{Digest, Sha256};
            let root =
                config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
            let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
            let mise_state = root
                .join(format!("mise-{}", &digest[..16]))
                .join(".local/state/mise");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&mise_state)
                .map_err(|_| Failure::storage())?;
            env.insert(
                "MISE_STATE_DIR".into(),
                mise_state.to_string_lossy().into_owned(),
            );
        }
        process::configure_mise(env);
    }
    Ok(())
}

/// Every value redacted from the harness output and logs.
fn turn_secrets(
    state: &AppState,
    token: &str,
    meter: Option<&Handle<'_>>,
    instance_id: &str,
) -> Result<Vec<String>> {
    let instance_secrets = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        data::provider_instances::secret_environment_values(state, &guard.connection, instance_id)?
    };
    let mut secrets = vec![token.to_owned()];
    secrets.extend(meter.map(|meter| meter.secret().to_owned()));
    secrets.extend(instance_secrets);
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        secrets.extend(crate::mcp::secrets::project(
            state,
            &guard.connection,
            None,
        )?);
        secrets.extend(crate::computer::vault::redactions(
            state,
            &guard.connection,
        )?);
    }
    Ok(secrets)
}

/// The call result after metering: a meter failure wins, and a metered call
/// that failed while its turn was queued again reports that the turn stopped.
fn metered(
    state: &AppState,
    turn_id: &str,
    meter: Option<&Handle<'_>>,
    result: Result<String>,
) -> Result<Result<String>> {
    let result = if let Some(failure) = meter.and_then(|meter| meter.failure()) {
        Err(failure)
    } else if meter.is_some() && result.is_err() {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        // A tool can park the turn before the CLI's next POST. Preserve the
        // queue even if a local decision already cleared the paused flag.
        if exists(
            &db.connection,
            "SELECT 1 FROM turns WHERE id=? AND status='queued'",
            [turn_id],
        )? {
            Err(error(409, "Turn stopped."))
        } else {
            result
        }
    } else {
        result
    };
    Ok(result)
}
