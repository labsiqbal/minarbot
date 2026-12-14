//! `cargo xtask engine-shim <log> <engine> [args...]`: runs a real engine and
//! passes its standard input and output through unchanged, writing every
//! line each way to `<log>` with the time it passed. A provider instance whose
//! binary is a script that execs this records what the server and the engine
//! say to each other in a real turn.

use super::super::Result;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis())
}

/// One recorded line: `{"t": ms, "dir": "in"|"out", "line": text}`.
fn record(log: &Mutex<File>, dir: &str, line: &str) {
    if let Ok(mut file) = log.lock() {
        let _ = writeln!(file, "{}", json!({"t": now(), "dir": dir, "line": line}));
    }
}

pub fn command(args: &[String]) -> Result<()> {
    let [log, engine, rest @ ..] = args else {
        return Err("Usage: cargo xtask engine-shim <log> <engine> [args...]".into());
    };
    let status = run(Path::new(log), Path::new(engine), rest, None)?;
    std::process::exit(status);
}

/// Lines to give an engine, and the test of an output line that ends the run.
pub type Script = (Vec<String>, Box<dyn Fn(&Value) -> bool + Send>);

/// Runs `engine` with `args`, recording to `log`. With `input`, those lines
/// are its standard input instead of this process's; it then stops after
/// `until` matches an output line or the engine exits.
pub fn run(log: &Path, engine: &Path, args: &[String], input: Option<Script>) -> Result<i32> {
    let file = Arc::new(Mutex::new(File::create(log)?));
    if let Ok(mut header) = file.lock() {
        writeln!(
            header,
            "{}",
            json!({"t": now(), "dir": "args", "args": args})
        )?;
    }
    let mut child = Command::new(engine)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("engine has no stdin")?;
    let stdout = child.stdout.take().ok_or("engine has no stdout")?;
    let (until, scripted) = match input {
        Some((lines, until)) => (Some(until), Some(lines)),
        None => (None, None),
    };
    let bounded = scripted.is_some();
    let (sender, outputs) = std::sync::mpsc::channel::<Value>();
    let reader = {
        let file = file.clone();
        std::thread::spawn(move || {
            let mut out = std::io::stdout();
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                record(&file, "out", &line);
                if bounded {
                    let _ = sender.send(serde_json::from_str(&line).unwrap_or(Value::Null));
                } else {
                    let _ = writeln!(out, "{line}");
                    let _ = out.flush();
                }
            }
        })
    };
    match (scripted, until) {
        (Some(lines), Some(until)) => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
            // Each request waits for its answer before the next line goes,
            // as the server waits, so the recording keeps the engine's order.
            let mut stopped = false;
            for line in lines {
                record(&file, "in", &line);
                if writeln!(stdin, "{line}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
                let sent: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                let answers = |value: &Value| {
                    (sent["method"].is_string()
                        && !sent["id"].is_null()
                        && value["id"] == sent["id"]
                        && value["method"].is_null())
                        || (sent["type"] == "control_request"
                            && value["type"] == "control_response"
                            && value["response"]["request_id"] == sent["request_id"])
                };
                let request = (sent["method"].is_string() && !sent["id"].is_null())
                    || sent["type"] == "control_request";
                while request && !stopped {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    match outputs.recv_timeout(left) {
                        Ok(value) if until(&value) => stopped = true,
                        Ok(value) if answers(&value) => break,
                        Ok(_) => {}
                        Err(_) => stopped = true,
                    }
                }
                if stopped {
                    break;
                }
            }
            while !stopped {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match outputs.recv_timeout(left) {
                    Ok(value) if until(&value) => stopped = true,
                    Ok(_) => {}
                    Err(_) => stopped = true,
                }
            }
            drop(stdin);
        }
        _ => {
            let file = file.clone();
            std::thread::spawn(move || {
                for line in std::io::stdin()
                    .lock()
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    record(&file, "in", &line);
                    if writeln!(stdin, "{line}")
                        .and_then(|()| stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    }
    // A scripted exchange gives the engine a moment to exit after its input
    // closes; a recorded turn runs as long as the server keeps it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if bounded && std::time::Instant::now() > deadline {
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let _ = reader.join();
    Ok(status.code().unwrap_or(1))
}
