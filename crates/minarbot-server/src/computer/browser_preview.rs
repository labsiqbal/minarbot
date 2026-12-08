use super::{actions::http_url, error, Result};
use crate::AppState;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Request,
    },
    response::{IntoResponse, Response},
};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    os::unix::{fs::DirBuilderExt, fs::PermissionsExt, net::UnixStream as StdUnixStream},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{unix::OwnedWriteHalf, UnixStream},
    process::{Child, Command},
    sync::{mpsc, Mutex},
    time::timeout,
};
use uuid::Uuid;

const VIEWPORT_W: u32 = 1280;
const VIEWPORT_H: u32 = 800;
const MAX_SESSIONS: usize = 4;
const MAX_PACKET: u64 = 12 * 1024 * 1024;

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

struct TempProfile(PathBuf);

impl TempProfile {
    fn create() -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("minarbot-preview-{}", Uuid::new_v4().simple()));
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn find_browser() -> Option<PathBuf> {
    if let Some(bin) = super::runtime::program(&[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
    ]) {
        return Some(bin);
    }
    for candidate in [
        "/snap/bin/chromium",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ] {
        let path = Path::new(candidate);
        if path
            .metadata()
            .is_ok_and(|stat| stat.is_file() && stat.permissions().mode() & 0o111 != 0)
        {
            return Some(path.to_path_buf());
        }
    }
    None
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

struct CdpPipe {
    writer: Arc<Mutex<OwnedWriteHalf>>,
    seq: AtomicU64,
}

impl CdpPipe {
    async fn send(&self, session: Option<&str>, method: &str, params: Value) -> Option<u64> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = msg.to_string().into_bytes();
        bytes.push(0);
        let mut writer = self.writer.lock().await;
        timeout(Duration::from_secs(2), writer.write_all(&bytes))
            .await
            .ok()?
            .ok()?;
        Some(id)
    }
}

type PipeReader = BufReader<tokio::net::unix::OwnedReadHalf>;

async fn spawn_headless(
    binary: &str,
    profile_dir: &Path,
    no_sandbox: bool,
) -> Option<(Child, Arc<CdpPipe>, PipeReader)> {
    let (host_sock, child_sock) = StdUnixStream::pair().ok()?;
    host_sock.set_nonblocking(true).ok()?;
    let stdin_fd: std::os::fd::OwnedFd = child_sock.try_clone().ok()?.into();
    let stdout_fd: std::os::fd::OwnedFd = child_sock.into();
    let mut cmd = Command::new("sh");
    let user_data = format!("--user-data-dir={}", profile_dir.display());
    let window_size = format!("--window-size={VIEWPORT_W},{VIEWPORT_H}");
    cmd.stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .args([
            "-c",
            r#"exec 3<&0 4>&1 </dev/null >/dev/null; exec "$@""#,
            "minarbot-preview",
            binary,
            "--remote-debugging-pipe",
            "--headless=new",
            &user_data,
            &window_size,
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--mute-audio",
        ]);
    if no_sandbox {
        cmd.arg("--no-sandbox");
    }
    cmd.arg("about:blank");
    let child = cmd.spawn().ok()?;
    let (read_half, write_half) = UnixStream::from_std(host_sock).ok()?.into_split();
    let pipe = Arc::new(CdpPipe {
        writer: Arc::new(Mutex::new(write_half)),
        seq: AtomicU64::new(0),
    });
    Some((child, pipe, BufReader::new(read_half)))
}

async fn read_packet(reader: &mut PipeReader, buf: &mut Vec<u8>) -> Option<Value> {
    buf.clear();
    let size = reader.take(MAX_PACKET + 1).read_until(0, buf).await.ok()?;
    if size == 0 || size as u64 > MAX_PACKET || buf.pop() != Some(0) {
        return None;
    }
    serde_json::from_slice(buf).ok()
}

