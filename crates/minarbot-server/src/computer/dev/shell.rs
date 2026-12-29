//! The `computer_shell*` tools: commands inside a Computer in development mode.

use super::super::{
    control,
    desktop::{Desktop, Manager},
    desktop_supervisor::jobs::{Report, Start, State},
    error, Result,
};
use crate::{files::text, web::Failure, AppState};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

const START: &str = "computer_shell";
const STATUS: &str = "computer_shell_status";
const STOP: &str = "computer_shell_stop";
const MAX_WAIT: u64 = 50;
/// What a running command shows; the finished one shows all it kept.
const PREVIEW: usize = 6000;
/// Shorter Environment values are settings, not secrets.
const SECRET: usize = 6;

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(name, START | STATUS | STOP)
}

pub(crate) fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: Value| json!({"type":"function","function":{"name":name,"description":description,"parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}});
    let wait = json!({"type":"integer","minimum":0,"maximum":MAX_WAIT,"description":"Seconds to wait for the command to finish. Default 30."});
    let job = json!({"type":"string","maxLength":40});
    vec![
        tool(
            START,
            "Run a bash command inside your own Computer, a Linux container separate from the owner's machine. Returns the output and exit code, or a job to follow with computer_shell_status when it takes longer. Your home /home/desktop stays between sessions; clone repositories into ~/repos. Git, Rust, Node.js, Python, a C/C++ toolchain and CMake are installed. There is no root: add tools with rustup, cargo, npm -g, pipx or `micromamba install -y -n base -c conda-forge <package>`. The network allows public HTTP and HTTPS only. Git over HTTPS to github.com and gitlab.com uses this project's token by itself: never put a token in a command, file or URL. Push to a work branch.",
            json!({"command":{"type":"string","minLength":1,"maxLength":16000},"cwd":{"type":"string","maxLength":2048,"description":"Working directory; relative to your home, which is the default."},"waitSeconds":wait,"timeoutSeconds":{"type":"integer","minimum":1,"maximum":7200,"description":"The command is ended after this long. Default 1800."}}),
            json!(["command"]),
        ),
        tool(
            STATUS,
            "Read the state and latest output of a Computer command, waiting for it to finish.",
            json!({"job":job,"waitSeconds":wait}),
            json!(["job"]),
        ),
        tool(
            STOP,
            "Stop a running Computer command.",
            json!({"job":job}),
            json!(["job"]),
        ),
    ]
}

fn database<T>(s: &AppState, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let guard = s.database.lock().map_err(|_| Failure::storage())?;
    work(&guard.connection)
}

fn number(args: &Value, name: &str, default: u64, range: (u64, u64)) -> Result<u64> {
    match args.get(name) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|value| (range.0..=range.1).contains(value))
            .ok_or_else(invalid),
    }
}

fn invalid() -> Failure {
    error(400, "Invalid shell arguments. Check the tool parameters.")
}

fn parse(args: &Value) -> Result<Start> {
    // Control characters would grow sixfold on the way into the Computer.
    let plain = |value: &str| {
        !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    };
    let command = args["command"]
        .as_str()
        .filter(|value| !value.trim().is_empty() && value.len() <= 16_000 && plain(value))
        .ok_or_else(invalid)?;
    let cwd = match args.get("cwd") {
        None => "",
        Some(value) => value
            .as_str()
            .filter(|value| value.len() <= 2048 && plain(value))
            .ok_or_else(invalid)?,
    };
    Ok(Start {
        command: command.into(),
        cwd: cwd.strip_prefix("~/").unwrap_or(cwd).into(),
        seconds: number(args, "timeoutSeconds", 1800, (1, 7200))?,
    })
}

async fn ask(desktop: &Desktop, operation: &str, args: &[String]) -> Result<Value> {
    let reply = Manager::request(desktop, operation, args).await?;
    let reply: Value = serde_json::from_slice(&reply).map_err(|_| Failure::storage())?;
    match reply["error"].as_str() {
        Some(message) => Err(error(409, message)),
        None => Ok(reply),
    }
}

async fn report(desktop: &Desktop, operation: &str, job: &str) -> Result<Report> {
    let reply = ask(desktop, operation, &[job.to_owned()]).await?;
    serde_json::from_value(reply).map_err(|_| Failure::storage())
}

