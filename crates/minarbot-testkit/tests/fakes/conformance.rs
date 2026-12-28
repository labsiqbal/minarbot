//! Each engine fake against the real engine's recorded messages
//! (`recordings/<engine>/`, written by `cargo xtask engine-smoke --record`).
//! Every message a fake writes has a kind the real engine writes and no field
//! the real engine never writes in that kind, and carries each field the
//! server reads that the real engine always writes in it. [`UNRECORDED`]
//! names what the engines do write but the recordings do not hold, and why.
//! A missing session fails as it does in the real engine.

use super::{claude, codex, codex_turn, method, stdio_config, user, Peer, TOKEN};
use minarbot_testkit::{ensure, fakes::Fake, workspace::TempWorkspace, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The field paths of each kind of message, one set per message.
type Shapes = BTreeMap<String, Vec<BTreeSet<String>>>;

fn paths(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                let path = format!("{prefix}.{name}");
                out.insert(path.clone());
                paths(field, &path, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                paths(item, &format!("{prefix}[]"), out);
            }
        }
        _ => {}
    }
}

/// What a request a peer received asks for, by its id.
fn requests(sent: &[Value]) -> BTreeMap<String, String> {
    let mut asked = BTreeMap::new();
    for message in sent {
        if let (false, Some(name)) = (message["id"].is_null(), message["method"].as_str()) {
            asked.insert(message["id"].to_string(), name.to_owned());
        }
        if message["type"] == "control_request" {
            if let Some(name) = message["request"]["subtype"].as_str() {
                asked.insert(message["request_id"].to_string(), name.to_owned());
            }
        }
    }
    asked
}

/// The kind of a message an engine wrote, naming the request it answers.
fn kind(message: &Value, asked: &BTreeMap<String, String>) -> String {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    if let Some(name) = text(&message["method"]) {
        let base = if message["id"].is_null() {
            name
        } else {
            format!("request {name}")
        };
        let detail = text(&message["params"]["item"]["type"])
            .or_else(|| text(&message["params"]["update"]["sessionUpdate"]));
        return detail.map_or(base.clone(), |detail| format!("{base} {detail}"));
    }
    if !message["id"].is_null() {
        let answered = asked
            .get(&message["id"].to_string())
            .cloned()
            .unwrap_or_default();
        let outcome = if message["error"].is_null() {
            "result"
        } else {
            "error"
        };
        return format!("{outcome} {answered}");
    }
    let Some(base) = text(&message["type"]) else {
        return "text".into();
    };
    let mut kind = base;
    let content = &message["message"]["content"][0]["type"];
    for detail in [
        &message["subtype"],
        &message["event"]["type"],
        &message["event"]["delta"]["type"],
        &message["event"]["content_block"]["type"],
        &message["request"]["subtype"],
        content,
    ] {
        if let Some(detail) = detail.as_str() {
            kind.push(' ');
            kind.push_str(detail);
        }
    }
    if message["type"] == "control_response" {
        if let Some(answered) = asked.get(&message["response"]["request_id"].to_string()) {
            kind.push(' ');
            kind.push_str(answered);
        }
    }
    kind
}

fn shapes(written: &[Value], sent: &[Value]) -> Shapes {
    let asked = requests(sent);
    let mut shapes = Shapes::new();
    for message in written {
        let mut fields = BTreeSet::new();
        paths(message, "", &mut fields);
        shapes
            .entry(kind(message, &asked))
            .or_default()
            .push(fields);
    }
    shapes
}

/// The shapes of the messages `engine` wrote in its recordings. Each
/// recording is read on its own: request ids start over in every one.
fn recorded(engine: &str) -> Result<Shapes> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("recordings")
        .join(engine);
    let mut real = Shapes::new();
    for entry in std::fs::read_dir(&folder)? {
        let (mut written, mut sent) = (Vec::new(), Vec::new());
        for line in std::fs::read_to_string(entry?.path())?.lines() {
            let line: Value = serde_json::from_str(line)?;
            match line["dir"].as_str() {
                Some("out") => written.push(line["message"].clone()),
                Some("in") => sent.push(line["message"].clone()),
                _ => {}
            }
        }
        for (kind, messages) in shapes(&written, &sent) {
            real.entry(kind).or_default().extend(messages);
        }
    }
    ensure!(!real.is_empty(), "no recordings in {}", folder.display());
    Ok(real)
}