async fn init_cdp(pipe: &CdpPipe, reader: &mut PipeReader) -> Option<(String, String)> {
    let list_id = pipe.send(None, "Target.getTargets", json!({})).await?;
    let mut buf = Vec::new();
    let target_id = timeout(Duration::from_secs(5), async {
        loop {
            let msg = read_packet(reader, &mut buf).await?;
            if msg["id"].as_u64() == Some(list_id) {
                return msg["result"]["targetInfos"]
                    .as_array()?
                    .iter()
                    .find(|t| t["type"].as_str() == Some("page"))
                    .and_then(|t| t["targetId"].as_str())
                    .map(str::to_owned);
            }
        }
    })
    .await
    .ok()??;
    let attach_id = pipe
        .send(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await?;
    let session_id = timeout(Duration::from_secs(4), async {
        loop {
            let msg = read_packet(reader, &mut buf).await?;
            if msg["id"].as_u64() == Some(attach_id) {
                return msg["result"]["sessionId"].as_str().map(str::to_owned);
            }
        }
    })
    .await
    .ok()??;
    let _ = pipe
        .send(
            None,
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
        )
        .await;
    let _ = pipe
        .send(
            Some(&session_id),
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": VIEWPORT_W,
                "height": VIEWPORT_H,
                "deviceScaleFactor": 1,
                "mobile": false
            }),
        )
        .await;
    let _ = pipe.send(Some(&session_id), "Page.enable", json!({})).await;
    let _ = pipe
        .send(
            Some(&session_id),
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": 80,
                "maxWidth": VIEWPORT_W,
                "maxHeight": VIEWPORT_H,
                "everyNthFrame": 1
            }),
        )
        .await;
    Some((target_id, session_id))
}

async fn boot_browser(
    binary: &str,
) -> Option<(TempProfile, Child, Arc<CdpPipe>, PipeReader, String, String)> {
    let root = rustix::process::geteuid().is_root();
    for no_sandbox in if root { vec![true] } else { vec![false, true] } {
        let Ok(profile) = TempProfile::create() else {
            continue;
        };
        let Some((mut child, pipe, mut reader)) =
            spawn_headless(binary, &profile.0, no_sandbox).await
        else {
            continue;
        };
        if let Some((target_id, session_id)) = init_cdp(&pipe, &mut reader).await {
            return Some((profile, child, pipe, reader, target_id, session_id));
        }
        let _ = child.kill().await;
    }
    None
}

