//! What the fake Codex checks of Minarbot's requests, and its model list
//! (ids N5, N6 and N35 in `docs/testing.md`).

use super::{codex, thread_params, Peer, TOKEN};
use minarbot_testkit::{ensure, fakes::Fake, workspace::TempWorkspace, Result};
use serde_json::json;

#[tokio::test]
async fn n5_n6_codex_thread_and_turn_assertions_fail_the_peer() -> Result<()> {
    let workspace = TempWorkspace::new()?;
    let mut bad = thread_params(&workspace, "http://example.com/mcp");
    for (field, value) in [
        ("approvalPolicy", json!("never")),
        ("cwd", json!("/elsewhere")),
    ] {
        let mut params = thread_params(&workspace, "http://127.0.0.1:9/mcp");
        params[field] = value;
        let mut peer = Peer::spawn(
            Fake::Codex,
            &["app-server"],
            workspace.path(),
            &[("MINARBOT_MCP_TOKEN", TOKEN)],
        )
        .await?;
        peer.send(json!({"id": 2, "method": "thread/start", "params": params}))
            .await?;
        ensure!(peer.exit().await?.0 == Some(1), "N5 {field} accepted");
    }
    let mut peer = Peer::spawn(
        Fake::Codex,
        &["app-server"],
        workspace.path(),
        &[("MINARBOT_MCP_TOKEN", TOKEN)],
    )
    .await?;
    peer.send(json!({"id": 2, "method": "thread/start", "params": bad.take()}))
        .await?;
    ensure!(
        peer.exit().await?.0 == Some(1),
        "N5 non-loopback MCP accepted"
    );
    let mut own = thread_params(&workspace, "http://127.0.0.1:9/mcp");
    own["config"]["project_doc_max_bytes"] = json!(32768);
    let mut peer = Peer::spawn(
        Fake::Codex,
        &["app-server"],
        workspace.path(),
        &[("MINARBOT_MCP_TOKEN", TOKEN)],
    )
    .await?;
    peer.send(json!({"id": 2, "method": "thread/start", "params": own}))
        .await?;
    ensure!(
        peer.exit().await?.0 == Some(1),
        "N5 Codex reading the workspace instructions accepted"
    );
    let mut leak = thread_params(&workspace, "http://127.0.0.1:9/mcp");
    leak["config"]["shell_environment_policy.set"] = json!({"TOKEN": TOKEN});
    let mut peer = Peer::spawn(
        Fake::Codex,
        &["app-server"],
        workspace.path(),
        &[("MINARBOT_MCP_TOKEN", TOKEN)],
    )
    .await?;
    peer.send(json!({"id": 2, "method": "thread/start", "params": leak}))
        .await?;
    ensure!(
        peer.exit().await?.0 == Some(1),
        "N5 token in shell environment accepted"
    );
    let mut peer = codex(&workspace, &[]).await?;
    peer.send(json!({"id": 3, "method": "turn/start", "params": {"threadId": "thread-1",
        "input": [{"type": "text", "text": "x"}], "sandboxPolicy": {"type": "workspaceWrite", "networkAccess": true}}}))
        .await?;
    ensure!(
        peer.exit().await?.0 == Some(1),
        "N6 network sandbox accepted"
    );
    Ok(())
}

#[tokio::test]
async fn n35_codex_lists_one_default_model() -> Result<()> {
    let workspace = TempWorkspace::new()?;
    let mut peer = codex(&workspace, &[]).await?;
    peer.send(json!({"id": 3, "method": "model/list", "params": {}}))
        .await?;
    let list = peer.expect("model list", |v| v["id"] == 3).await?;
    ensure!(
        list["result"]["data"][0]["id"] == "fixture"
            && list["result"]["data"][0]["isDefault"] == true
            && list["result"]["nextCursor"].is_null(),
        "N35 model/list: {list}"
    );
    peer.exit().await?;
    Ok(())
}
