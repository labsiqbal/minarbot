//! The `fake-gateway` peer driven over stdio, as the G* self-tests use it.

use super::{Peer, TOKEN};
use minarbot_testkit::{
    ensure, fakes, fakes::Fake, model::ScriptedModel, workspace::TempWorkspace, Result,
};
use serde_json::{json, Value};

pub(super) async fn gateway(
    workspace: &TempWorkspace,
    model: &ScriptedModel,
    mcp: &str,
    extra: &[(&str, &str)],
) -> Result<Peer> {
    let home = fakes::codex_provider_home(workspace.path().join("home"), &model.base_url(), None)?;
    let mut env = vec![
        ("CODEX_HOME", home.to_str().ok_or("non-UTF-8 home")?),
        ("MINARBOT_PROVIDER_KEY", "provider-key"),
        ("MINARBOT_MCP_TOKEN", TOKEN),
    ];
    env.extend_from_slice(extra);
    let mut peer = Peer::spawn(Fake::Gateway, &["app-server"], workspace.path(), &env).await?;
    peer.send(json!({"id": 1, "method": "initialize"})).await?;
    peer.expect("initialize", |v| v["id"] == 1).await?;
    let mut params = json!({"threadId": "thread-1", "cwd": workspace.path(), "model": "work"});
    if !mcp.is_empty() {
        params["config"] = json!({"mcp_servers": {"minarbot": {"url": mcp, "bearer_token_env_var": "MINARBOT_MCP_TOKEN"}}});
    }
    peer.send(json!({"id": 2, "method": "thread/start", "params": params}))
        .await?;
    peer.expect("thread", |v| v["id"] == 2).await?;
    Ok(peer)
}

pub(super) async fn gateway_turn(peer: &mut Peer, id: u64, text: &str) -> Result<Value> {
    peer.seen.clear();
    peer.send(json!({"id": id, "method": "turn/start", "params": {"threadId": "thread-1", "input": [{"type": "text", "text": text}]}})).await?;
    let end = peer
        .expect("turn end", |v| {
            v["method"] == "turn/completed" || v["method"] == "error"
        })
        .await?;
    let leaked = peer
        .seen
        .iter()
        .any(|v| v.to_string().contains("provider-key"));
    ensure!(
        !leaked,
        "the provider key reached the gateway output: {:?}",
        peer.seen
    );
    Ok(end)
}
