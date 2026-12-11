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
use cdp::{boot_browser, find_browser, read_packet, CdpPipe};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tabs::SessionState;
use tokio::sync::mpsc;
use types::{Out, Track, ViewportSize, VIEWPORT_H, VIEWPORT_W};

const MAX_SESSIONS: usize = 4;
static ACTIVE_SESSIONS: AtomicUsize = AtomicUsize::new(0);
static PERSISTENT_IN_USE: AtomicBool = AtomicBool::new(false);

struct SessionSlot {
    persistent: bool,
}

impl SessionSlot {
    fn acquire(persistent: bool) -> Option<Self> {
        if persistent && PERSISTENT_IN_USE.swap(true, Ordering::SeqCst) {
            return None;
        }
        let ok = ACTIVE_SESSIONS
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_SESSIONS).then_some(n + 1)
            })
            .is_ok();
        if !ok {
            if persistent {
                PERSISTENT_IN_USE.store(false, Ordering::SeqCst);
            }
            return None;
        }
        Some(Self { persistent })
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        ACTIVE_SESSIONS.fetch_sub(1, Ordering::SeqCst);
        if self.persistent {
            PERSISTENT_IN_USE.store(false, Ordering::SeqCst);
        }
    }
}

fn wants_remember_login(query: Option<&str>) -> bool {
    query.is_some_and(|raw| {
        raw.split('&').any(|pair| {
            matches!(
                pair.split_once('='),
                Some(("remember", "1" | "true")) | Some(("persist", "1" | "true"))
            )
        })
    })
}

fn persistent_profile_path(state: &AppState) -> PathBuf {
    state
        .config
        .database
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
        .join("browser-preview-profile")
}