pub(crate) async fn run(s: &AppState, turn: &Value, call: &Value, args: &Value) -> Result<Value> {
    let (agent, id) = (text(turn, "agent"), text(turn, "id"));
    let allowed: &[&str] = match text(&call["function"], "name") {
        START => &["command", "cwd", "waitSeconds", "timeoutSeconds"],
        STATUS => &["job", "waitSeconds"],
        _ => &["job"],
    };
    if !crate::files::keys(args, allowed) {
        return Err(invalid());
    }
    let wait = number(args, "waitSeconds", 30, (0, MAX_WAIT))?;
    database(s, |db| {
        if super::project(s, db, id, agent)?.is_none() {
            return Err(error(
                403,
                "Computer runs commands only for a task in a project with a repository.",
            ));
        }
        if crate::swarm::is_worker_read_only(db, id)? {
            return Err(error(403, "Read-only swarm workers cannot run commands."));
        }
        Ok(())
    })?;
    let name = text(&call["function"], "name");
    if name != START {
        let (desktop, job) = find(s, agent, id, text(args, "job"))?;
        if name == STOP {
            report(&desktop, "shell-stop", &job).await?;
        }
        let wait = if name == STOP { 5 } else { wait };
        let result = follow(s, &desktop, &job, wait).await?;
        database(s, |db| {
            crate::turns::harness::journal(db, turn, call, &result)
        })?;
        return Ok(result);
    }
    let start = parse(args)?;
    let (desktop, job) = {
        let gate = s.computer.control_gate(agent)?;
        let _guard = gate.lock().await;
        control::assert_enabled(s, agent)?;
        database(s, |db| {
            control::assert_recoverable(db, id)?;
            if control::control(db, agent, s.config.now())?["mode"] == "user" {
                return Err(error(
                    409,
                    "The user is controlling your computer. Wait until they hand it back.",
                ));
            }
            Ok(())
        })?;
        super::storage::assert_space(&s.computer.root.join(agent))?;
        super::prepare(s, agent, id, call).await?;
        let desktop = s
            .computer
            .get(agent)?
            .ok_or_else(|| error(409, "Computer is not running."))?;
        // Stays when the server stops before the result is known.
        let unknown = json!({"error":"Minarbot stopped before this command's result was known. Inspect the files before running it again."});
        database(s, |db| {
            crate::turns::harness::journal(db, turn, call, &unknown)
        })?;
        let start = serde_json::to_string(&start).map_err(|_| Failure::storage())?;
        let reply = ask(&desktop, "shell-start", &[start]).await;
        let job = match reply {
            Ok(reply) => reply["job"].to_string(),
            Err(failure) => {
                record(s, id, call, &json!({"error":failure.message}))?;
                return Err(failure);
            }
        };
        (desktop, job)
    };
    s.computer
        .dev
        .jobs
        .lock()
        .insert((agent.to_owned(), handle(&desktop, &job)), id.to_owned());
    let result = follow(s, &desktop, &job, wait).await;
    let recorded = match &result {
        Ok(result) => result.clone(),
        Err(failure) => json!({"error":failure.message}),
    };
    record(s, id, call, &recorded)?;
    result
}

fn record(s: &AppState, turn: &str, call: &Value, result: &Value) -> Result<()> {
    database(s, |db| {
        db.execute(
            "UPDATE flow_tool_calls SET result=? WHERE turn=? AND call_id=?",
            params![result.to_string(), turn, text(call, "id")],
        )?;
        Ok(())
    })
}

/// A job's name outside the Computer. A restarted Computer counts from one
/// again, so the name carries the session.
fn handle(desktop: &Desktop, job: &str) -> String {
    format!("{}-{job}", desktop.id.get(..8).unwrap_or_default())
}

/// The session a job runs in, if this task's project may see it.
fn find(s: &AppState, agent: &str, turn: &str, job: &str) -> Result<(Arc<Desktop>, String)> {
    let missing = || {
        error(
            404,
            "This command is not known. The Computer may have restarted since it ran.",
        )
    };
    let project = database(s, |db| super::project(s, db, turn, agent))?;
    let bound = s.computer.dev.binding(agent).map(|session| session.project);
    let desktop = s.computer.get(agent)?.ok_or_else(missing)?;
    let number = job
        .split_once('-')
        .map(|(_, number)| number)
        .filter(|number| {
            project.is_some()
                && bound == project
                && number.parse::<u64>().is_ok()
                && handle(&desktop, number) == job
        })
        .ok_or_else(missing)?
        .to_owned();
    Ok((desktop, number))
}

