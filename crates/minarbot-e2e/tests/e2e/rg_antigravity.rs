//! End-to-end Antigravity (`agy acp`) harness lifecycle via `Fake::Antigravity`:
//! auth readiness probing, model forwarding, session resume, own-MCP auto-approval,
//! cancellation, zero background calls sent through `agy` by default, and tool-free
//! dedicated background calls when explicitly configured.

use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
    providers::{self, AgentSpec},
};
use std::fs;

fn read_agy_log(workspace: &std::path::Path) -> Result<Vec<Value>> {
    let content = fs::read_to_string(workspace.join("agy-log.jsonl"))?;
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| Ok(serde_json::from_str::<Value>(line)?))
        .collect()
}

#[tokio::test]
async fn antigravity_fake_peer_runs_turns_resumes_auto_approves_own_mcp_and_cancels() -> Result<()>
{
    let root = TestRoot::new()?;
    let workspace = root.dir("agy-workspace")?;
    let agent_id = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .option("timeout", 10_000)
                .workspace(&agent_id, &workspace, true),
        )
        .await?;

    // Unauthenticated Antigravity instance reports `auth.status == "unauthenticated"`.
    let binary = fakes::path(Fake::Antigravity)?;
    let signed_out = app
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "agy-signed-out",
                "kind": "antigravity",
                "displayName": "Signed-out AGY",
                "enabled": true,
                "binaryPath": binary,
                "environment": [{"name": "FAKE_AGY_SIGNED_OUT", "value": "1", "secret": false}]
            }),
            201,
        )
        .await?;
    ensure!(
        signed_out["installed"] == true && signed_out["auth"]["status"] == "unauthenticated",
        "unexpected signed-out status: {signed_out}"
    );

    // Authenticated `Fake::Antigravity` instance reports `authenticated`.
    let instance = providers::fake_instance(&app, "agy-work", Fake::Antigravity).await?;
    ensure!(
        instance["installed"] == true && instance["auth"]["status"] == "authenticated",
        "unexpected authenticated status: {instance}"
    );

    let spec = AgentSpec::new("AGY Coder")
        .field("id", agent_id.clone())
        .field("model", "gemini-4-carbon-medium")
        .instance("agy-work");
    spec.create(&app).await?;

    let turns_path = format!("/api/agents/{agent_id}/turns");

    // 1. First turn opens `session/new`, sets mode `default` + chosen model, and streams reply.
    let t1 = new_id();
    app.post_expect(&turns_path, json!({"id": t1, "text": "Hello AGY"}), 202)
        .await?;
    let done1 = app
        .wait_row(&turns_path, &t1, |row| row["status"] == "done")
        .await?;
    ensure!(
        done1["reply"] == "agy(gemini-4-carbon-medium) answered.",
        "turn 1 reply: {done1}"
    );

    // 2. Second turn reuses saved session via `session/load` and auto-approves Minarbot's own MCP tool.
    let t2 = new_id();
    app.post_expect(
        &turns_path,
        json!({"id": t2, "text": "Please check-own-mcp-tool now"}),
        202,
    )
    .await?;
    let done2 = app
        .wait_row(&turns_path, &t2, |row| row["status"] == "done")
        .await?;
    ensure!(
        done2["reply"] == "own-mcp-decision:allow.",
        "own MCP tool was not auto-approved: {done2}"
    );

    // 3. Cancellation sends `session/cancel` over ACP and settles the turn as `cancelled`.
    let t3 = new_id();
    app.post_expect(
        &turns_path,
        json!({"id": t3, "text": "Run hold-until-cancel"}),
        202,
    )
    .await?;
    let running = app
        .wait_row(&turns_path, &t3, |row| {
            row["status"] == "running"
                && row["partial"]["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("Working on task."))
        })
        .await?;
    app.post_expect(
        &format!("/api/agents/{agent_id}/turns/{t3}/cancel"),
        json!({"id": new_id(), "revision": running["revision"]}),
        200,
    )
    .await?;
    app.wait_row(&turns_path, &t3, |row| row["status"] == "cancelled")
        .await?;

    // The turn shows `cancelled` as soon as the owner cancels; the harness
    // gets `session/cancel` after that, when the turn's run stops.
    let events = until_value(
        "session/cancel in the ACP log",
        || async { read_agy_log(&workspace) },
        |events| events.iter().any(|e| e["event"] == "session/cancel"),
    )
    .await?;
    ensure!(
        events.iter().any(|e| e["event"] == "session/new")
            && events.iter().any(|e| e["event"] == "session/load")
            && events
                .iter()
                .any(|e| e["event"] == "session/set_model"
                    && e["modelId"] == "gemini-4-carbon-medium")
            && events.iter().any(|e| e["event"] == "session/cancel"),
        "missing expected ACP lifecycle events: {events:?}"
    );
    // Verify each MCP server name in `session/new` is unique (no duplicate `minarbot` entries).
    for e in events.iter().filter(|e| e["event"] == "session/new") {
        let names = e["mcpServers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["name"].as_str())
            .collect::<Vec<_>>();
        let mut dedup = names.clone();
        dedup.sort_unstable();
        dedup.dedup();
        ensure!(
            names.len() == dedup.len(),
            "duplicate MCP server names: {names:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn antigravity_session_lost_starts_a_new_one_with_the_conversation() -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("agy-workspace")?;
    let agent_id = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .option("timeout", 10_000)
                .workspace(&agent_id, &workspace, true),
        )
        .await?;
    providers::fake_instance(&app, "agy-work", Fake::Antigravity).await?;
    AgentSpec::new("AGY Coder")
        .field("id", agent_id.clone())
        .field("model", "gemini-4-carbon-medium")
        .instance("agy-work")
        .create(&app)
        .await?;
    let turns = format!("/api/agents/{agent_id}/turns");
    let send = |text: &'static str| {
        let (app, turns) = (&app, &turns);
        async move {
            let id = new_id();
            app.post_expect(turns, json!({"id": id, "text": text}), 202)
                .await?;
            app.wait_row(turns, &id, |row| {
                ["done", "failed"].contains(&row["status"].as_str().unwrap_or_default())
            })
            .await
        }
    };
    let first = send("Remember the word cobalt").await?;
    ensure!(first["status"] == "done", "first turn: {first}");
    fs::remove_dir_all(workspace.join("fake-agy-sessions"))?;
    let second = send("Which word?").await?;
    ensure!(
        second["status"] == "done",
        "second turn: {}",
        second["error"]
    );
    let notes = second["activity"]["notices"].to_string();
    ensure!(
        notes.contains("Antigravity no longer had this conversation's session"),
        "notices: {notes}"
    );
    let events = read_agy_log(&workspace)?;
    let last = events
        .iter()
        .rev()
        .find(|event| event["event"] == "session/prompt")
        .ok_or("no prompt")?;
    ensure!(
        last["text"]
            .as_str()
            .is_some_and(|text| text.contains("cobalt")),
        "the new session did not get the conversation: {last}"
    );
    // The new session also gets Minarbot's instructions again.
    ensure!(
        last["text"]
            .as_str()
            .is_some_and(|text| text.contains("<minarbot_context>")),
        "the new session did not get the instructions: {last}"
    );
    let third = send("And now?").await?;
    ensure!(
        third["status"] == "done"
            && !third["activity"]["notices"]
                .to_string()
                .contains("no longer had"),
        "third turn: {third}"
    );
    // A session that holds the instructions and the conversation gets only
    // the new message.
    let events = read_agy_log(&workspace)?;
    let last = events
        .iter()
        .rev()
        .find(|event| event["event"] == "session/prompt")
        .and_then(|event| event["text"].as_str())
        .ok_or("no prompt")?;
    ensure!(
        last.contains("And now?")
            && !last.contains("<minarbot_context>")
            && !last.contains("cobalt"),
        "the resumed session got what it holds: {last}"
    );
    Ok(())
}

#[tokio::test]
async fn antigravity_runs_dedicated_background_memory_without_mcp_when_selected() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let root = TestRoot::new()?;
    let workspace = root.dir("agy-bg-workspace")?;
    let trace = root.path().join("agy-stdin.jsonl");
    let fake_bin = fakes::path(Fake::Antigravity)?;
    let wrapper = root.path().join("agy-trace");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"acp\" ]; then\n  tee -a '{}' | exec '{}' \"$@\"\nfi\nexec '{}' \"$@\"\n",
            trace.display(),
            fake_bin.display(),
            fake_bin.display(),
        ),
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;

    let agent_id = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .option("timeout", 10_000)
                .option("testMemoryExtraction", true)
                .workspace(&agent_id, &workspace, true),
        )
        .await?;
    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "agy-work",
            "kind": "antigravity",
            "displayName": "AGY Work",
            "enabled": true,
            "binaryPath": wrapper,
        }),
        201,
    )
    .await?;
    AgentSpec::new("AGY Coder")
        .field("id", agent_id.clone())
        .field("model", "gemini-4-neon-high")
        .field("learnFromConversations", true)
        .instance("agy-work")
        .create(&app)
        .await?;

    let bg_saved = app
        .post_expect(
            "/api/provider-instances/background",
            json!({
                "id": new_id(),
                "enabled": true,
                "providerInstance": "agy-work",
                "model": "gemini-4-carbon-medium",
                "revision": 0
            }),
            200,
        )
        .await?;
    ensure!(
        bg_saved["enabled"] == true
            && bg_saved["providerInstance"] == "agy-work"
            && bg_saved["model"] == "gemini-4-carbon-medium",
        "unexpected background settings: {bg_saved}"
    );

    let turns = format!("/api/agents/{agent_id}/turns");
    let turn_id = new_id();
    app.post_expect(
        &turns,
        json!({"id": turn_id, "text": "Remember that our storage pool uses Btrfs snapshots on NVMe."}),
        202,
    )
    .await?;
    app.wait_row(&turns, &turn_id, |row| row["status"] == "done")
        .await?;

    let calls = until_value(
        "dedicated Antigravity background memory usage call",
        || async {
            let usage = app.get("/api/usage").await?;
            Ok(usage["calls"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter(|row| {
                            row["turn"] == turn_id.as_str()
                                && row["phase"]
                                    .as_str()
                                    .is_some_and(|p| p.starts_with("memory_"))
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default())
        },
        |rows| rows.iter().any(|row| row["status"] == "received"),
    )
    .await?;
    ensure!(
        calls
            .iter()
            .any(|row| row["model"] == "gemini-4-carbon-medium" && row["status"] == "received"),
        "unexpected background memory calls: {calls:?}"
    );

    let wire: Vec<Value> = fs::read_to_string(&trace)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let bg_new = wire
        .iter()
        .find(|msg| msg["method"] == "session/new" && msg["params"]["mcpServers"] == json!([]))
        .ok_or_else(|| format!("missing tool-free session/new in wire trace: {wire:?}"))?;
    let bg_model_set = wire.iter().any(|msg| {
        msg["method"] == "session/set_model" && msg["params"]["modelId"] == "gemini-4-carbon-medium"
    });
    let bg_prompt = wire.iter().any(|msg| {
        msg["method"] == "session/prompt"
            && msg["params"]["prompt"]
                .to_string()
                .contains("Complete the memory request in JSON.")
    });
    ensure!(
        bg_new["params"]["mcpServers"] == json!([]) && bg_model_set && bg_prompt,
        "unexpected Antigravity background wire trace: {wire:?}"
    );
    Ok(())
}
