//! The server's engine parsers over recorded sessions of the real engines.
//!
//! `cargo xtask engine-smoke --record` records what Codex, Claude Code and
//! Antigravity wrote on their standard streams in each scenario (see
//! `crates/minarbot-testkit/recordings`). Here a recording replays as the
//! engine: a script answers each line Minarbot writes with the lines the
//! engine wrote after that line. The turn asks for the recorded model and
//! resumes the recorded session, Minarbot must answer each of the engine's
//! requests as it did then, and the turn must end as it did.

use super::run::run;
use super::sessions::SESSION_MISSING;
use crate::harness::process;
use crate::{data, turns, AppState};
use serde_json::{json, Value};
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt, path::Path, sync::Arc};
use tokio::time::{sleep, Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn ensure(holds: bool, message: impl FnOnce() -> String) -> Result<()> {
    if holds {
        Ok(())
    } else {
        Err(message().into())
    }
}

/// The launch arguments and the lines of `<engine>/<scenario>.jsonl`.
fn recording(engine: &str, scenario: &str) -> Result<(Vec<String>, Vec<Value>)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../minarbot-testkit/recordings")
        .join(engine)
        .join(format!("{scenario}.jsonl"));
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = text
        .lines()
        .filter(|line| !line.is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let args = match lines.first() {
        Some(header) if header["dir"] == "args" => {
            serde_json::from_value(lines.remove(0)["args"].take())?
        }
        _ => Vec::new(),
    };
    Ok((args, lines))
}

/// The messages Minarbot wrote in the recorded run.
fn sent(lines: &[Value]) -> impl Iterator<Item = &Value> {
    lines
        .iter()
        .filter(|line| line["dir"] == "in")
        .map(|line| &line["message"])
}

/// The session the recorded run resumed, if it resumed one.
fn resumed(args: &[String], lines: &[Value]) -> Option<String> {
    if let Some(at) = args.iter().position(|arg| arg == "--resume") {
        return args.get(at + 1).cloned();
    }
    sent(lines).find_map(|message| {
        match message["method"].as_str()? {
            "thread/resume" => message["params"]["threadId"].as_str(),
            "session/load" => message["params"]["sessionId"].as_str(),
            _ => None,
        }
        .map(str::to_owned)
    })
}

/// Minarbot's answers to the engine's requests, by request id.
fn answers<'a>(messages: impl Iterator<Item = &'a Value>) -> BTreeMap<String, Value> {
    messages
        .filter_map(|message| {
            if message["type"] == "control_response" {
                let response = &message["response"];
                return Some((
                    response["request_id"].to_string(),
                    response["response"].clone(),
                ));
            }
            let answer = message.get("result").or_else(|| message.get("error"))?;
            (message.get("method").is_none()).then(|| (message["id"].to_string(), answer.clone()))
        })
        .collect()
}

/// A shell script that plays the engine's side of `lines`: before each line
/// Minarbot wrote it reads one line and keeps it in `received`, and it writes
/// what the engine wrote in between unchanged.
fn replay_script(lines: &[Value], received: &Path) -> String {
    fn flush(script: &mut String, batch: &mut Vec<String>) {
        if batch.is_empty() {
            return;
        }
        script.push_str("cat <<'MINARBOT_REPLAY'\n");
        for line in batch.drain(..) {
            script.push_str(&line);
            script.push('\n');
        }
        script.push_str("MINARBOT_REPLAY\n");
    }
    let keep = format!("printf '%s\\n' \"$line\" >> '{}'\n", received.display());
    let mut script = String::from("#!/bin/sh\n");
    let mut batch = Vec::new();
    for line in lines {
        match line["dir"].as_str() {
            Some("in") => {
                flush(&mut script, &mut batch);
                script.push_str("read -r line || exit 0\n");
                script.push_str(&keep);
            }
            Some("out") => batch.push(match &line["message"] {
                Value::String(text) => text.clone(),
                message => message.to_string(),
            }),
            _ => {}
        }
    }
    flush(&mut script, &mut batch);
    script.push_str("while read -r line; do :; done\n");
    script
}

/// Recorded engines may ask to leave the sandbox. Answer the specific
/// command in the recording as the owner would, without a permanent grant.
fn answer_card(state: &AppState, scenario: &str) -> Result<()> {
    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let Some(card) = data::one(
        &db.connection,
        "SELECT id,kind,command,revision FROM harness_approvals WHERE turn='turn' AND state='approval' LIMIT 1",
        [],
    )
    .map_err(|failure| failure.message)? else {
        return Ok(());
    };
    let expected = match scenario {
        "background" => "sleep 12; echo BUILD-$((7300+19))",
        "approval" => "curl -sI https://example.com",
        "start" => "echo minarbot-engine-smoke",
        _ => return Err(format!("unexpected approval in {scenario}").into()),
    };
    ensure(
        card["kind"] == "command" && card["command"] == expected,
        || format!("unexpected {scenario} approval: {card}"),
    )?;
    let id = card["id"].as_str().ok_or("missing approval id")?;
    turns::shell::decide(
        &db.connection,
        "turn",
        id,
        &json!({"id":id,"revision":card["revision"],"decision":"allow"}),
    )
    .map_err(|failure| failure.message)?;
    Ok(())
}

