//! `engine-smoke --record`: the turns the test kit's fakes are held to,
//! run against a real engine through [`super::shim`], then scrubbed.

use super::{check, id, scrub, shim, App, REPLY};
use crate::Result;
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A 64x64 red PNG: some engines refuse an image much smaller.
const IMAGE: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x02, 0x00, 0x00, 0x00, 0x25, 0x0b, 0xe6,
    0x89, 0x00, 0x00, 0x00, 0x4b, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xcf, 0x41, 0x09, 0x00,
    0x00, 0x08, 0x00, 0xb1, 0xeb, 0x5f, 0x5a, 0x23, 0xf8, 0x16, 0x06, 0x2b, 0xb0, 0xa6, 0x5e, 0x4b,
    0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40,
    0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40,
    0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0xe0, 0xb2,
    0xa9, 0xdc, 0xf0, 0xe2, 0x60, 0xe8, 0xb9, 0xf7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

/// A reply that leaves a command running. The outcome is computed, so quoting
/// the command does not pass for it.
const BACKGROUND: &str = "[background] With your own shell tool, not Minarbot's run_shell, start \
    `sleep 12; echo BUILD-$((7300+19))` as a background command: Bash with run_in_background and \
    dangerouslyDisableSandbox, exec_command with yield_time_ms 1000, or run_command with a short \
    wait. Do not wait for it or check on it. As soon as it has started, give WAITING as your final \
    answer and end your turn there. You will get its outcome afterwards; only then reply with \
    exactly what it printed.";

/// The command an engine is installed as.
fn command_name(kind: &str) -> &str {
    match kind {
        "antigravity" => "agy",
        other => other,
    }
}

/// The real engine on this machine's `PATH`.
fn real_engine(kind: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    std::env::split_paths(&path)
        .chain([home.join(".local/bin")])
        .map(|directory| directory.join(command_name(kind)))
        .find(|path| path.is_file())
        .ok_or_else(|| format!("{kind} is not on PATH").into())
}

