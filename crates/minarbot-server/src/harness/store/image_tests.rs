//! What each engine receives on its input for a prompt with an image: a
//! native image block of its own protocol, or a plain note when it cannot
//! take images, and never the picture as base64 in the prompt text.

use super::images::{NOT_SHOWN, SENT};
use super::run::run;
use crate::harness::process::ProbeHome;
use crate::{data, turns, AppState};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

type Result<T = ()> = crate::db::Result<T>;

/// Answers the line the engine fake reads after the start-up exchange: the
/// fake writes the prompt to `input`, waits for `release`, then finishes.
const WAIT: &str = r#"printf '%s\n' "$request" > input.tmp && mv input.tmp input
while [ ! -e release ]; do sleep 0.02; done
"#;

fn claude() -> String {
    format!(
        r#"#!/bin/sh
read -r request
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init","response":{{"hook_on_failure_supported":true}}}}}}'
read -r request
{WAIT}printf '%s\n' '{{"type":"assistant","message":{{"id":"m","role":"assistant","content":[{{"type":"text","text":"Seen."}}]}}}}'
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"Seen.","usage":{{}}}}'
while read -r request; do :; done
"#
    )
}

fn codex() -> String {
    format!(
        r#"#!/bin/sh
read -r request
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"userAgent":"fixture"}}}}'
read -r request
read -r request
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"thread":{{"id":"fixture"}}}}}}'
read -r request
{WAIT}printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"turn":{{"id":"turn"}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"fixture","itemId":"message","delta":"Seen."}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"fixture","turn":{{"id":"turn","status":"completed"}}}}}}'
while read -r request; do :; done
"#
    )
}

/// Antigravity over ACP; `image` is what `initialize` says about images.
fn antigravity(image: bool) -> String {
    format!(
        r#"#!/bin/sh
read -r request
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"promptCapabilities":{{"image":{image},"audio":false,"embeddedContext":true}}}}}}}}'
read -r request
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"fixture","modes":{{"availableModes":[{{"id":"default"}}]}}}}}}'
read -r request
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
read -r request
{WAIT}printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"fixture","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Seen."}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":4,"result":{{"stopReason":"end_turn"}}}}'
while read -r request; do :; done
"#
    )
}

/// Pi over RPC; `input` is what its model reads.
fn pi(input: &str) -> String {
    format!(
        r#"#!/bin/sh
read -r request
printf '%s\n' '{{"id":1,"type":"response","command":"get_state","success":true,"data":{{"model":{{"provider":"fixture","id":"model","input":{input}}}}}}}'
read -r request
printf '%s\n' '{{"id":2,"type":"response","command":"get_commands","success":true,"data":{{"commands":[]}}}}'
read -r request
{WAIT}printf '%s\n' '{{"type":"message_end","message":{{"role":"assistant","stopReason":"stop","content":[{{"type":"text","text":"Seen."}}]}}}}'
printf '%s\n' '{{"type":"agent_end"}}'
while read -r request; do :; done
"#
    )
}

/// A small PNG and its base64.
fn picture() -> Result<String> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(12, 8, |x, y| {
        image::Rgb([(x * 20) as u8, (y * 30) as u8, 120])
    }))
    .write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )?;
    Ok(STANDARD.encode(bytes))
}

/// The current request with an attached image.
fn attachment(data: &str) -> Vec<Value> {
    vec![
        json!({"role":"system","content":"Rules"}),
        json!({"role":"user","content":[
            {"type":"text","text":"Describe the attached picture."},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}}
        ]}),
    ]
}

/// A resumed task whose journal replays a saved desktop screenshot.
fn replayed_screenshot(data: &str) -> Vec<Value> {
    let call = json!({"id":"call","type":"function","function":{"name":"computer_screenshot","arguments":"{}"}});
    vec![
        json!({"role":"system","content":"Rules"}),
        json!({"role":"user","content":"Check the desktop."}),
        json!({"role":"assistant","content":null,"tool_calls":[call]}),
        json!({"role":"tool","tool_call_id":"call","content":"{}"}),
        json!({"role":"user","content":[
            {"type":"text","text":"Saved agent desktop screenshot (reference data, captured before this task resumed)."},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}}
        ]}),
    ]
}

/// What the engine fake for `runtime` read as its prompt, and whether
/// `read_attachment` would have found the turn's images already shown
/// while the engine ran.
struct Received {
    input: Value,
    shown: bool,
}

