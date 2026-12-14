use super::*;
use axum::{routing::post, Json, Router};
use std::io::{BufReader, Cursor};

type TestResult = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// A stand-in for Minarbot's `/mcp`: `tools/call` of `sized` answers with a
/// reply of `bytes` bytes, `garbage` with text that is not JSON, `broken`
/// with HTTP 500; anything else echoes its arguments.
async fn minarbot() -> std::result::Result<url::Url, Box<dyn std::error::Error + Send + Sync>> {
    let app = Router::new().route(
        "/mcp",
        post(|Json(message): Json<Value>| async move {
            let id = message["id"].clone();
            let arguments = &message["params"]["arguments"];
            match message["params"]["name"].as_str() {
                Some("sized") => {
                    let bytes = arguments["bytes"].as_u64().unwrap_or_default() as usize;
                    let envelope =
                        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":""}]}})
                            .to_string();
                    let text = "x".repeat(bytes.saturating_sub(envelope.len()));
                    (
                        axum::http::StatusCode::OK,
                        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":text}]}})
                            .to_string(),
                    )
                }
                Some("garbage") => (axum::http::StatusCode::OK, "not json".to_owned()),
                Some("broken") => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, String::new()),
                _ => (
                    axum::http::StatusCode::OK,
                    json!({"jsonrpc":"2.0","id":id,"result":{"echo":arguments}}).to_string(),
                ),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    crate::supervisor::spawn(
        "test fixture",
        async move { axum::serve(listener, app).await },
    );
    Ok(url::Url::parse(&format!("http://{address}/mcp"))?)
}

fn call(id: i64, name: &str, arguments: Value) -> String {
    json!({"method":"tools/call","params":{"name":name,"arguments":arguments},"jsonrpc":"2.0","id":id})
        .to_string()
}

/// Runs the bridge over `lines` and returns its replies.
async fn replies(
    lines: &[String],
) -> std::result::Result<Vec<Value>, Box<dyn std::error::Error + Send + Sync>> {
    let bridge = Bridge::new(minarbot().await?, "token".into(), REPLY_LIMIT)?;
    // A small buffer, so long lines arrive in many reads.
    let input = BufReader::with_capacity(4096, Cursor::new(lines.join("\n") + "\n"));
    let mut output = Vec::new();
    bridge.serve(input, &mut output).await?;
    Ok(String::from_utf8(output)?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?)
}

#[tokio::test]
async fn every_failed_request_gets_an_error_and_the_bridge_goes_on() -> TestResult {
    let oversized = call(7, "echo", json!({"text": "x".repeat(MCP_INPUT_LIMIT)}));
    let lines = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}).to_string(),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
        call(3, "sized", json!({"bytes": REPLY_LIMIT + 1})),
        call(4, "garbage", json!({})),
        call(5, "broken", json!({})),
        "{not json".to_owned(),
        oversized,
        String::new(),
        call(8, "echo", json!({"after": "everything"})),
    ];
    let replies = replies(&lines).await?;
    let summary: Vec<(Value, Value)> = replies
        .iter()
        .map(|reply| (reply["id"].clone(), reply["error"]["code"].clone()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (json!(1), Value::Null),
            (json!(3), json!(-32603)),
            (json!(4), json!(-32603)),
            (json!(5), json!(-32603)),
            (Value::Null, json!(-32700)),
            (json!(7), json!(-32600)),
            (json!(8), Value::Null),
        ]
    );
    let too_large = replies[1]["error"]["message"].as_str().unwrap_or_default();
    assert!(too_large.contains("16 MiB"), "{too_large}");
    assert_eq!(replies[6]["result"]["echo"]["after"], "everything");
    Ok(())
}

#[tokio::test]
async fn a_reply_within_every_tool_limit_is_delivered_once() -> TestResult {
    // An `html_preview` at its limit, and a screenshot of 8 MiB of base64.
    let sizes = [
        crate::files::rich_html::MCP_PREVIEW_LIMIT,
        8 * 1024 * 1024 + 4096,
    ];
    let lines: Vec<String> = sizes
        .iter()
        .zip(1..)
        .map(|(bytes, id)| call(id, "sized", json!({"bytes": bytes})))
        .collect();
    let replies = replies(&lines).await?;
    assert_eq!(replies.len(), sizes.len());
    for (reply, bytes) in replies.iter().zip(sizes) {
        assert!(reply.get("error").is_none(), "{}", reply["error"]);
        assert!(reply.to_string().len() >= bytes - 64);
    }
    Ok(())
}

#[test]
fn the_id_of_an_oversized_request_comes_from_its_end() {
    for (tail, id) in [
        (r#""x"}},"jsonrpc":"2.0","id":17}"#, json!(17)),
        (r#"..."id":"req-2"}"#, json!("req-2")),
        (r#"...,"id":"x"}}"#, Value::Null),
        (r#"..."id":3, "method":"x"}"#, Value::Null),
    ] {
        assert_eq!(tail_id(tail.as_bytes()), id, "{tail}");
    }
}
