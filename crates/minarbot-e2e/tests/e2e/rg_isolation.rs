//! End-to-end verification of per-agent isolation modes (#99):
//! - Default `personal` mode reuses the owner's signed-in CLI and host environment.
//! - Optional `sandboxed` mode runs in an isolated private `HOME` and Linux `bwrap`
//!   filesystem boundary where personal CLI files and ungranted host paths are unreachable.

use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
    providers::{self, AgentSpec},
};
use std::{fs, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn agents_default_to_personal_and_sandboxed_mode_isolates_home_and_host_files() -> Result<()>
{
    let root = TestRoot::new()?;
    let workspace = root.dir("agent-workspace")?;
    let ungranted = root.dir("ungranted-host-secrets")?;
    fs::write(workspace.join("allowed.txt"), "workspace-ok")?;
    fs::write(ungranted.join("secret.txt"), "top-secret-host-file")?;

    // Build a probe ACP harness script that checks what paths and $HOME it can see.
    let probe_dir = root.dir("probe-bin")?;
    let probe = probe_dir.join("probe-agy");
    let script = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time, urllib.request

if "--version" in sys.argv:
    print("agy 1.5.25")
    sys.exit(0)
if "--help" in sys.argv or "-h" in sys.argv:
    print("Commands:\\n  acp  Run ACP server")
    sys.exit(0)

session = "probe-session"
servers = {}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method", "")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}}), flush=True)
    elif method == "session/list":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessions": []}}), flush=True)
    elif method in ("session/new", "session/load"):
        servers = {s["name"]: s for s in msg["params"].get("mcpServers", [])}
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session, "models": {"currentModelId": "probe-1", "availableModels": [{"modelId": "probe-1", "name": "Probe"}]}, "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]}}}), flush=True)
    elif method in ("session/set_mode", "session/set_model"):
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}), flush=True)
    elif method == "session/prompt":
        while os.path.isfile("holding"):
            time.sleep(0.05)
        ungranted_path = os.environ.get("PROBE_UNGRANTED", "")
        owner_home = os.environ.get("PROBE_OWNER_HOME", "")
        report = {
            "home": os.environ.get("HOME", ""),
            "workspace_ok": os.path.isfile("allowed.txt"),
            "ungranted_visible": bool(ungranted_path and os.path.exists(ungranted_path)),
            "owner_ssh_visible": bool(owner_home and os.path.exists(os.path.join(owner_home, ".ssh"))),
            "owner_claude_visible": bool(owner_home and os.path.exists(os.path.join(owner_home, ".claude"))),
        }
        if os.path.isfile("probe.rs"):
            mcp = servers["minarbot"]
            headers = {h["name"]: h["value"] for h in mcp["headers"]}
            headers["Content-Type"] = "application/json"
            request = json.dumps({"jsonrpc":"2.0","id":1,"method":"tools/list"}).encode()
            with urllib.request.urlopen(urllib.request.Request(mcp["url"], request, headers), timeout=5) as r:
                tools = json.load(r)["result"]["tools"]
                report["shell"] = any(t["name"] == "run_shell" for t in tools)
            if sys.platform == "linux":
                report["toolchain"] = os.path.isdir(os.path.join(os.getenv("RUSTUP_HOME", ""), "toolchains"))
                report["private_cargo"] = os.getenv("CARGO_HOME") == os.path.join(os.environ["HOME"], ".cargo")
                # Rust invokes cc for the final link. A working Rustup shim alone
                # cannot verify that the system compiler resolves in either sandbox.
                command = "echo 'int main(void){return 0;}' | cc -x c - -o /tmp/link-test && /tmp/link-test"
                linked = subprocess.run(["/bin/sh","-c",command], capture_output=True, timeout=10)
                report["linked"] = linked.returncode == 0
                probe = {"name":"run_shell","arguments":{"command":command + " && cargo --version"}}
                body = {"jsonrpc":"2.0","id":3,"method":"tools/call","params":probe}
                req = urllib.request.Request(mcp["url"], json.dumps(body).encode(), headers)
                with urllib.request.urlopen(req, timeout=10) as r:
                    report["cargo"] = "rustup-ok" in r.read().decode()
            if "codegraph" in servers:
                graph = servers["codegraph"]
                index = graph["args"][-1]
                report["read_only"] = bool(os.statvfs(index).f_flag & os.ST_RDONLY)
                query = {"name":"codegraph_search","arguments":{"query":"SandboxSymbol"}}
                message = {"jsonrpc":"2.0","id":2,"method":"tools/call","params":query}
                call = subprocess.run([graph["command"], *graph["args"]], capture_output=True,
                                      text=True, input=json.dumps(message) + "\n", timeout=10)
                report["found_symbol"] = call.returncode == 0 and "probe.rs" in call.stdout
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": json.dumps(report)}}}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}), flush=True)
"#;
    fs::write(&probe, script)?;
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755))?;

    let personal_id = new_id();
    let sandboxed_id = new_id();
    let codex_agent_id = new_id();
    let codex_ws = root.dir("codex-sandbox-ws")?;
    #[cfg(target_os = "linux")]
    {
        root.dir("home/.rustup/toolchains")?;
        let rustup = root.dir("home/.cargo/bin")?.join("rustup");
        fs::write(
            &rustup,
            "#!/bin/sh\ntest -d \"$RUSTUP_HOME/toolchains\" && test -n \"$CARGO_HOME\" && test ! -f \"$CARGO_HOME/credentials.toml\" && echo rustup-ok\n",
        )?;
        fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755))?;
        std::os::unix::fs::symlink("rustup", root.path().join("home/.cargo/bin/cargo"))?;
        fs::write(root.path().join("home/.cargo/credentials.toml"), "private")?;
    }
    let app = root
        .start(
            ServerConfig::new()
                .workspace(&personal_id, &workspace, true)
                .workspace(&sandboxed_id, &workspace, true)
                .workspace(&codex_agent_id, &codex_ws, true),
        )
        .await?;

    let host_home = std::env::var("HOME").unwrap_or_default();
    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "probe-agy",
            "kind": "antigravity",
            "displayName": "Probe AGY",
            "enabled": true,
            "binaryPath": probe,
            "environment": [
                {"name": "PROBE_UNGRANTED", "value": ungranted.join("secret.txt"), "secret": false},
                {"name": "PROBE_OWNER_HOME", "value": host_home, "secret": false}
            ]
        }),
        201,
    )
    .await?;

    // 1. Default agent uses `personal` mode and sees the host environment directly.
    let created = AgentSpec::new("Personal Builder")
        .field("id", personal_id.clone())
        .field("model", "probe-1")
        .instance("probe-agy")
        .create(&app)
        .await?;
    ensure!(
        created["isolationMode"] == "personal",
        "default isolationMode must be personal: {created}"
    );
    let t1 = new_id();
    let p_turns = format!("/api/agents/{personal_id}/turns");
    app.post_expect(&p_turns, json!({"id": t1, "text": "Probe personal"}), 202)
        .await?;
    let done1 = app
        .wait_row(&p_turns, &t1, |row| row["status"] == "done")
        .await?;
    let report1: Value = serde_json::from_str(done1["reply"].as_str().ok_or("reply 1")?)?;
    ensure!(
        report1["workspace_ok"] == true,
        "personal workspace: {report1}"
    );
    ensure!(
        report1["ungranted_visible"] == true,
        "personal mode should not hide host filesystem: {report1}"
    );
    let inspect1 = app
        .get_expect(&format!("/api/turns/{t1}/inspect"), 200)
        .await?;
    ensure!(
        inspect1["isolationMode"] == "personal" && inspect1["filesystemSandbox"] == false,
        "personal turn inspect: {inspect1}"
    );

    // A project with its own sandbox must not inherit the machine's
    // account files even when the member normally works in Personal mode.
    let project = app
        .post(
            "/api/projects",
            json!({
                "id":new_id(),"name":"Compiler","confirmWrite":true,
                "members":[{"agent":personal_id,"write":true}],"folders":[{"mode":"new"}]
            }),
        )
        .await?;
    let project_id = project["id"].as_str().ok_or("missing project")?;
    let directory = std::path::Path::new(project["folders"][0].as_str().ok_or("missing folder")?);
    let section = project["sections"][0]["id"]
        .as_str()
        .ok_or("missing section")?;
    let turns = format!("/api/channels/{section}/turns");
    let api = format!("/api/projects/{project_id}/development");
    let settings = json!({
            "id":new_id(),"revision":0,"repo":"team/app","base":"main",
            "github":false,"sandbox":true,"prefixes":"agents/",
            "members":[{"agent":personal_id,"git":"off"}]
    });
    // A Personal engine already running in this project must not suddenly
    // survive a change to its isolation boundary.
    fs::write(directory.join("holding"), "")?;
    let before = new_id();
    app.post(
        &turns,
        json!({"id":before,"recipient":personal_id,"text":"Before sandbox"}),
    )
    .await?;
    app.wait_row(&turns, &before, |row| row["status"] == "running")
        .await?;
    let gated = app.post_expect(&api, settings.clone(), 409).await;
    fs::remove_file(directory.join("holding"))?;
    gated?;
    app.wait_row(&turns, &before, |row| row["status"] == "done")
        .await?;
    fs::write(directory.join("probe.rs"), "pub struct SandboxSymbol;")?;
    app.post(&api, settings).await?;
    let task = new_id();
    app.post(
        &turns,
        json!({"id":task,"recipient":personal_id,"text":"Probe project"}),
    )
    .await?;
    let result = app
        .wait_row(&turns, &task, |row| {
            row["status"] == "done" || row["status"] == "failed"
        })
        .await?;
    ensure!(
        result["status"] == "done",
        "project turn failed: {}",
        result["error"]
    );
    let report: Value =
        serde_json::from_str(result["reply"].as_str().ok_or("missing project reply")?)?;
    ensure!(
        report["ungranted_visible"] == false
            && report["home"] != report1["home"]
            && report["workspace_ok"] == false,
        "project used personal files: {report}"
    );
    ensure!(report["shell"] == true, "shell tool unavailable: {report}");
    #[cfg(target_os = "linux")]
    ensure!(
        report["read_only"] == true && report["found_symbol"] == true,
        "the engine could not query the read-only project index: {report}"
    );
    #[cfg(target_os = "linux")]
    ensure!(
        report["toolchain"] == true
            && report["private_cargo"] == true
            && report["linked"] == true
            && report["cargo"] == true,
        "toolchains should work without the owner's Cargo home: {report}"
    );
    let inspect = app.get(&format!("/api/turns/{task}/inspect")).await?;
    ensure!(
        inspect["filesystemSandbox"] == true && inspect["isolationMode"] == "sandboxed",
        "project sandbox missing: {inspect}"
    );
    let inspect = app.get(&format!("/api/turns/{t1}/inspect")).await?;
    ensure!(
        inspect["isolationMode"] == "personal",
        "project changed unrelated DM"
    );

    // 2. Agent created or edited with `isolationMode: "sandboxed"` isolates HOME and mounts bwrap.
    let sb_created = AgentSpec::new("Untrusted Webhook Worker")
        .field("id", sandboxed_id.clone())
        .field("model", "probe-1")
        .field("isolationMode", "sandboxed")
        .instance("probe-agy")
        .create(&app)
        .await?;
    ensure!(
        sb_created["isolationMode"] == "sandboxed",
        "sandboxed agent creation: {sb_created}"
    );
    let t2 = new_id();
    let s_turns = format!("/api/agents/{sandboxed_id}/turns");
    app.post_expect(&s_turns, json!({"id": t2, "text": "Probe sandboxed"}), 202)
        .await?;
    let done2 = app
        .wait_row(&s_turns, &t2, |row| row["status"] == "done")
        .await?;
    let report2: Value = serde_json::from_str(done2["reply"].as_str().ok_or("reply 2")?)?;
    ensure!(
        report2["workspace_ok"] == true,
        "sandboxed workspace must remain accessible: {report2}"
    );
    ensure!(
        report2["home"]
            .as_str()
            .is_some_and(|h| h != host_home && !h.is_empty()),
        "sandboxed HOME must be private: {report2}"
    );
    ensure!(
        report2["ungranted_visible"] == false
            && report2["owner_ssh_visible"] == false
            && report2["owner_claude_visible"] == false,
        "sandboxed turn leaked ungranted host paths: {report2}"
    );
    let inspect2 = app
        .get_expect(&format!("/api/turns/{t2}/inspect"), 200)
        .await?;
    ensure!(
        inspect2["isolationMode"] == "sandboxed" && inspect2["filesystemSandbox"] == true,
        "sandboxed turn inspect: {inspect2}"
    );

    // 3. Also verify Fake::Codex works seamlessly in sandboxed mode with copied auth.json and isolated CODEX_HOME.
    providers::fake_instance(&app, "codex-main", Fake::Codex).await?;
    app.post_expect(
        "/api/agents",
        json!({
            "id": codex_agent_id,
            "name": "Sandboxed Codex",
            "model": "gpt-5.4",
            "instructions": "Work safely.",
            "providerInstance": "codex-main",
            "isolationMode": "sandboxed"
        }),
        201,
    )
    .await?;
    let t3 = new_id();
    let c_turns = format!("/api/agents/{codex_agent_id}/turns");
    app.post_expect(
        &c_turns,
        json!({"id": t3, "text": "Hello sandboxed codex"}),
        202,
    )
    .await?;
    app.wait_row(&c_turns, &t3, |row| row["status"] == "done")
        .await?;
    let log = fakes::native_log(&codex_ws)?;
    ensure!(
        log.iter().any(|entry| {
            entry["home"]
                .as_str()
                .is_some_and(|h| h != host_home && h.contains("session-"))
                && entry["codexHome"]
                    .as_str()
                    .is_some_and(|ch| ch.contains("session-"))
        }),
        "Fake::Codex did not run inside isolated HOME/CODEX_HOME: {log:?}"
    );
    Ok(())
}