/// Records every scenario for `kind` into `out`.
pub fn engine(app: &App, _root: &Path, kind: &str, _seeded: &str, out: &Path) -> Result<()> {
    let logs = app.data.path().join(format!("engine-logs-{kind}"));
    fs::create_dir_all(&logs)?;
    let real = real_engine(kind)?;
    let shim_script = app.data.path().join(format!("{kind}-shim"));
    fs::write(
        &shim_script,
        format!(
            "#!/bin/sh\nexec '{}' engine-shim \"{}/$(date +%s%N)-$$.jsonl\" '{}' \"$@\"\n",
            std::env::current_exe()?.display(),
            logs.display(),
            real.display()
        ),
    )?;
    fs::set_permissions(&shim_script, fs::Permissions::from_mode(0o755))?;
    let instance = format!("{kind}-record");
    app.post(
        "/api/provider-instances",
        json!({"id": id(), "instanceId": instance, "kind": kind, "displayName": instance,
            "enabled": true, "binaryPath": shim_script}),
    )?;
    let agent = app.agent(&instance, json!({}))?;
    let mut scenarios = Vec::new();

    let turn = app.turn(
        &agent,
        &format!("[start] Run the shell command `echo minarbot-engine-smoke`, then reply with exactly {REPLY}."),
        &[],
    )?;
    check(&command_turn(app, &agent, &turn, "echo minarbot-engine-smoke")?.0)?;
    scenarios.push("start");

    let turn = app.turn(&agent, "[resume] Reply with exactly AGAIN.", &[])?;
    expect_done(&app.settle(&agent, &turn)?, "resume")?;
    scenarios.push("resume");

    let image = app.upload(&agent, "red.png", IMAGE.to_vec())?;
    let turn = app.turn(
        &agent,
        "[image] What is the main color of the attached image? Reply with one word.",
        &[image],
    )?;
    let answer = app.settle(&agent, &turn)?;
    expect_done(&answer, "image")?;
    if !answer["reply"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .contains("red")
    {
        return Err(format!(
            "image: the engine did not read the image: {}",
            answer["reply"]
        )
        .into());
    }
    scenarios.push("image");

    // The engine replies while its command runs, then again with the outcome.
    let turn = app.turn(&agent, BACKGROUND, &[])?;
    let (answer, _) = command_turn(app, &agent, &turn, "sleep 12; echo BUILD-$((7300+19))")?;
    expect_done(&answer, "background")?;
    if !answer["reply"]
        .as_str()
        .unwrap_or_default()
        .contains("BUILD-7319")
    {
        return Err(format!(
            "background: the turn ended without the command's outcome: {}",
            answer["reply"]
        )
        .into());
    }
    scenarios.push("background");

    let asking = app.agent(
        &instance,
        json!({"modelOptions": {"permissionMode": "ask"}}),
    )?;
    let turn = app.turn(
        &asking,
        "[approval] Run the shell command `curl -sI https://example.com`, then reply with exactly DONE.",
        &[],
    )?;
    let (answer, allowed) = command_turn(app, &asking, &turn, "curl -sI https://example.com")?;
    if allowed > 0 {
        expect_done(&answer, "approval")?;
        if !answer["reply"]
            .as_str()
            .unwrap_or_default()
            .contains("DONE")
        {
            return Err(format!(
                "approval: the command did not run after the approval: {} (cards {})",
                answer["reply"], answer["harnessApprovals"]
            )
            .into());
        }
        scenarios.push("approval");
    } else {
        println!("{kind}: no approval was asked for; the approval scenario is not recorded.");
    }

    let turn = app.turn(
        &agent,
        "[cancel] Run the shell command `sleep 120`, then reply with exactly DONE.",
        &[],
    )?;
    // The engine has taken the turn and started its command before the stop.
    app.until(&agent, &turn, |row| row["status"] != "queued")?;
    std::thread::sleep(Duration::from_secs(8));
    let stopped = app.post(
        &format!("/api/agents/{agent}/turns/{turn}/cancel"),
        json!({"id": id()}),
    );
    let cancelled = app.settle(&agent, &turn)?;
    if stopped.is_err() || cancelled["status"] != "cancelled" {
        println!(
            "{kind}: the turn ended {} before the stop; the cancel scenario is not recorded.",
            cancelled["status"]
        );
    } else {
        scenarios.push("cancel");
        // The cancelled engine process has stopped writing before it is read.
        std::thread::sleep(Duration::from_secs(2));
    }

    fs::create_dir_all(out)?;
    let recorded = read_logs(&logs)?;
    let scrubber = scrub::Scrubber::new(app.data.path())?;
    for scenario in &scenarios {
        let log = pick(&recorded, scenario)
            .ok_or_else(|| format!("{kind}: no engine process for [{scenario}]"))?;
        write(&scrubber, &out.join(format!("{scenario}.jsonl")), log)?;
    }
    let resume = pick(&recorded, "resume").ok_or("no resume process")?;
    let missing = missing_session(kind, &real, resume, &logs)?;
    write(&scrubber, &out.join("missing-session.jsonl"), &missing)?;
    println!(
        "{kind}: recorded {} scenarios into {}.",
        scenarios.len() + 1,
        out.display()
    );
    Ok(())
}

fn ended(row: &Value) -> bool {
    ["done", "failed", "cancelled"].contains(&row["status"].as_str().unwrap_or(""))
}

/// The approval the turn waits for, if any.
fn open_card(row: &Value) -> Option<&Value> {
    row["harnessApprovals"]
        .as_array()?
        .iter()
        .find(|card| card["state"] == "approval")
}

/// Even a personal agent can need approval to run a command on the host.
/// An engine can ask again when it retries outside its sandbox. Approve
/// just the literal command requested by this scenario, once per card.
pub(super) fn command_turn(
    app: &App,
    agent: &str,
    turn: &str,
    expected: &str,
) -> Result<(Value, usize)> {
    let mut allowed = 0;
    loop {
        let row = app.until(agent, turn, |row| ended(row) || open_card(row).is_some())?;
        let Some(card) = open_card(&row) else {
            return Ok((row, allowed));
        };
        if card["kind"] != "command" || card["command"] != expected || allowed >= 4 {
            return Err(format!("Unexpected or repeated approval for {expected}").into());
        }
        let approval = card["id"].as_str().ok_or("missing approval id")?;
        app.post(
            &format!("/api/agents/{agent}/turns/{turn}/harness-approvals/{approval}"),
            json!({"id": id(), "revision": card["revision"], "decision": "allow"}),
        )?;
        allowed += 1;
    }
}

fn expect_done(turn: &Value, scenario: &str) -> Result<()> {
    if turn["status"] != "done" {
        return Err(format!("{scenario}: turn {} {}", turn["status"], turn["error"]).into());
    }
    Ok(())
}

/// Each engine process's log, in start order.
fn read_logs(directory: &Path) -> Result<Vec<Vec<Value>>> {
    let mut paths: Vec<_> = fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            Ok(fs::read_to_string(path)?
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect())
        })
        .collect()
}

