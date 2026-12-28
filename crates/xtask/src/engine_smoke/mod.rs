//! `cargo xtask engine-smoke`: one short real turn per signed-in engine
//! against the built server, before a Stable release.
//!
//! The server starts from the built binary with its own temporary data
//! folder and a free port, finds the engines installed on this machine the
//! way an owner's server does, and for each signed-in one (Codex, Claude
//! Code, Antigravity) runs a turn that calls one shell command and answers,
//! then the same turn in a Sandboxed agent, which also calls one of
//! Minarbot's tools: the engine reaches its model and Minarbot only through
//! the sandbox's own network. An engine that is not installed or not signed
//! in is skipped and named; a turn that fails, or answers without the tool
//! call, fails the smoke.
//! Everything it started stops when it ends.
//!
//! `--engine <kind>` runs one engine only. `--record <dir>` also runs the
//! turns the test kit's fakes are held to (resume, an image, background
//! work, an approval, a cancel, a missing session) through a recording shim and writes the
//! scrubbed exchanges to `<dir>/<engine>/`.

mod record;
mod scrub;
pub mod shim;

use super::{gates, Result};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// The engines a release supports, by provider kind.
const ENGINES: [&str; 3] = ["codex", "claude", "antigravity"];
/// A real turn's limit; a short one takes seconds.
const TURN_LIMIT: Duration = Duration::from_secs(240);
const REPLY: &str = "SMOKE-OK";
/// The Minarbot tool a Sandboxed smoke turn calls.
const TOOL: &str = "list_skills";

pub fn command(root: &Path, args: &[String]) -> Result<()> {
    let mut server = None;
    let mut record_to = None;
    let mut only = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--server" => server = rest.next().map(PathBuf::from),
            "--record" => record_to = rest.next().map(PathBuf::from),
            "--engine" => {
                let kind = rest.next().filter(|kind| ENGINES.contains(&kind.as_str()));
                only = Some(kind.ok_or("--engine takes codex, claude or antigravity.")?);
            }
            _ => {
                return Err(
                    "Usage: cargo xtask engine-smoke [--server <minarbot-server>] \
                    [--engine codex|claude|antigravity] [--record <dir>]"
                        .into(),
                )
            }
        }
    }
    let server = match server {
        Some(path) => path,
        None => ["release", "debug"]
            .iter()
            .map(|profile| root.join("target").join(profile).join("minarbot-server"))
            .find(|path| path.is_file())
            .ok_or("Build the server first: cargo build --release -p minarbot-server")?,
    };
    let started = Instant::now();
    let app = App::start(&server)?;
    println!("Server {} at {}", server.display(), app.origin);
    let providers = app.get("/api/provider-instances")?;
    let mut failures = Vec::new();
    let mut ran = 0;
    for kind in ENGINES
        .into_iter()
        .filter(|kind| only.is_none_or(|only| only == kind))
    {
        let Some(instance) = providers["providers"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["kind"] == kind))
        else {
            println!("{kind}: skipped, not installed.");
            continue;
        };
        if instance["installed"] != true {
            println!("{kind}: skipped, not installed.");
            continue;
        }
        if ["unauthenticated", "expired"]
            .contains(&instance["auth"]["status"].as_str().unwrap_or(""))
        {
            println!(
                "{kind}: skipped, not signed in ({}).",
                instance["auth"]["reason"].as_str().unwrap_or("no sign-in")
            );
            continue;
        }
        let id = instance["id"].as_str().unwrap_or(kind).to_owned();
        ran += 1;
        let clock = Instant::now();
        let result = match &record_to {
            Some(directory) => record::engine(&app, root, kind, &id, &directory.join(kind)),
            None => smoke(&app, &id).map(|_| ()),
        };
        if !report(kind, clock, result) {
            failures.push(kind.to_owned());
        }
        if record_to.is_none() {
            let clock = Instant::now();
            if !report(
                &format!("{kind} Sandboxed"),
                clock,
                sandboxed(&app, &id).map(|_| ()),
            ) {
                failures.push(format!("{kind} Sandboxed"));
            }
        }
    }
    drop(app);
    println!(
        "Engine smoke: {ran} engine(s) ran, {} failed, in {:.1}s.",
        failures.len(),
        started.elapsed().as_secs_f64()
    );
    if !failures.is_empty() {
        return Err(format!("Engine smoke failed for {}.", failures.join(", ")).into());
    }
    Ok(())
}