async fn send(runtime: &str, script: &str, messages: &[Value]) -> Result<Received> {
    let scratch = ProbeHome::new()?;
    let executable = scratch.0.join(format!("fake-{runtime}"));
    std::fs::write(&executable, script)?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
    let config: crate::config::Config = serde_json::from_value(json!({
        "database":scratch.0.join("state.sqlite"),
        "harness":{"executables":{runtime:executable}},
        "workspaces":[{"agent":"agent","directory":scratch.0,"write":true}]
    }))?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::files::init(&database.connection)?;
    data::initialize(&database)?;
    turns::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::connectors::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::automation::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::harness::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::mcp::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::computer::initialize(&database.connection)?;
    database.connection.execute(
        "INSERT INTO provider_instances(id,kind,display_name) VALUES(?1,?1,'Engine')",
        [runtime],
    )?;
    database.connection.execute_batch(&format!(
        "INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('agent','Test','','','{runtime}','{{}}');
         INSERT INTO turns(id,agent,text,status,created) VALUES('turn','agent','Look','queued','');"
    ))?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        trial_pending: Arc::default(),
    };
    let input = scratch.0.join("input");
    let watch = async {
        let started = std::time::Instant::now();
        while !input.exists() {
            if started.elapsed() > Duration::from_secs(30) {
                return Err::<bool, Box<dyn std::error::Error + Send + Sync>>(
                    "the engine read no prompt".into(),
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let shown = state.turns.shown_images.shown("turn");
        std::fs::write(scratch.0.join("release"), "")?;
        Ok(shown)
    };
    let (ran, shown) = tokio::join!(run(&state, "turn", "", messages, "answer", false), watch);
    let shown = shown?;
    ran.map_err(|failure| failure.message)?;
    assert!(
        !state.turns.shown_images.shown("turn"),
        "still marked shown"
    );
    let input = serde_json::from_str(std::fs::read_to_string(input)?.trim())?;
    Ok(Received { input, shown })
}

fn text(value: &Value) -> Result<&str> {
    Ok(value.as_str().ok_or("text missing")?)
}

/// Checks the prompt text: a note where the image was, and no image data.
fn prompt_text(text: &str, data: &str, note: &str) {
    assert!(text.contains(note), "note missing from {text}");
    assert!(!text.contains(data), "image data in the prompt text");
    assert!(!text.contains("base64,"), "data URL in the prompt text");
}

#[tokio::test]
async fn claude_code_receives_an_attached_image_as_an_image_block() -> Result {
    let data = picture()?;
    for messages in [attachment(&data), replayed_screenshot(&data)] {
        let received = send("claude", &claude(), &messages).await?;
        let content = received.input["message"]["content"]
            .as_array()
            .ok_or("content is not a list of blocks")?;
        assert_eq!(content.len(), 2, "{content:?}");
        prompt_text(text(&content[0]["text"])?, &data, SENT);
        assert_eq!(
            content[1],
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
        );
        assert!(received.shown);
    }
    Ok(())
}

#[tokio::test]
async fn codex_receives_an_attached_image_as_an_input_item() -> Result {
    let data = picture()?;
    for messages in [attachment(&data), replayed_screenshot(&data)] {
        let received = send("codex", &codex(), &messages).await?;
        assert_eq!(received.input["method"], "turn/start");
        let input = received.input["params"]["input"]
            .as_array()
            .ok_or("input items")?;
        assert_eq!(input.len(), 2, "{input:?}");
        prompt_text(text(&input[0]["text"])?, &data, SENT);
        assert_eq!(
            input[1],
            json!({"type":"image","url":format!("data:image/png;base64,{data}")})
        );
        assert!(received.shown);
    }
    Ok(())
}

#[tokio::test]
async fn antigravity_receives_an_image_block_when_it_takes_images() -> Result {
    let data = picture()?;
    for messages in [attachment(&data), replayed_screenshot(&data)] {
        let received = send("antigravity", &antigravity(true), &messages).await?;
        assert_eq!(received.input["method"], "session/prompt");
        let blocks = received.input["params"]["prompt"]
            .as_array()
            .ok_or("prompt blocks")?;
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        prompt_text(text(&blocks[1]["text"])?, &data, SENT);
        assert_eq!(
            blocks[2],
            json!({"type":"image","mimeType":"image/png","data":data})
        );
        assert!(received.shown);
    }
    Ok(())
}

#[tokio::test]
async fn an_engine_without_images_is_told_plainly_and_gets_no_base64() -> Result {
    let data = picture()?;
    let received = send("antigravity", &antigravity(false), &attachment(&data)).await?;
    let blocks = received.input["params"]["prompt"]
        .as_array()
        .ok_or("prompt blocks")?;
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    prompt_text(text(&blocks[1]["text"])?, &data, NOT_SHOWN);
    assert!(!received.input.to_string().contains(&data));
    // `read_attachment` would not claim the picture is already included.
    assert!(!received.shown);

    let received = send("pi", &pi(r#"["text"]"#), &replayed_screenshot(&data)).await?;
    assert_eq!(received.input["type"], "prompt");
    assert!(received.input.get("images").is_none());
    prompt_text(text(&received.input["message"])?, &data, NOT_SHOWN);
    assert!(!received.shown);
    Ok(())
}

#[tokio::test]
async fn pi_receives_images_when_its_model_reads_them() -> Result {
    let data = picture()?;
    let received = send("pi", &pi(r#"["text","image"]"#), &attachment(&data)).await?;
    prompt_text(text(&received.input["message"])?, &data, SENT);
    assert_eq!(
        received.input["images"],
        json!([{"type":"image","mimeType":"image/png","data":data}])
    );
    Ok(())
}

#[tokio::test]
async fn a_large_photo_reaches_the_engine_prepared() -> Result {
    // A 2400x1800 noise picture is about 13 MB as a PNG; the engine gets it
    // scaled down and within the budget.
    let mut state: u64 = 7;
    let noisy = image::RgbImage::from_fn(2400, 1800, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let v = state.to_le_bytes();
        image::Rgb([v[0], v[1], v[2]])
    });
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(noisy).write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )?;
    let data = STANDARD.encode(&bytes);
    let received = send("claude", &claude(), &attachment(&data)).await?;
    let image = &received.input["message"]["content"][1];
    assert_eq!(image["source"]["media_type"], "image/jpeg");
    let sent = STANDARD.decode(text(&image["source"]["data"])?)?;
    assert!(sent.len() <= crate::media::model_image::PROMPT_IMAGE_BYTES);
    let decoded = image::load_from_memory(&sent)?;
    assert!(decoded.width() <= crate::media::model_image::LONG_EDGE);
    assert!(received.input.to_string().len() < 512 * 1024);
    Ok(())
}
