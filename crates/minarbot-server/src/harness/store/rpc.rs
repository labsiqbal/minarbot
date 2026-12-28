//! JSON-RPC requests to a harness process.

use crate::data::error;
use crate::harness::{process::Process, Result};
use crate::web::Failure;
use serde_json::{json, Value};
use std::time::Duration;

pub(in crate::harness) async fn rpc(
    process: &mut Process,
    seq: &mut i64,
    method: &str,
    params: Value,
) -> Result<Value> {
    rpc_keeping(process, seq, method, params, &mut Vec::new()).await
}

/// Like [`rpc`], and keeps what the engine wrote before it answered.
pub(super) async fn rpc_keeping(
    process: &mut Process,
    seq: &mut i64,
    method: &str,
    params: Value,
    early: &mut Vec<Value>,
) -> Result<Value> {
    let value = exchange(process, seq, method, params, early).await?;
    if let Some(failure) = value.get("error") {
        return Err(rejected(method, failure));
    }
    Ok(value["result"].clone())
}

pub(in crate::harness) async fn response(
    process: &mut Process,
    seq: &mut i64,
    method: &str,
    params: Value,
) -> Result<Value> {
    exchange(process, seq, method, params, &mut Vec::new()).await
}

async fn exchange(
    process: &mut Process,
    seq: &mut i64,
    method: &str,
    params: Value,
    early: &mut Vec<Value>,
) -> Result<Value> {
    *seq += 1;
    let id = *seq;
    process
        .send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
        .await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let value = process.next().await?;
            if value["id"] == id {
                return Ok(value);
            }
            early.push(value);
        }
    })
    .await
    .map_err(|_| {
        error(
            502,
            format!("Agent engine timed out during {method}. No automatic replay."),
        )
    })?
}
/// A JSON-RPC error from the harness, with the method and the harness's own
/// reason so the owner can act on it.
pub(in crate::harness) fn rejected(method: &str, failure: &Value) -> Failure {
    let reason: String = failure["message"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    let reason = reason.trim();
    error(
        502,
        if reason.is_empty() {
            format!("The harness rejected {method}. No automatic replay.")
        } else {
            format!("The harness rejected {method}: {reason}. No automatic replay.")
        },
    )
}