/// Runs one answer of `kind` against the replayed `scenario` and returns its
/// result with the turn's finished tool steps. Fails when Minarbot answered
/// one of the engine's requests otherwise than in the recorded run.
async fn replay(
    kind: &str,
    scenario: &str,
    prompt: &str,
) -> Result<(
    std::result::Result<Option<String>, crate::web::Failure>,
    i64,
)> {
    let (args, lines) = recording(kind, scenario)?;
    let scratch = process::ProbeHome::new()?;
    let workspace = scratch.0.join("workspace");
    std::fs::create_dir(&workspace)?;
    let executable = scratch.0.join("engine");
    let received = scratch.0.join("received.jsonl");
    std::fs::write(&executable, replay_script(&lines, &received))?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
    let mut config: crate::config::Config = serde_json::from_value(json!({
        "database": scratch.0.join("state.sqlite"),
        "workspaces": [{"agent": "agent", "directory": workspace, "write": true}]
    }))?;
    config.data.turn_idle_timeout_ms = Some(20_000);
    config.data.validate()?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::files::init(&database.connection)?;
    data::initialize(&database)?;
    turns::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::connectors::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::automation::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::harness::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::mcp::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::computer::initialize(&database.connection)?;
    database.connection.execute(
        "INSERT INTO provider_instances(id,kind,display_name,binary_path) VALUES(?1,?1,'Engine',?2)",
        rusqlite::params![kind, executable.to_string_lossy()],
    )?;
    database.connection.execute(
        "INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('agent','Test','','',?,'{}')",
        [kind],
    )?;
    database.connection.execute(
        "INSERT INTO turns(id,agent,text,status,created) VALUES('turn','agent',?,'running','')",
        [prompt],
    )?;
    if let Some(session) = resumed(&args, &lines) {
        database.connection.execute(
            "INSERT INTO harness_sessions VALUES('agent','direct',?,?,?)",
            rusqlite::params![kind, workspace.to_string_lossy(), session],
        )?;
    }
    // The turn asks for the model the recorded run asked for, so Minarbot
    // sends the requests it sent then.
    let model = args
        .iter()
        .position(|arg| arg == "--model")
        .and_then(|at| args.get(at + 1))
        .map(String::as_str)
        .or_else(|| {
            sent(&lines)
                .find(|message| message["method"] == "session/set_model")
                .and_then(|message| message["params"]["modelId"].as_str())
        })
        .unwrap_or_default();
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        trial_pending: Arc::default(),
    };
    let messages = [json!({"role": "user", "content": prompt})];
    let answer = run(&state, "turn", model, &messages, "answer", false);
    let deadline = sleep(Duration::from_secs(30));
    tokio::pin!(answer, deadline);
    let result = loop {
        tokio::select! {
            result = &mut answer => break result,
            _ = sleep(Duration::from_millis(20)) => answer_card(&state, scenario)?,
            _ = &mut deadline => return Err(format!("{kind} {scenario}: engine replay timed out").into()),
        }
    };
    let text = std::fs::read_to_string(&received).unwrap_or_default();
    let written: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let answered = answers(written.iter());
    for (id, recorded) in answers(sent(&lines)) {
        ensure(answered.get(&id) == Some(&recorded), || {
            format!(
                "{kind} {scenario}: request {id} was answered {:?}, the recorded run answered {recorded}",
                answered.get(&id)
            )
        })?;
    }
    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let steps: i64 = db.connection.query_row(
        "SELECT count(*) FROM harness_steps WHERE turn='turn' AND state='completed'",
        [],
        |row| row.get(0),
    )?;
    Ok((result, steps))
}

/// A replayed answer that ended as the recorded one did.
async fn answered(kind: &str, scenario: &str, prompt: &str) -> Result<(String, i64)> {
    let (result, steps) = replay(kind, scenario, prompt).await?;
    let reply = result
        .map_err(|failure| format!("{kind} {scenario}: {}", failure.message))?
        .ok_or_else(|| format!("{kind} {scenario}: no reply"))?;
    Ok((reply, steps))
}

#[tokio::test]
async fn recorded_codex_turns_parse_as_the_engine_answered() -> Result<()> {
    recorded_turns("codex").await
}

#[tokio::test]
async fn recorded_claude_turns_parse_as_the_engine_answered() -> Result<()> {
    recorded_turns("claude").await
}

#[tokio::test]
async fn recorded_antigravity_turns_parse_as_the_engine_answered() -> Result<()> {
    recorded_turns("antigravity").await
}

async fn recorded_turns(kind: &str) -> Result<()> {
    let (reply, steps) = answered(kind, "start", "[start] Run a command.").await?;
    ensure(reply.contains("SMOKE-OK"), || {
        format!("{kind} start reply: {reply}")
    })?;
    ensure(steps >= 1, || {
        format!("{kind} start: no finished command step")
    })?;

    let (reply, _) = answered(kind, "resume", "[resume] Reply again.").await?;
    ensure(reply.contains("AGAIN"), || {
        format!("{kind} resume reply: {reply}")
    })?;

    let (reply, _) = answered(kind, "image", "[image] Name the color.").await?;
    ensure(reply.to_lowercase().contains("red"), || {
        format!("{kind} image reply: {reply}")
    })?;

    let (reply, steps) = answered(kind, "background", "[background] Build.").await?;
    ensure(reply.contains("BUILD-7319"), || {
        format!("{kind} background reply: {reply}")
    })?;
    ensure(steps >= 1, || {
        format!("{kind} background: no finished command step")
    })?;

    let (reply, steps) = answered(kind, "approval", "[approval] Run curl.").await?;
    ensure(reply.contains("DONE"), || {
        format!("{kind} approval reply: {reply}")
    })?;
    ensure(steps >= 1, || {
        format!("{kind} approval: no finished command step")
    })?;

    let (result, _) = replay(kind, "missing-session", "[resume] Again.").await?;
    let failure = result
        .err()
        .ok_or(format!("{kind}: a missing session answered"))?;
    ensure(failure.code == SESSION_MISSING, || {
        format!("{kind}: {}", failure.message)
    })
}
