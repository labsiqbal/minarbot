mod cdp;
mod tabs;
#[cfg(test)]
mod tests;
mod types;

use super::{error, Result};
use crate::AppState;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Request,
    },
    response::{IntoResponse, Response},
};
use cdp::{boot_browser, find_browser, read_packet, CdpPipe, VIEWPORT_H, VIEWPORT_W};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use tabs::SessionState;
use tokio::sync::mpsc;
use types::{Out, Track};

const MAX_SESSIONS: usize = 4;
static ACTIVE_SESSIONS: AtomicUsize = AtomicUsize::new(0);

struct SessionSlot;

impl SessionSlot {
    fn acquire() -> Option<Self> {
        ACTIVE_SESSIONS
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_SESSIONS).then_some(n + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        ACTIVE_SESSIONS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn upgrade(state: AppState, request: Request) -> Result<Response> {
    let origin = crate::text_header(request.headers(), "origin")
        .unwrap_or("")
        .to_owned();
    if request.headers().contains_key("authorization") || !crate::allowed(&state, Some(&origin)) {
        return Err(error(403, "Forbidden"));
    }
    let Some(slot) = SessionSlot::acquire() else {
        return Err(error(429, "Too many active browser preview tabs."));
    };
    let browser_bin = find_browser();
    let (mut parts, _) = request.into_parts();
    let upgrade = WebSocketUpgrade::from_request_parts(&mut parts, &state)
        .await
        .map_err(|_| error(400, "Invalid WebSocket upgrade."))?;
    Ok(upgrade
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |ws| async move {
            let _slot = slot;
            run_ws(ws, browser_bin).await;
        })
        .into_response())
}

async fn send_ws(ws: &mut WebSocket, value: &Value) -> bool {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

async fn execute_outputs(
    pipe: &CdpPipe,
    ws: &mut WebSocket,
    state: &mut SessionState,
    outputs: Vec<Out>,
) -> bool {
    for item in outputs {
        match item {
            Out::Cdp {
                session,
                method,
                params,
                track,
            } => {
                if let Some(id) = pipe.send(session.as_deref(), method, params).await {
                    state.record_sent(track, id);
                }
            }
            Out::ConfigureAndStart {
                session_id,
                target_id: _,
                navigate,
                make_active: _,
            } => {
                pipe.configure_session(&session_id).await;
                if let Some(url) = navigate {
                    let _ = pipe
                        .send(Some(&session_id), "Page.navigate", json!({ "url": url }))
                        .await;
                }
            }
            Out::SwitchActive {
                prev_session,
                next_session,
                next_target,
            } => {
                if let Some(prev) = prev_session {
                    pipe.stop_screencast(&prev).await;
                }
                let _ = pipe
                    .send(
                        None,
                        "Target.activateTarget",
                        json!({ "targetId": next_target }),
                    )
                    .await;
                pipe.start_screencast(&next_session).await;
                if let Some(id) = pipe.request_screenshot(&next_session).await {
                    state.record_sent(Track::Screenshot, id);
                }
            }
            Out::Ws(value) => {
                if !send_ws(ws, &value).await {
                    return false;
                }
            }
        }
    }
    true
}

async fn handle_input_cmd(pipe: &CdpPipe, session: &str, cmd: &Value) {
    match cmd["type"].as_str() {
        Some("mouse") => {
            let Some(kind) = cmd["kind"]
                .as_str()
                .filter(|k| matches!(*k, "mousePressed" | "mouseReleased" | "mouseMoved"))
            else {
                return;
            };
            let x = cmd["x"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(VIEWPORT_W));
            let y = cmd["y"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(VIEWPORT_H));
            let button = match cmd["button"].as_str() {
                Some("right") => "right",
                Some("middle") => "middle",
                Some("left") => "left",
                _ => "none",
            };
            let buttons = cmd["buttons"].as_i64().unwrap_or(0).clamp(0, 7);
            let click_count = cmd["clickCount"].as_i64().unwrap_or(1).clamp(1, 3);
            let modifiers = cmd["modifiers"].as_i64().unwrap_or(0).clamp(0, 15);
            let _ = pipe
                .send(
                    Some(session),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": kind,
                        "x": x,
                        "y": y,
                        "button": button,
                        "buttons": buttons,
                        "clickCount": click_count,
                        "modifiers": modifiers
                    }),
                )
                .await;
        }
        Some("wheel") => {
            let x = cmd["x"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(VIEWPORT_W));
            let y = cmd["y"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(VIEWPORT_H));
            let dx = cmd["deltaX"].as_f64().unwrap_or(0.0).clamp(-2400.0, 2400.0);
            let dy = cmd["deltaY"].as_f64().unwrap_or(0.0).clamp(-2400.0, 2400.0);
            let _ = pipe
                .send(
                    Some(session),
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x,
                        "y": y,
                        "deltaX": dx,
                        "deltaY": dy
                    }),
                )
                .await;
        }
        Some("key") => {
            let Some(kind) = cmd["kind"]
                .as_str()
                .filter(|k| matches!(*k, "keyDown" | "keyUp"))
            else {
                return;
            };
            let key = cmd["key"].as_str().unwrap_or("");
            let code = cmd["code"].as_str().unwrap_or("");
            if key.len() > 32 || code.len() > 32 {
                return;
            }
            let vk = cmd["vk"].as_i64().unwrap_or(0).clamp(0, 255);
            let modifiers = cmd["modifiers"].as_i64().unwrap_or(0).clamp(0, 15);
            let mut params = json!({
                "type": kind,
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": modifiers
            });
            if kind == "keyDown" {
                if let Some(text) = cmd["text"]
                    .as_str()
                    .filter(|t| !t.is_empty() && t.len() <= 16)
                {
                    params["text"] = json!(text);
                    params["unmodifiedText"] = json!(text);
                }
            }
            let _ = pipe
                .send(Some(session), "Input.dispatchKeyEvent", params)
                .await;
        }
        Some("insertText") => {
            if let Some(text) = cmd["text"]
                .as_str()
                .filter(|t| !t.is_empty() && t.encode_utf16().count() <= 4000)
            {
                let _ = pipe
                    .send(Some(session), "Input.insertText", json!({ "text": text }))
                    .await;
            }
        }
        _ => {}
    }
}