async fn run_ws(mut ws: WebSocket, browser_bin: Option<PathBuf>) {
    let Some(bin_str) = browser_bin.as_ref().and_then(|p| p.to_str()) else {
        let _ = ws
            .send(Message::Text(
                json!({
                    "type": "unavailable",
                    "message": "Chromium or Google Chrome is not installed on this host."
                })
                .to_string()
                .into(),
            ))
            .await;
        return;
    };
    let Some((_profile, mut child, pipe, mut reader, target_id, session)) =
        boot_browser(bin_str).await
    else {
        let _ = ws
            .send(Message::Text(
                json!({
                    "type": "unavailable",
                    "message": "Headless Chromium failed to initialize."
                })
                .to_string()
                .into(),
            ))
            .await;
        return;
    };
    let _ = ws
        .send(Message::Text(
            json!({ "type": "ready", "width": VIEWPORT_W, "height": VIEWPORT_H })
                .to_string()
                .into(),
        ))
        .await;

    let (frame_tx, mut frame_rx) = mpsc::channel::<String>(2);
    let (meta_tx, mut meta_rx) = mpsc::channel::<String>(16);
    let history_req = Arc::new(Mutex::new(Option::<(u64, i64)>::None));

    let pipe_for_reader = pipe.clone();
    let session_for_reader = session.clone();
    let history_for_reader = history_req.clone();
    let reader_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut popups = HashSet::<String>::new();
        while let Some(msg) = read_packet(&mut reader, &mut buf).await {
            if let Some(id) = msg["id"].as_u64() {
                let matched_delta = {
                    let mut guard = history_for_reader.lock().await;
                    if guard.is_some_and(|(req_id, _)| req_id == id) {
                        guard.take().map(|(_, d)| d)
                    } else {
                        None
                    }
                };
                if let Some(delta) = matched_delta {
                    if let (Some(curr), Some(entries)) = (
                        msg["result"]["currentIndex"].as_i64(),
                        msg["result"]["entries"].as_array(),
                    ) {
                        let next_idx = curr + delta;
                        if next_idx >= 0 {
                            if let Some(entry_id) = entries
                                .get(next_idx as usize)
                                .and_then(|e| e["id"].as_i64())
                            {
                                let _ = pipe_for_reader
                                    .send(
                                        Some(&session_for_reader),
                                        "Page.navigateToHistoryEntry",
                                        json!({ "entryId": entry_id }),
                                    )
                                    .await;
                            }
                        }
                    }
                }
                continue;
            }
            let p = &msg["params"];
            match msg["method"].as_str() {
                Some("Page.screencastFrame") => {
                    if let Some(ack) = p["sessionId"].as_i64() {
                        let _ = pipe_for_reader
                            .send(
                                Some(&session_for_reader),
                                "Page.screencastFrameAck",
                                json!({ "sessionId": ack }),
                            )
                            .await;
                    }
                    if let Some(data) = p["data"].as_str() {
                        let payload = json!({ "type": "frame", "data": data }).to_string();
                        let _ = frame_tx.try_send(payload);
                    }
                }
                Some("Page.frameNavigated") if p["frame"].get("parentId").is_none() => {
                    if let Some(url) = p["frame"]["url"].as_str().filter(|u| *u != "about:blank") {
                        let _ = meta_tx
                            .send(json!({ "type": "url", "url": url }).to_string())
                            .await;
                    }
                }
                Some("Page.navigatedWithinDocument") => {
                    if let Some(url) = p["url"].as_str().filter(|u| *u != "about:blank") {
                        let _ = meta_tx
                            .send(json!({ "type": "url", "url": url }).to_string())
                            .await;
                    }
                }
                Some("Target.targetCreated") => {
                    let info = &p["targetInfo"];
                    if info["type"].as_str() == Some("page") {
                        if let Some(tid) = info["targetId"].as_str().filter(|id| *id != target_id) {
                            let url = info["url"].as_str().unwrap_or("");
                            if let Ok(valid) = http_url(url) {
                                let _ = pipe_for_reader
                                    .send(
                                        Some(&session_for_reader),
                                        "Page.navigate",
                                        json!({ "url": valid }),
                                    )
                                    .await;
                                let _ = pipe_for_reader
                                    .send(None, "Target.closeTarget", json!({ "targetId": tid }))
                                    .await;
                            } else {
                                popups.insert(tid.to_owned());
                            }
                        }
                    }
                }
                Some("Target.targetInfoChanged") => {
                    let info = &p["targetInfo"];
                    if let Some(tid) = info["targetId"].as_str() {
                        if tid == target_id {
                            let url = info["url"].as_str().unwrap_or("");
                            let title = info["title"].as_str().unwrap_or("");
                            if url != "about:blank" && !url.is_empty() {
                                let _ = meta_tx
                                    .send(
                                        json!({ "type": "meta", "url": url, "title": title })
                                            .to_string(),
                                    )
                                    .await;
                            }
                        } else if popups.contains(tid) {
                            if let Ok(valid) = http_url(info["url"].as_str().unwrap_or("")) {
                                popups.remove(tid);
                                let _ = pipe_for_reader
                                    .send(
                                        Some(&session_for_reader),
                                        "Page.navigate",
                                        json!({ "url": valid }),
                                    )
                                    .await;
                                let _ = pipe_for_reader
                                    .send(None, "Target.closeTarget", json!({ "targetId": tid }))
                                    .await;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });

    loop {
        tokio::select! {
            Some(frame) = frame_rx.recv() => {
                if ws.send(Message::Text(frame.into())).await.is_err() {
                    break;
                }
            }
            Some(meta) = meta_rx.recv() => {
                if ws.send(Message::Text(meta.into())).await.is_err() {
                    break;
                }
            }
            incoming = ws.recv() => {
                match incoming {
                    Some(Ok(Message::Text(raw))) => {
                        if let Ok(cmd) = serde_json::from_str::<Value>(&raw) {
                            handle_client_cmd(&pipe, &session, &history_req, &cmd).await;
                        }
                    }
                    Some(Ok(Message::Ping(p)))
                        if ws.send(Message::Pong(p.clone())).await.is_err() =>
                    {
                        break;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    reader_task.abort();
    let _ = child.kill().await;
}

async fn handle_client_cmd(
    pipe: &CdpPipe,
    session: &str,
    history_req: &Mutex<Option<(u64, i64)>>,
    cmd: &Value,
) {
    match cmd["type"].as_str() {
        Some("navigate") => {
            if let Some(raw) = cmd["url"].as_str() {
                if let Ok(valid) = http_url(raw) {
                    let _ = pipe
                        .send(Some(session), "Page.navigate", json!({ "url": valid }))
                        .await;
                }
            }
        }
        Some("reload") => {
            let _ = pipe.send(Some(session), "Page.reload", json!({})).await;
        }
        Some("history") => {
            if let Some(delta) = cmd["delta"].as_i64().filter(|d| matches!(*d, -1 | 1)) {
                if let Some(id) = pipe
                    .send(Some(session), "Page.getNavigationHistory", json!({}))
                    .await
                {
                    *history_req.lock().await = Some((id, delta));
                }
            }
        }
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