/// Prints how the smoke of `what` went, and whether it passed.
fn report(what: &str, clock: Instant, result: Result<()>) -> bool {
    let seconds = clock.elapsed().as_secs_f64();
    match &result {
        Ok(()) => println!("{what}: passed in {seconds:.1}s."),
        Err(error) => println!("{what}: FAILED after {seconds:.1}s: {error}"),
    }
    result.is_ok()
}

/// The smoke turn in a Sandboxed agent on `instance`: one of Minarbot's
/// tools, a shell command, then the answer.
fn sandboxed(app: &App, instance: &str) -> Result<Value> {
    let agent = app.agent(instance, json!({"isolationMode": "sandboxed"}))?;
    let turn = app.turn(
        &agent,
        &format!(
            "Call the Minarbot tool `{TOOL}` once, then run the shell command \
            `echo minarbot-engine-smoke`, then reply with exactly {REPLY}."
        ),
        &[],
    )?;
    let done = app.settle(&agent, &turn)?;
    check(&done)?;
    let steps = done["activity"]["harness"].as_array();
    if !steps.is_some_and(|steps| {
        steps.iter().any(|step| {
            step["state"] == "completed"
                && step["name"]
                    .as_str()
                    .is_some_and(|name| name.contains(TOOL))
        })
    }) {
        return Err(format!("no completed {TOOL} call: {}", done["activity"]["harness"]).into());
    }
    Ok(done)
}

/// The smoke turn on `instance`: a shell command, then the answer.
fn smoke(app: &App, instance: &str) -> Result<Value> {
    let agent = app.agent(instance, json!({}))?;
    let turn = app.turn(
        &agent,
        &format!(
            "Run the shell command `echo minarbot-engine-smoke`, then reply with exactly {REPLY}."
        ),
        &[],
    )?;
    let (done, _) = record::command_turn(app, &agent, &turn, "echo minarbot-engine-smoke")?;
    check(&done)?;
    Ok(done)
}

fn check(turn: &Value) -> Result<()> {
    if turn["status"] != "done" {
        return Err(format!("turn {}: {}", turn["status"], turn["error"]).into());
    }
    let reply = turn["reply"].as_str().unwrap_or_default();
    if !reply.contains(REPLY) {
        return Err(format!("reply {reply:?} lacks {REPLY}").into());
    }
    let tools = turn["activity"]["harness"].as_array().map_or(0, |steps| {
        steps
            .iter()
            .filter(|step| step["state"] == "completed")
            .count()
    });
    if tools == 0 {
        return Err(format!("no completed tool call: {}", turn["activity"]["harness"]).into());
    }
    Ok(())
}

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// A server started from the built binary on its own data folder and port.
pub(crate) struct App {
    child: Child,
    pub(crate) origin: String,
    client: Client,
    pub(crate) data: tempfile::TempDir,
}

