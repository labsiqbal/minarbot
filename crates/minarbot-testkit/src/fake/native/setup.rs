//! `NATIVE_SETUP_FIXTURE`: a profile setup turn that saves the profile
//! through Minarbot's MCP server.

use super::{check, uuid, Result, Shared};
use serde_json::{json, Value};

pub(super) async fn native_setup(peer: &Shared) -> Result<()> {
    let url = peer.with(|state| state.mcp_url.clone());
    let token = std::env::var("MINARBOT_MCP_TOKEN").unwrap_or_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let call = |name: &'static str, arguments: Value| {
        let request = client
            .post(&url)
            .bearer_auth(&token)
            .header("Accept", "application/json, text/event-stream")
            .json(
                &json!({"jsonrpc": "2.0", "id": uuid(), "method": "tools/call",
                "params": {"name": name, "arguments": arguments}}),
            );
        async move {
            let response = request.send().await?;
            let status = response.status().as_u16();
            let body: Value = response.json().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((status, body))
        }
    };
    let (status, _) = call(
        "create_text_file",
        json!({"name": "forbidden", "text": "x"}),
    )
    .await?;
    check(
        status == 403,
        format!("create_text_file returned {status}, expected 403"),
    )?;
    let (_, body) = call(
        "edit_profile",
        json!({"revision": 1, "name": "Native assistant", "instructions": "Native setup saved."}),
    )
    .await?;
    check(!body["result"].is_null(), body.to_string())?;
    check(
        crate::protocol::tool_object(&body["result"])["revision"] == 2,
        body.to_string(),
    )?;
    peer.finish(true);
    Ok(())
}