pub async fn upgrade(state: AppState, request: Request) -> Result<Response> {
    let origin = crate::text_header(request.headers(), "origin")
        .unwrap_or("")
        .to_owned();
    if request.headers().contains_key("authorization") || !crate::allowed(&state, Some(&origin)) {
        return Err(error(403, "Forbidden"));
    }
    let remember = wants_remember_login(request.uri().query());
    let persistent_profile = remember.then(|| persistent_profile_path(&state));
    let Some(slot) = SessionSlot::acquire(remember) else {
        let msg = if remember && PERSISTENT_IN_USE.load(Ordering::SeqCst) {
            "Another Remember-login browser tab is already active. Close it or turn off Remember login."
        } else {
            "Too many active browser preview tabs."
        };
        return Err(error(429, msg));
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
            run_ws(ws, browser_bin, persistent_profile).await;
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
                pipe.configure_session(&session_id, state.viewport).await;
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
                pipe.start_screencast(&next_session, state.viewport).await;
                if let Some(id) = pipe.request_screenshot(&next_session).await {
                    state.record_sent(Track::Screenshot, id);
                }
            }
            Out::ApplyViewport(viewport) => {
                let sessions: Vec<String> =
                    state.tabs.iter().map(|t| t.session_id.clone()).collect();
                for sid in &sessions {
                    pipe.set_viewport(sid, viewport).await;
                }
                if let Some(active_session) = state.active_session().map(str::to_owned) {
                    pipe.stop_screencast(&active_session).await;
                    pipe.start_screencast(&active_session, viewport).await;
                    if let Some(id) = pipe.request_screenshot(&active_session).await {
                        state
                            .pending_screenshots
                            .insert(id, state.active_target.clone());
                    }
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

async fn handle_input_cmd(pipe: &CdpPipe, session: &str, viewport: ViewportSize, cmd: &Value) {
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
                .clamp(0.0, f64::from(viewport.width));
            let y = cmd["y"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(viewport.height));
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
                .clamp(0.0, f64::from(viewport.width));
            let y = cmd["y"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, f64::from(viewport.height));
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

/// Extracts ONLY public visible page metadata and text (no cookies, localStorage, or session tokens).
const CAPTURE_PAGE_JS: &str = r#"(() => {
  const raw = (document.body && document.body.innerText) ? document.body.innerText : "";
  const cleaned = raw.replace(/\r\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim().slice(0, 6000);
  return JSON.stringify({
    url: String(location.href || ""),
    title: String(document.title || "").trim().slice(0, 200),
    text: cleaned
  });
})()"#;

struct PendingCapture {
    eval_id: Option<u64>,
    shot_id: Option<u64>,
    url: String,
    title: String,
    text: String,
    screenshot: Option<String>,
}

impl PendingCapture {
    fn is_ready(&self) -> bool {
        self.eval_id.is_none() && self.shot_id.is_none()
    }

    fn handle_cdp(&mut self, msg: &Value) -> bool {
        let Some(id) = msg["id"].as_u64() else {
            return false;
        };
        if self.eval_id == Some(id) {
            self.eval_id = None;
            if let Some(raw) = msg["result"]["result"]["value"].as_str() {
                if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    if let Some(u) = parsed["url"].as_str().filter(|u| !u.is_empty()) {
                        self.url = u.to_owned();
                    }
                    if let Some(t) = parsed["title"].as_str().filter(|t| !t.is_empty()) {
                        self.title = t.to_owned();
                    }
                    if let Some(txt) = parsed["text"].as_str() {
                        self.text = txt.to_owned();
                    }
                }
            }
            return true;
        }
        if self.shot_id == Some(id) {
            self.shot_id = None;
            if let Some(data) = msg["result"]["data"].as_str().filter(|d| !d.is_empty()) {
                self.screenshot = Some(data.to_owned());
            }
            return true;
        }
        false
    }

    fn payload(self) -> Value {
        json!({
            "type": "captured",
            "url": self.url,
            "title": self.title,
            "text": self.text,
            "screenshot": self.screenshot,
        })
    }
}

async fn run_ws(
    mut ws: WebSocket,
    browser_bin: Option<PathBuf>,
    persistent_profile: Option<PathBuf>,
) {
    let remember_login = persistent_profile.is_some();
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
    let Some(mut booted) = boot_browser(bin_str, persistent_profile.as_deref()).await else {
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

    booted
        .pipe
        .start_screencast(&booted.session_id, ViewportSize::default())
        .await;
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
            "rememberLogin": remember_login,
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

    let mut pending_capture: Option<PendingCapture> = None;

    loop {
        tokio::select! {
            cdp_msg = cdp_rx.recv() => {
                let Some(msg) = cdp_msg else {
                    break;
                };
                if let Some(cap) = pending_capture.as_mut() {
                    if cap.handle_cdp(&msg) {
                        if cap.is_ready() {
                            if let Some(finished) = pending_capture.take() {
                                if !send_ws(&mut ws, &finished.payload()).await {
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                }
                let outputs = state.handle_cdp_msg(&msg);
                if !execute_outputs(&booted.pipe, &mut ws, &mut state, outputs).await {
                    break;
                }
            }
            incoming = ws.recv() => {
                match incoming {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(cmd) = serde_json::from_str::<Value>(&raw) {
                            if cmd["type"].as_str() == Some("capturePage") {
                                let include_shot = cmd["includeScreenshot"].as_bool().unwrap_or(true);
                                let active_tab = state.tabs.iter().find(|t| t.target_id == state.active_target).cloned();
                                if let Some(tab) = active_tab {
                                    let eval_id = booted.pipe.send(
                                        Some(&tab.session_id),
                                        "Runtime.evaluate",
                                        json!({
                                            "expression": CAPTURE_PAGE_JS,
                                            "returnByValue": true,
                                        }),
                                    ).await;
                                    let shot_id = if include_shot {
                                        booted.pipe.send(
                                            Some(&tab.session_id),
                                            "Page.captureScreenshot",
                                            json!({ "format": "jpeg", "quality": 75 }),
                                        ).await
                                    } else {
                                        None
                                    };
                                    let cap = PendingCapture {
                                        eval_id,
                                        shot_id,
                                        url: tab.url,
                                        title: tab.title,
                                        text: String::new(),
                                        screenshot: None,
                                    };
                                    if cap.is_ready() {
                                        if !send_ws(&mut ws, &cap.payload()).await {
                                            break;
                                        }
                                    } else {
                                        pending_capture = Some(cap);
                                    }
                                }
                            } else if matches!(
                                cmd["type"].as_str(),
                                Some("mouse" | "wheel" | "key" | "insertText")
                            ) {
                                if let Some(session) = state.active_session() {
                                    handle_input_cmd(&booted.pipe, session, state.viewport, &cmd)
                                        .await;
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