/// The first process the server sent `[scenario]` to (later ones are
/// background work such as titles, which quote the conversation).
fn pick<'a>(logs: &'a [Vec<Value>], scenario: &str) -> Option<&'a Vec<Value>> {
    let marker = format!("[{scenario}]");
    logs.iter().find(|log| {
        log.iter().any(|entry| {
            (entry["dir"] == "in" && entry["line"].as_str().is_some_and(|l| l.contains(&marker)))
                || entry["args"].to_string().contains(&marker)
        })
    })
}

/// Replays the resumed turn's start against the real engine with a session
/// id the engine never saw.
fn missing_session(kind: &str, real: &Path, resume: &[Value], logs: &Path) -> Result<Vec<Value>> {
    let unknown = uuid::Uuid::new_v4().to_string();
    let mut args: Vec<String> = resume
        .first()
        .and_then(|header| header["args"].as_array())
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let inputs: Vec<Value> = resume
        .iter()
        .filter(|entry| entry["dir"] == "in")
        .filter_map(|entry| serde_json::from_str(entry["line"].as_str()?).ok())
        .collect();
    let mut lines = Vec::new();
    let until: Box<dyn Fn(&Value) -> bool + Send>;
    match kind {
        "claude" => {
            let at = args
                .iter()
                .position(|arg| arg == "--resume")
                .ok_or("the resumed Claude turn has no --resume")?;
            args[at + 1] = unknown;
            for input in inputs {
                let user = input["type"] == "user";
                lines.push(input.to_string());
                if user {
                    break;
                }
            }
            until = Box::new(|value| value["type"] == "result");
        }
        _ => {
            let method = if kind == "codex" {
                "thread/resume"
            } else {
                "session/load"
            };
            let mut found = None;
            for mut input in inputs {
                let resuming = input["method"] == method
                    || kind != "codex" && input["method"] == "session/resume";
                if resuming {
                    let field = if kind == "codex" {
                        "threadId"
                    } else {
                        "sessionId"
                    };
                    input["params"][field] = json!(unknown);
                    found = Some(input["id"].clone());
                }
                lines.push(input.to_string());
                if resuming {
                    break;
                }
            }
            let request =
                found.ok_or_else(|| format!("the resumed {kind} turn sent no {method}"))?;
            until = Box::new(move |value| value["id"] == request);
        }
    }
    let log = logs.join("missing-session.log");
    let started = Instant::now();
    shim::run(&log, real, &args, Some((lines, until)))?;
    if started.elapsed() > Duration::from_secs(80) {
        println!("{kind}: the engine never answered the unknown session.");
    }
    Ok(fs::read_to_string(&log)?
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Writes one scrubbed exchange: an `args` line, then `in`/`out` lines with
/// the milliseconds since the engine started.
fn write(scrubber: &scrub::Scrubber, path: &Path, log: &[Value]) -> Result<()> {
    let start = log
        .first()
        .and_then(|entry| entry["t"].as_u64())
        .unwrap_or(0);
    let mut text = String::new();
    for entry in log {
        let at = entry["t"].as_u64().unwrap_or(start).saturating_sub(start);
        let line = if entry["dir"] == "args" {
            json!({"dir": "args", "args": scrubber.value(entry["args"].clone())})
        } else {
            let raw = entry["line"].as_str().unwrap_or_default();
            let message = match serde_json::from_str::<Value>(raw) {
                Ok(value) => scrubber.value(value),
                Err(_) => Value::String(scrubber.text(raw)),
            };
            json!({"dir": entry["dir"], "ms": at, "message": message})
        };
        text.push_str(&line.to_string());
        text.push('\n');
    }
    scrubber.verify(&text, path)?;
    fs::write(path, text)?;
    Ok(())
}