/// Kinds and fields the engines write that the recordings do not hold.
const UNRECORDED: [(&str, &str, &str); 2] = [
    (
        "codex",
        "request item/commandExecution/requestApproval",
        "Codex asks it for its own shell; the recorded turns ran Minarbot's \
         shell tool, which Codex approves through `mcpServer/elicitation/request`",
    ),
    (
        "claude",
        "control_request hook_callback .request.input.tool_input.dangerouslyDisableSandbox",
        "Claude Code's Bash input when it asks to run unsandboxed, which the \
         server checks; the recorded Bash calls ran sandboxed",
    ),
];

/// The fields the server reads from engine messages.
const READ: [&str; 40] = [
    ".params.threadId",
    ".params.turnId",
    ".params.delta",
    ".params.itemId",
    ".params.item.type",
    ".params.item.id",
    ".params.item.text",
    ".params.item.command",
    ".params.item.exitCode",
    ".params.item.aggregatedOutput",
    ".params.item.status",
    ".params.item.cwd",
    ".params.item.changes",
    ".params.item.tool",
    ".params.item.arguments",
    ".params.item.result",
    ".params.turn.status",
    ".params.tokenUsage",
    ".params.error.message",
    ".params.willRetry",
    ".result.thread.id",
    ".result.turn.id",
    ".error.code",
    ".error.message",
    ".type",
    ".subtype",
    ".is_error",
    ".errors",
    ".session_id",
    ".usage.input_tokens",
    ".usage.output_tokens",
    ".message.content[].type",
    ".message.content[].name",
    ".message.content[].input",
    ".message.content[].id",
    ".event.type",
    ".event.delta.type",
    ".event.delta.text",
    ".request.subtype",
    ".request.input.tool_name",
];

fn unrecorded(engine: &str, kind: &str, path: Option<&str>) -> bool {
    let item = path.map_or(kind.to_owned(), |path| format!("{kind} {path}"));
    UNRECORDED
        .iter()
        .any(|(named, unrecorded, _)| *named == engine && *unrecorded == item)
}