/// A Sandboxed agent's engine has a network and process list of its own: the
/// server, this machine's loopback and private networks are out of reach, the
/// proxy refuses them too, and the turn's own Minarbot tools answer only with
/// the turn's token.
#[tokio::test]
async fn a_sandboxed_agent_reaches_only_the_proxy_and_its_own_tools() -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("sandboxed-network-ws")?;
    let agent = new_id();
    let app = root
        .start(ServerConfig::new().workspace(&agent, &workspace, true))
        .await?;
    let server = app
        .origin()
        .strip_prefix("http://")
        .ok_or("server origin")?
        .to_owned();
    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(), "instanceId": "probe-agy", "kind": "antigravity",
            "displayName": "Probe AGY", "enabled": true,
            "binaryPath": fakes::path(Fake::Antigravity)?,
            "environment": [{"name": "PROBE_SERVER", "value": server, "secret": false}]
        }),
        201,
    )
    .await?;
    AgentSpec::new("Sandboxed probe")
        .field("id", agent.clone())
        .field("model", "gemini-4-neon-high")
        .field("isolationMode", "sandboxed")
        .instance("probe-agy")
        .create(&app)
        .await?;
    let turns = format!("/api/agents/{agent}/turns");
    let turn = new_id();
    app.post_expect(
        &turns,
        json!({"id": turn, "text": "probe-sandbox-network"}),
        202,
    )
    .await?;
    let done = app
        .wait_row(&turns, &turn, |row| {
            ["done", "failed"].contains(&row["status"].as_str().unwrap_or(""))
        })
        .await?;
    let report: Value = serde_json::from_str(done["reply"].as_str().ok_or("no reply")?)
        .map_err(|error| format!("{error}: {done}"))?;
    ensure!(
        report["direct"] == "ConnectionRefused",
        "the server is reachable from the sandbox: {report}"
    );
    for target in ["server", "loopback", "localhost", "private", "metadata"] {
        ensure!(
            report["proxy"][target] == "403",
            "the proxy let {target} through: {report}"
        );
    }
    ensure!(
        report["mcp"] == "200" && report["mcpWrongToken"] == "401",
        "the turn's tools: {report}"
    );
    ensure!(
        report["ownerApi"] == "404" && report["ownerApiWithOrigin"] == "404",
        "the owner API is reachable from the sandbox: {report}"
    );
    ensure!(
        report["pid1"] == "bwrap" && report["processes"].as_u64().is_some_and(|n| n <= 4),
        "the sandbox sees processes beyond its own: {report}"
    );
    Ok(())
}