/// Waits for a job up to `wait` seconds and describes it with its output.
async fn follow(s: &AppState, desktop: &Desktop, job: &str, wait: u64) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    let mut pause = Duration::from_millis(50);
    loop {
        desktop
            .activity
            .store(crate::config::now(), Ordering::SeqCst);
        let state = report(desktop, "shell-status", job).await?.state;
        if state != State::Running || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(1));
    }
    let report = report(desktop, "shell-output", job).await?;
    let secrets = database(s, |db| {
        let mut secrets = crate::mcp::secrets::project(s, db, None)?;
        secrets.retain(|secret| secret.len() >= SECRET);
        secrets.extend(crate::data::provider_instances::redaction_values(s, db)?);
        secrets.extend(super::super::vault::redactions(s, db)?);
        Ok(secrets)
    })?;
    let running = report.state == State::Running;
    let mut output = crate::mcp::secrets::redact(&report.output, &secrets, false);
    if running {
        output = preview(&output);
    }
    let mut result = json!({
        "job":handle(desktop, job),
        "status":report.state,
        "exitCode":report.exit,
        "seconds":report.seconds,
        "output":output,
    });
    if report.omitted > 0 {
        result["note"] = "The middle of the output is left out. Write long output to a file and read parts of it.".into();
    }
    Ok(result)
}

/// The latest complete lines: the line still being printed could end in the
/// first part of a secret.
fn preview(output: &str) -> String {
    let complete = output.rfind('\n').map_or("", |end| &output[..=end]);
    let mut from = complete.len().saturating_sub(PREVIEW);
    while !complete.is_char_boundary(from) {
        from += 1;
    }
    complete[from..].to_owned()
}

/// Whether commands still run, which keeps an idle Computer on.
pub(crate) async fn active(desktop: &Desktop, dev: bool) -> bool {
    dev && ask(desktop, "shell-active", &[])
        .await
        .is_ok_and(|reply| reply["active"].as_u64().is_some_and(|count| count > 0))
}

/// Ends the commands of tasks the owner stopped.
pub(crate) async fn stop_cancelled(s: &AppState) {
    let jobs = s.computer.dev.jobs.lock().clone();
    for ((agent, job), turn) in jobs {
        let status = database(s, |db| {
            crate::data::one(db, "SELECT status FROM turns WHERE id=?", [&turn])
        });
        let Ok(status) = status else { continue };
        let status = status.map(|row| text(&row, "status").to_owned());
        if matches!(status.as_deref(), Some("queued" | "running")) {
            continue;
        }
        if status.as_deref() == Some("cancelled") {
            if let Ok(Some(desktop)) = s.computer.get(&agent) {
                if let Some((_, number)) = job
                    .split_once('-')
                    .filter(|(_, number)| handle(&desktop, number) == job)
                {
                    let _ = report(&desktop, "shell-stop", number).await;
                }
            }
        }
        s.computer.dev.jobs.lock().remove(&(agent, job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_bounded_and_previews_end_at_a_line() -> Result<()> {
        let start = parse(&json!({"command":"make\ttest\n","cwd":"~/repos/x"}))?;
        assert_eq!((start.cwd.as_str(), start.seconds), ("repos/x", 1800));
        for args in [
            json!({}),
            json!({"command":"  "}),
            json!({"command":"a\u{0}b"}),
            json!({"command":"x".repeat(16_001)}),
            json!({"command":"true","cwd":7}),
            json!({"command":"true","timeoutSeconds":0}),
            json!({"command":"true","timeoutSeconds":7201}),
        ] {
            assert!(parse(&args).is_err(), "{args}");
        }
        assert_eq!(preview("one\ntwo\npart"), "one\ntwo\n");
        assert_eq!(preview("part"), "");
        let long = preview(&format!("{}é\n", "é".repeat(PREVIEW)));
        assert!(long.len() <= PREVIEW && long.ends_with("é\n"));
        Ok(())
    }
}