/// How the fake's messages differ from the real engine's, one line each.
fn differences(engine: &str, fake: &Shapes) -> Result<Vec<String>> {
    let real = recorded(engine)?;
    let mut found = Vec::new();
    for (kind, messages) in fake {
        let Some(samples) = real.get(kind) else {
            if !unrecorded(engine, kind, None) {
                found.push(format!("{engine}: `{kind}` is never written by the engine"));
            }
            continue;
        };
        let seen: BTreeSet<&String> = samples.iter().flatten().collect();
        let read = samples[0]
            .iter()
            .filter(|path| READ.contains(&path.as_str()));
        let always: BTreeSet<&String> =
            samples
                .iter()
                .skip(1)
                .fold(read.collect(), |always, fields| {
                    always
                        .into_iter()
                        .filter(|path| fields.contains(*path))
                        .collect()
                });
        for fields in messages {
            for path in fields.iter().filter(|path| !seen.contains(path)) {
                if !unrecorded(engine, kind, Some(path)) {
                    found.push(format!(
                        "{engine}: `{kind}` has `{path}`, which the engine never writes"
                    ));
                }
            }
            for path in always.iter().filter(|path| !fields.contains(**path)) {
                found.push(format!(
                    "{engine}: `{kind}` lacks `{path}`, which the engine always writes"
                ));
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Codex's default turn, an accepted command approval and a command that
/// outlives its turn.
async fn codex_session(workspace: &TempWorkspace) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut peer = codex(workspace, &[]).await?;
    let mut sent = vec![
        json!({"id": 1, "method": "initialize"}),
        json!({"id": 2, "method": "thread/start"}),
    ];
    codex_turn(&mut peer, 3, "Hello").await?;
    sent.push(json!({"id": 3, "method": "turn/start"}));
    peer.expect("completed", method("turn/completed")).await?;
    codex_turn(&mut peer, 4, "APPROVE").await?;
    sent.push(json!({"id": 4, "method": "turn/start"}));
    peer.expect("approval", |v| v["id"] == "approval-native")
        .await?;
    peer.send(json!({"id": "approval-native", "result": {"decision": "accept"}}))
        .await?;
    peer.expect("completed", method("turn/completed")).await?;
    codex_turn(&mut peer, 5, "BACKGROUND_TASK").await?;
    sent.push(json!({"id": 5, "method": "turn/start"}));
    peer.expect("completed", method("turn/completed")).await?;
    release(workspace)?;
    peer.expect("command end", |v| {
        v["method"] == "item/completed" && v["params"]["item"]["id"] == "build"
    })
    .await?;
    Ok((std::mem::take(&mut peer.seen), sent))
}

/// Lets the command a `BACKGROUND_TASK` turn left running end.
fn release(workspace: &TempWorkspace) -> Result<()> {
    Ok(std::fs::write(
        workspace
            .path()
            .join(minarbot_testkit::fake::native::RELEASE),
        "",
    )?)
}

/// Claude's default turn, an allowed `PreToolUse` hook and a command that
/// outlives the reply.
async fn claude_session(workspace: &TempWorkspace) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut peer = claude(workspace, &["--session-id", "session-1"], &stdio_config()).await?;
    let sent = vec![json!({"type": "control_request", "request_id": "init",
        "request": {"subtype": "initialize"}})];
    user(&mut peer, "Hello").await?;
    peer.expect("result", |v| v["type"] == "result").await?;
    user(&mut peer, "APPROVE").await?;
    peer.expect("hook", |v| v["request_id"] == "approval-native")
        .await?;
    peer.send(
        json!({"type": "control_response", "response": {"request_id": "approval-native",
        "response": {"hookSpecificOutput": {"permissionDecision": "allow"}}}}),
    )
    .await?;
    peer.expect("result", |v| v["type"] == "result").await?;
    user(&mut peer, "BACKGROUND_TASK").await?;
    peer.expect("result", |v| v["type"] == "result").await?;
    release(workspace)?;
    peer.expect("report", |v| v["origin"]["kind"] == "task-notification")
        .await?;
    Ok((std::mem::take(&mut peer.seen), sent))
}

#[tokio::test]
async fn n37_native_fakes_write_the_messages_the_real_engines_write() -> Result<()> {
    let workspace = TempWorkspace::new()?;
    let mut found = Vec::new();
    let (written, sent) = codex_session(&workspace).await?;
    found.extend(differences("codex", &shapes(&written, &sent))?);
    let (written, sent) = claude_session(&workspace).await?;
    found.extend(differences("claude", &shapes(&written, &sent))?);
    ensure!(
        found.is_empty(),
        "fakes differ from the engines:\n{}",
        found.join("\n")
    );
    Ok(())
}

/// The real engine's answer to a missing session, from its recording.
fn missing(engine: &str) -> Result<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("recordings")
        .join(engine)
        .join("missing-session.jsonl");
    std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .filter_map(std::result::Result::ok)
        .filter(|line| line["dir"] == "out")
        .map(|line| line["message"].clone())
        .find(|message| !message["error"].is_null() || message["type"] == "result")
        .ok_or_else(|| format!("{engine}: the recording has no failure").into())
}

#[tokio::test]
async fn n33_n36_n37_native_fakes_fail_a_missing_session_as_the_real_engines_do() -> Result<()> {
    let workspace = TempWorkspace::new()?;
    let real = missing("codex")?;
    let mut peer = Peer::spawn(
        Fake::Codex,
        &["app-server"],
        workspace.path(),
        &[("MINARBOT_MCP_TOKEN", TOKEN)],
    )
    .await?;
    peer.send(json!({"id": 1, "method": "initialize", "params": {}}))
        .await?;
    peer.expect("initialize result", |v| v["id"] == 1).await?;
    let mut params = super::thread_params(&workspace, "http://127.0.0.1:9/mcp");
    params["threadId"] = json!("thread-gone");
    peer.send(json!({"id": 2, "method": "thread/resume", "params": params}))
        .await?;
    let fake = peer.expect("resume answer", |v| v["id"] == 2).await?;
    let prefix = |message: &Value| {
        message["error"]["message"]
            .as_str()
            .and_then(|text| text.split(" thread id ").next())
            .map(str::to_owned)
    };
    ensure!(
        fake["error"]["code"] == real["error"]["code"] && prefix(&fake) == prefix(&real),
        "codex missing session: fake {fake}, engine {real}"
    );

    // Claude answers `initialize` of a missing session with an error result.
    let real = missing("claude")?;
    let config = stdio_config().to_string();
    let mut peer = Peer::spawn(
        Fake::Claude,
        &["-p", "--mcp-config", &config, "--resume", "session-gone"],
        workspace.path(),
        &[("MINARBOT_MCP_TOKEN", TOKEN)],
    )
    .await?;
    peer.send(json!({"type": "control_request", "request_id": "init",
        "request": {"subtype": "initialize", "hooks": {}}}))
        .await?;
    let fake = peer.expect("result", |v| v["type"] == "result").await?;
    let first = |message: &Value| {
        message["errors"][0]
            .as_str()
            .and_then(|text| text.split(": ").next())
            .map(str::to_owned)
    };
    ensure!(
        fake["subtype"] == real["subtype"]
            && fake["is_error"] == true
            && first(&fake) == first(&real),
        "claude missing session: fake {fake}, engine {real}"
    );
    Ok(())
}