impl App {
    fn start(server: &Path) -> Result<Self> {
        let data = tempfile::Builder::new()
            .prefix("minarbot-engine-smoke-")
            .tempdir()?;
        let port = gates::free_port()?;
        let mut command = Command::new(server);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("MINARBOT_") {
                command.env_remove(name);
            }
        }
        // Keys stay in the temporary data folder's own keyring store, as on a
        // host without a system keyring, so no entry outlives the smoke.
        let mut child = command
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env("MINARBOT_DATA_DIR", data.path())
            .env("PORT", port.to_string())
            .env("MINARBOT_AGENT_DESKTOP", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or("server has no stdout")?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if let Some(origin) = line.strip_prefix("Minarbot: ") {
                    let _ = sender.send(origin.trim().to_owned());
                }
            }
        });
        let origin = match receiver.recv_timeout(Duration::from_secs(60)) {
            Ok(origin) => origin,
            Err(_) => {
                let _ = child.kill();
                return Err("The server did not start within 60 s.".into());
            }
        };
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            child,
            origin,
            client,
            data,
        })
    }

    fn send(&self, request: reqwest::blocking::RequestBuilder) -> Result<Value> {
        let reply = request.header("origin", &self.origin).send()?;
        let status = reply.status();
        let text = reply.text()?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {text}").into());
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    pub(crate) fn get(&self, path: &str) -> Result<Value> {
        self.send(self.client.get(format!("{}{path}", self.origin)))
    }

    pub(crate) fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.send(
            self.client
                .post(format!("{}{path}", self.origin))
                .json(&body),
        )
    }

    pub(crate) fn upload(&self, agent: &str, name: &str, bytes: Vec<u8>) -> Result<String> {
        let file = id();
        self.send(
            self.client
                .post(format!("{}/api/agents/{agent}/files/{file}", self.origin))
                .header("content-type", "application/octet-stream")
                .header("x-file-name", name)
                .body(bytes),
        )?;
        Ok(file)
    }

    /// An agent on `instance` with the engine's default model; `extra`
    /// fields (such as `modelOptions`) are added to the request.
    pub(crate) fn agent(&self, instance: &str, extra: Value) -> Result<String> {
        let catalog = self.get(&format!("/api/provider-instances/{instance}/models"))?;
        let model = catalog["catalog"]
            .as_array()
            .and_then(|models| models.iter().find(|model| model["default"] == true))
            .and_then(|model| model["id"].as_str())
            .or_else(|| catalog["models"][0].as_str())
            .ok_or_else(|| format!("{instance} lists no model: {catalog}"))?
            .to_owned();
        let agent = id();
        let mut body = json!({"id": agent, "name": "Engine smoke", "model": model,
            "instructions": "Answer briefly.", "providerInstance": instance,
            "learnFromConversations": false});
        if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
            body.extend(extra);
        }
        self.post("/api/agents", body)?;
        Ok(agent)
    }

    pub(crate) fn turn(&self, agent: &str, text: &str, files: &[String]) -> Result<String> {
        let turn = id();
        self.post(
            &format!("/api/agents/{agent}/turns"),
            json!({"id": turn, "text": text, "files": files}),
        )?;
        Ok(turn)
    }

    pub(crate) fn row(&self, agent: &str, turn: &str) -> Result<Value> {
        let rows = self.get(&format!("/api/agents/{agent}/turns"))?;
        let rows = rows.get("turns").unwrap_or(&rows);
        rows.as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == turn))
            .cloned()
            .ok_or_else(|| format!("turn {turn} is not listed").into())
    }

    /// Polls the turn until `done` accepts it or [`TURN_LIMIT`] passes.
    pub(crate) fn until(
        &self,
        agent: &str,
        turn: &str,
        done: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let deadline = Instant::now() + TURN_LIMIT;
        loop {
            let row = self.row(agent, turn)?;
            if done(&row) {
                return Ok(row);
            }
            if Instant::now() > deadline {
                return Err(format!("turn still {} after {TURN_LIMIT:?}", row["status"]).into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    pub(crate) fn settle(&self, agent: &str, turn: &str) -> Result<Value> {
        self.until(agent, turn, |row| {
            ["done", "failed", "cancelled"].contains(&row["status"].as_str().unwrap_or(""))
        })
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(self.child.id() as i32),
            nix::sys::signal::Signal::SIGTERM,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
