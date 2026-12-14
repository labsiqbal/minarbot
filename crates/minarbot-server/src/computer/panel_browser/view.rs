//! The owner's side of agents' Browser panel tabs.
//! `GET /api/browser-preview/agents` lists the agents browsing now, and
//! `/api/browser-preview/agents/{agent}/ws` streams an agent's active page and
//! carries the owner's pointer, wheel and keys to it.

use super::{
    super::{
        browser_preview::{input_event, Viewport},
        error, Result,
    },
    AgentBrowser,
};
use crate::{files::one, web::Failure, AppState};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Request,
    },
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

pub(in crate::computer) const PREFIX: &str = "/api/browser-preview/agents";
const VIEWPORT: Viewport = Viewport {
    width: 1280,
    height: 800,
};
/// How often a watched page is redrawn when nothing else changes it.
const REDRAW: Duration = Duration::from_millis(600);

pub(in crate::computer) async fn handle(state: &AppState, request: Request) -> Result<Response> {
    if request.headers().contains_key("authorization") {
        return Err(error(403, "Forbidden"));
    }
    let path = request.uri().path().to_owned();
    if path == PREFIX {
        if request.method() != axum::http::Method::GET {
            return Err(error(405, "Method not allowed."));
        }
        return Ok(Json(list(state).await?).into_response());
    }
    let origin = crate::text_header(request.headers(), "origin").unwrap_or("");
    if !crate::allowed(state, Some(origin)) {
        return Err(error(403, "Forbidden"));
    }
    let agent = path
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix("/ws"))
        .filter(|agent| !agent.is_empty() && !agent.contains('/'))
        .ok_or_else(|| error(404, "Not found."))?;
    let browser = state
        .turns
        .panel_browsers
        .get(agent)
        .ok_or_else(|| error(404, "This agent has no Browser panel tab open."))?;
    let access = crate::auth::pairing::BrowserAccess::of(&request);
    let (mut parts, _) = request.into_parts();
    let upgrade = WebSocketUpgrade::from_request_parts(&mut parts, state)
        .await
        .map_err(|_| error(400, "Invalid WebSocket upgrade."))?;
    let state = state.clone();
    Ok(upgrade
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |ws| {
            crate::auth::pairing::BrowserAccess::hold(access, state, watch(ws, browser))
        })
        .into_response())
}

async fn list(state: &AppState) -> Result<Value> {
    let running = state.turns.panel_browsers.running();
    // A navigation can commit after the agent's action returned.
    for (_, browser) in &running {
        browser.sync_page().await;
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let mut browsers = Vec::new();
    for (agent, browser) in running {
        let Some(row) = one(
            &guard.connection,
            "SELECT name FROM agents WHERE id=?",
            [&agent],
        )?
        else {
            continue;
        };
        let (url, title) = browser.page();
        browsers.push(json!({"agent":agent,"name":row["name"],"url":url,"title":title}));
    }
    Ok(json!({ "browsers": browsers }))
}

/// Counts the owner watching, so a watched browser never stops for idling.
struct Viewer(Arc<AgentBrowser>);

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.viewers.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn send(ws: &mut WebSocket, value: Value) -> bool {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

async fn watch(mut ws: WebSocket, browser: Arc<AgentBrowser>) {
    browser.viewers.fetch_add(1, Ordering::SeqCst);
    let viewer = Viewer(browser);
    let browser = &viewer.0;
    let ready = json!({"type":"ready","width":VIEWPORT.width,"height":VIEWPORT.height});
    if !send(&mut ws, ready).await {
        return;
    }
    let mut changed = browser.changed.subscribe();
    let mut redraw = tokio::time::interval(REDRAW);
    let mut last = String::new();
    loop {
        tokio::select! {
            _ = redraw.tick() => {}
            moved = changed.changed() => if moved.is_err() { break },
            incoming = ws.recv() => {
                match incoming {
                    Some(Ok(Message::Text(raw))) => {
                        let Ok(command) = serde_json::from_str::<Value>(&raw) else { continue };
                        if let Some((method, params)) = input_event(&command, VIEWPORT) {
                            let mut engine = browser.engine.lock().await;
                            let _ = engine.owner_input(method, params).await;
                            browser.refresh_page(&mut engine).await;
                        }
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    _ => continue,
                }
            }
        }
        if !browser.running() {
            let _ = send(&mut ws, json!({"type":"closed"})).await;
            break;
        }
        // Skip a redraw while the agent acts; the next change draws it.
        let Ok(mut engine) = browser.engine.try_lock() else {
            continue;
        };
        let frame = engine.frame().await;
        browser.refresh_page(&mut engine).await;
        drop(engine);
        let Ok(Some(frame)) = frame else { continue };
        if frame == last {
            continue;
        }
        let (url, title) = browser.page();
        if !send(
            &mut ws,
            json!({"type":"frame","data":&frame,"url":url,"title":title}),
        )
        .await
        {
            break;
        }
        last = frame;
    }
}
