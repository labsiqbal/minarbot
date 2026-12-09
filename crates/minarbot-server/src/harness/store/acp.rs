//! Antigravity session setup, prompts and stream events over ACP.

use super::approval::approve;
use super::execute::{Flow, Stream, TurnContext};
use super::prepare::Prepared;
use super::rpc::rpc;
use crate::data::{error, string};
use crate::harness::{
    antigravity::{self, Account},
    process::{self, Process},
    Result,
};
use crate::mcp::codegraph;
use crate::web::Failure;
use serde_json::{json, Value};

pub(in crate::harness) fn acp_args() -> Vec<String> {
    vec!["acp".into()]
}

/// Initializes the harness and opens or loads its session. Returns the session
/// ID and, once the session exists, arms `notification` to cancel it.
pub(super) async fn start(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    seq: &mut i64,
    notification: &mut Option<Value>,
    prepared: &Prepared,
    account: Account,
) -> Result<String> {
    let TurnContext {
        state,
        runtime,
        token,
        binding,
        ..
    } = *ctx;
    let workspace = &binding.directory;
    let mcp_url = crate::mcp::url(state);
    let Prepared {
        native_model,
        codegraph,
        ..
    } = prepared;
    let saved = &ctx.saved;
    antigravity::initialize(process, seq, true).await?;
    let mut params = json!({"cwd":workspace,"mcpServers":[{"type":"http","name":"minarbot","url":mcp_url,"headers":[{"name":"Authorization","value":format!("Bearer {token}")}]}]});
    codegraph::Server::configure(codegraph.as_ref(), runtime, &mut params);
    if let Some(id) = saved {
        params["sessionId"] = json!(id);
    }
    let setup = antigravity::session(
        process,
        seq,
        account,
        if saved.is_some() {
            "session/load"
        } else {
            "session/new"
        },
        params,
    )
    .await?;
    let session = saved
        .clone()
        .unwrap_or_else(|| string(&setup, "sessionId").into());
    if !session.is_empty() && session.len() <= 256 {
        *notification =
            Some(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    }
    let models = antigravity::session_models(&setup);
    {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection.execute("INSERT INTO harness_catalog VALUES(?,?) ON CONFLICT(runtime) DO UPDATE SET models=excluded.models",[runtime,json!(models).to_string().as_str()])?;
    }
    if antigravity::supervised(&setup) {
        rpc(
            process,
            seq,
            "session/set_mode",
            json!({"sessionId":session,"modeId":"default"}),
        )
        .await?;
    } else {
        return Err(error(
            502,
            "Agent engine has no supervised permission mode.",
        ));
    }
    if !native_model.is_empty() {
        rpc(
            process,
            seq,
            "session/set_model",
            json!({"sessionId":session,"modelId":native_model}),
        )
        .await?;
    }
    Ok(session)
}

/// Sends the prompt with the Minarbot context. Returns the prompt request ID.
pub(super) async fn prompt(
    process: &mut Process,
    stream: &mut Stream,
    instructions: &str,
    prompt: &str,
) -> Result<Value> {
    stream.seq += 1;
    let prompt_id = json!(stream.seq);
    stream.acp_segment += 1;
    process.send(json!({"jsonrpc":"2.0","id":stream.seq,"method":"session/prompt","params":{"sessionId":stream.session,"prompt":[{"type":"text","text":format!("<minarbot_context>\n{instructions}\n</minarbot_context>")},{"type":"text","text":prompt}]}})).await?;
    Ok(prompt_id)
}

/// Handles one message from the harness.
pub(super) async fn event(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    stream: &mut Stream,
    prompt_id: &Value,
    value: &Value,
) -> Result<Flow> {
    if value["id"] == *prompt_id {
        if value["result"]["stopReason"] != "end_turn" {
            return Err(process::stopped());
        }
        return Ok(Flow::Done);
    }
    let p = &value["params"];
    if value.get("id").is_some() {
        request(ctx, process, &stream.session, value).await?;
        return Ok(Flow::Next);
    }
    if value["method"] != "session/update" || p["sessionId"] != stream.session {
        return Ok(Flow::Next);
    }
    let update = &p["update"];
    if update["sessionUpdate"] == "agent_message_chunk" && update["content"]["type"] == "text" {
        stream.snapshot.text(
            string(&update["content"], "text"),
            Some(&format!("acp-{}", stream.acp_segment)),
            false,
        )?;
    }
    if ["tool_call", "tool_call_update"].contains(&string(update, "sessionUpdate")) {
        if update["sessionUpdate"] == "tool_call" {
            stream.acp_segment += 1;
        }
        stream.snapshot.tool(
            string(update, "toolCallId"),
            string(update, "title"),
            string(update, "status"),
            &update["rawInput"],
            &update["rawOutput"],
        )?;
    }
    Ok(Flow::Next)
}

/// Whether the harness asks to run a tool Minarbot itself gave the session.
/// Those tools enforce workspace grants and approvals on the server, so the
/// owner is not asked a second time here.
async fn own_tool(state: &crate::AppState, token: &str, call: &Value) -> bool {
    if let Some(tool) = antigravity::server_tool(call, "minarbot") {
        return crate::mcp::offers(state, token, tool).await;
    }
    antigravity::server_tool(call, "codegraph").is_some_and(|tool| {
        minarbot_codegraph::mcp_tools()
            .as_array()
            .is_some_and(|tools| tools.iter().any(|spec| spec["name"] == tool))
    })
}

/// Answers a file, permission or unsupported request from the harness.
async fn request(
    ctx: &TurnContext<'_>,
    process: &mut Process,
    session: &str,
    value: &Value,
) -> Result<()> {
    let TurnContext {
        state,
        turn,
        token,
        binding,
        ..
    } = *ctx;
    let p = &value["params"];
    if p["sessionId"] != session {
        process.send(json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":"Request unavailable in this Minarbot session."}})).await?;
        return Ok(());
    }
    if value["method"] == "fs/read_text_file" || value["method"] == "fs/write_text_file" {
        let result = crate::harness::fs::request(
            state,
            turn,
            binding,
            value["method"] == "fs/write_text_file",
            p,
            token,
        )
        .await;
        let reply = match result {
            Ok(v) => json!({"jsonrpc":"2.0","id":value["id"],"result":v}),
            Err(_) => {
                json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":"Request unavailable in this Minarbot session."}})
            }
        };
        process.send(reply).await?;
        return Ok(());
    }
    if value["method"] != "session/request_permission" {
        process.send(json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32601,"message":"Request unavailable in this Minarbot session."}})).await?;
        return Ok(());
    }
    let result = if value["method"] == "session/request_permission" {
        let input = &p["toolCall"];
        let allow = own_tool(state, token, input).await
            || approve(
                state,
                string(turn, "id"),
                match string(input, "kind") {
                    "execute" => "command",
                    "fetch" => "network",
                    "other" | "switch_mode" => "tool",
                    _ => "file",
                },
                input["rawInput"]["command"].as_str(),
                input["title"].as_str().unwrap_or("Allow Antigravity tool?"),
                input,
                token,
            )
            .await?;
        let option = p["options"].as_array().and_then(|opts| {
            opts.iter()
                .find(|o| o["kind"] == if allow { "allow_once" } else { "reject_once" })
        });
        option
            .map(|o| json!({"outcome":{"outcome":"selected","optionId":o["optionId"]}}))
            .unwrap_or(json!({"outcome":{"outcome":"cancelled"}}))
    } else {
        json!({})
    };
    process
        .send(json!({"jsonrpc":"2.0","id":value["id"],"result":result}))
        .await?;
    Ok(())
}