async fn run_ws(mut ws: WebSocket, browser_bin: Option<PathBuf>) {
    let Some(bin_str) = browser_bin.as_ref().and_then(|p| p.to_str()) else {
        let _ = send_ws(
            &mut ws,
            &json!({
                "type": "unavailable",
                "message": "Chromium or Google Chrome is not installed on this host."
            }),
        )
        .await;
        return;
    };
    let Some(mut booted) = boot_browser(bin_str).await else {
        let _ = send_ws(
            &mut ws,
            &json!({
                "type": "unavailable",
                "message": "Headless Chromium failed to initialize."
            }),
        )
        .await;
        return;
    };

    booted.pipe.start_screencast(&booted.session_id).await;
    let mut state = SessionState::new(
        booted.target_id.clone(),
        booted.session_id,
        booted.browser_context_id,
    );
    let ready_tabs = state.tabs_snapshot();
    if !send_ws(
        &mut ws,
        &json!({
            "type": "ready",
            "width": VIEWPORT_W,
            "height": VIEWPORT_H,
            "tabs": ready_tabs["tabs"],
            "activeTabId": ready_tabs["activeTabId"],
        }),
    )
    .await
    {
        let _ = booted.child.kill().await;
        return;
    }

    let (cdp_tx, mut cdp_rx) = mpsc::channel::<Value>(64);
    let reader_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        while let Some(msg) = read_packet(&mut booted.reader, &mut buf).await {
            if cdp_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    loop {
        tokio::select! {
            cdp_msg = cdp_rx.recv() => {
                let Some(msg) = cdp_msg else {
                    break;
                };
                let outputs = state.handle_cdp_msg(&msg);
                if !execute_outputs(&booted.pipe, &mut ws, &mut state, outputs).await {
                    break;
                }
            }
            incoming = ws.recv() => {
                match incoming {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(cmd) = serde_json::from_str::<Value>(&raw) {
                            if matches!(
                                cmd["type"].as_str(),
                                Some("mouse" | "wheel" | "key" | "insertText")
                            ) {
                                if let Some(session) = state.active_session() {
                                    handle_input_cmd(&booted.pipe, session, &cmd).await;
                                }
                            } else {
                                let outputs = state.handle_client_cmd(&cmd);
                                if !execute_outputs(&booted.pipe, &mut ws, &mut state, outputs).await {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) if ws.send(Message::Pong(p.clone())).await.is_err() => {
                        break;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    reader_task.abort();
    let _ = booted.child.kill().await;
}
