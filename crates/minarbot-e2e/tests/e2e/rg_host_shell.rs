//! "Shell uses this machine": off, a command outside the sandbox always asks
//! the owner; on, the shell runs on the host under the agent's permission mode.

use minarbot_testkit::{
    fakes::{self, Fake},
    model::{Reply, ScriptedModel},
    prelude::*,
};

fn settled(row: &Value) -> bool {
    ["done", "failed"].contains(&row["status"].as_str().unwrap_or_default())
}

fn cards(row: &Value) -> usize {
    row["harnessApprovals"].as_array().map_or(0, Vec::len)
}

async fn send(app: &Server, agent: &str, text: &str) -> Result<(String, String)> {
    let (turns, id) = (format!("/api/agents/{agent}/turns"), new_id());
    app.post_expect(&turns, json!({"id": id, "text": text}), 202)
        .await?;
    Ok((turns, id))
}

/// Saves the agent's profile with `extra` on top of its required fields.
async fn edit(app: &Server, agent: &str, revision: i64, extra: Value) -> Result<Value> {
    let mut body = json!({"id": new_id(), "revision": revision, "name": "Shell",
        "model": "fixture", "instructions": "Help."});
    if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
        body.extend(extra);
    }
    app.post_expect(&format!("/api/agents/{agent}/edit"), body, 200)
        .await
}

async fn bypass_asks_only_while_the_switch_is_off(runtime: &str, kind: Fake) -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?;
    let engine = fakes::install(kind, &root.dir("bin")?, runtime)?;
    let agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .workspace(&agent, &workspace, true)
                .executable(runtime, &engine),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Shell", "model": "fixture", "instructions": "Help.",
            "providerInstance": runtime, "modelOptions": {"permissionMode": "bypass"}}),
        201,
    )
    .await?;

    // The engine asks to run `echo hello` outside its sandbox.
    let (turns, id) = send(&app, &agent, "APPROVE").await?;
    let row = app
        .wait_row(&turns, &id, |row| cards(row) > 0 || settled(row))
        .await?;
    ensure!(
        row["status"] == "running" && cards(&row) == 1,
        "{runtime}: a command outside the sandbox ran without a card in Bypass: {row}"
    );
    let card = &row["harnessApprovals"][0];
    ensure!(
        card["kind"] == "command" && card["command"] == "echo hello" && card["prefix"].is_null(),
        "{runtime} card: {card}"
    );
    let decision = format!(
        "{turns}/{id}/harness-approvals/{}",
        card["id"].as_str().ok_or("card id")?
    );
    let answer =
        |choice: &str| json!({"id": new_id(), "revision": card["revision"], "decision": choice});
    app.post_expect(&decision, answer("always"), 400).await?;
    app.post_expect(&decision, answer("deny"), 200).await?;
    let done = app.wait_row(&turns, &id, settled).await?;
    ensure!(done["reply"] == "denied", "{runtime} denied: {done}");

    let saved = edit(&app, &agent, 1, json!({"hostShell": true})).await?;
    ensure!(saved["hostShell"] == true, "saved profile: {saved}");
    let (turns, id) = send(&app, &agent, "APPROVE").await?;
    let done = app
        .wait_row(&turns, &id, |row| cards(row) > 0 || settled(row))
        .await?;
    ensure!(
        done["status"] == "done" && cards(&done) == 0,
        "{runtime}: Bypass asked although the shell uses this machine: {done}"
    );
    Ok(())
}

#[tokio::test]
async fn bypass_asks_only_while_the_switch_is_off_on_codex() -> Result<()> {
    bypass_asks_only_while_the_switch_is_off("codex", Fake::Codex).await
}

#[tokio::test]
async fn bypass_asks_only_while_the_switch_is_off_on_claude() -> Result<()> {
    bypass_asks_only_while_the_switch_is_off("claude", Fake::Claude).await
}

/// `run_shell` is the shell every engine shares, so it follows the switch.
#[tokio::test]
async fn run_shell_leaves_the_sandbox_only_with_the_switch() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| {
        let last = request.messages().last().cloned().unwrap_or(Value::Null);
        if last["role"] == "tool" {
            return Reply::text(last["content"].as_str().unwrap_or_default());
        }
        Reply::tool_call(
            &new_id(),
            "run_shell",
            json!({"command": "echo \"at $PWD home $HOME\"; env"}),
        )
    });
    let root = TestRoot::new()?;
    let workspace = root.dir("workspace")?.canonicalize()?;
    let home = root.dir("owner-home")?;
    let agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .workspace(&agent, &workspace, true)
                .env("HOME", home.to_string_lossy())
                .env("MINARBOT_SHELL_TEST_CANARY", "shell-secret-fixture"),
        )
        .await?;
    app.post_expect(
        "/api/agents",
        json!({"id": agent, "name": "Shell", "model": "fixture", "instructions": "Help."}),
        201,
    )
    .await?;
    let on_host = format!("at {} home {}", workspace.display(), home.display());
    let sandboxed = "at /workspace home /tmp".to_owned();
    for (revision, change, expected) in [
        (0, Value::Null, &sandboxed),
        (1, json!({"hostShell": true}), &on_host),
        // The Sandboxed environment wins over the switch.
        (2, json!({"isolationMode": "sandboxed"}), &sandboxed),
    ] {
        if revision > 0 {
            edit(&app, &agent, revision, change).await?;
        }
        if revision == 2 {
            // Only the saved choice matters here: a Sandboxed engine turn
            // needs namespaces that not every test host has.
            let agents = app.get("/api/agents").await?;
            ensure!(
                agents["agents"][0]["hostShell"] == false,
                "a Sandboxed agent reports a host shell: {agents}"
            );
            continue;
        }
        let (turns, id) = send(&app, &agent, "Where are you?").await?;
        let done = app.wait_row(&turns, &id, settled).await?;
        let reply = done["reply"].as_str().unwrap_or_default();
        ensure!(
            done["status"] == "done" && reply.contains(expected.as_str()),
            "expected {expected}: {done}"
        );
        ensure!(
            !reply.contains("shell-secret-fixture"),
            "the server's environment reached the shell: {reply}"
        );
    }
    Ok(())
}
