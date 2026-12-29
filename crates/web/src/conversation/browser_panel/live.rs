use super::{is_external_origin, BrowserCmd, BrowserTabs, TabItem};
use crate::conversation::{panels::ComputerStatus, results, Chat};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{KeyboardEvent, MessageEvent, MouseEvent, WebSocket, WheelEvent};

type ResizeTimer = Rc<RefCell<Option<(i32, Closure<dyn FnMut()>)>>>;

const LIVE_W: f64 = 1280.0;
const LIVE_H: f64 = 800.0;
const MIN_STAGE_PX: f64 = 100.0;
const RESIZE_DEBOUNCE_MS: i32 = 140;

fn measure_stage(stage_ref: NodeRef<leptos::html::Div>) -> Option<(u32, u32)> {
    let el = stage_ref.get_untracked()?;
    let rect = el.get_bounding_client_rect();
    let w = rect.width().round();
    let h = rect.height().round();
    if !w.is_finite() || !h.is_finite() || w < MIN_STAGE_PX || h < MIN_STAGE_PX {
        return None;
    }
    Some(((w as u32).clamp(320, 2560), (h as u32).clamp(240, 1600)))
}

pub(super) fn key_modifiers(alt: bool, ctrl: bool, meta: bool, shift: bool) -> i64 {
    (if alt { 1 } else { 0 })
        | (if ctrl { 2 } else { 0 })
        | (if meta { 4 } else { 0 })
        | (if shift { 8 } else { 0 })
}

pub(super) fn virtual_key_code(key: &str) -> i64 {
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Escape" => 27,
        " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        _ if key.len() == 1 => i64::from(key.as_bytes()[0].to_ascii_uppercase()),
        _ => 0,
    }
}

type JsHandler<T> = RefCell<Option<Closure<dyn FnMut(T)>>>;

pub(super) struct LiveBrowser {
    socket: RefCell<Option<WebSocket>>,
    ready: Cell<bool>,
    viewport_w: Cell<f64>,
    viewport_h: Cell<f64>,
    last_sent_size: Cell<Option<(u32, u32)>>,
    last_move_ms: Cell<f64>,
    last_server_active: RefCell<Option<String>>,
    _on_msg: JsHandler<MessageEvent>,
    _on_err: JsHandler<web_sys::Event>,
    _on_close: JsHandler<web_sys::Event>,
}

impl LiveBrowser {
    pub(super) fn connect(
        api: &str,
        chat: Chat,
        tabs: BrowserTabs,
        remember_login: bool,
        stage_ref: NodeRef<leptos::html::Div>,
        frame_src: RwSignal<Option<String>>,
        unavailable: RwSignal<bool>,
    ) -> Rc<Self> {
        let client = Rc::new(Self {
            socket: RefCell::new(None),
            ready: Cell::new(false),
            viewport_w: Cell::new(LIVE_W),
            viewport_h: Cell::new(LIVE_H),
            last_sent_size: Cell::new(None),
            last_move_ms: Cell::new(0.0),
            last_server_active: RefCell::new(None),
            _on_msg: RefCell::new(None),
            _on_err: RefCell::new(None),
            _on_close: RefCell::new(None),
        });

        let ws_opt = (|| {
            let loc = window().location();
            let href = loc.href().ok()?;
            let path = if remember_login {
                format!("{api}/ws?remember=1")
            } else {
                format!("{api}/ws")
            };
            let ws_url = web_sys::Url::new_with_base(&path, &href).ok()?;
            let secure = loc.protocol().is_ok_and(|p| p == "https:");
            ws_url.set_protocol(if secure { "wss:" } else { "ws:" });
            WebSocket::new(&ws_url.href()).ok()
        })();

        let Some(ws) = ws_opt else {
            unavailable.set(true);
            return client;
        };

        let weak_msg = Rc::downgrade(&client);
        let on_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let Some(raw) = ev.data().as_string() else {
                return;
            };
            let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                return;
            };
            let Some(c) = weak_msg.upgrade() else {
                return;
            };
            match msg["type"].as_str() {
                Some("ready") => {
                    c.ready.set(true);
                    if let (Some(w), Some(h)) = (msg["width"].as_f64(), msg["height"].as_f64()) {
                        if w > 0.0 && h > 0.0 {
                            c.viewport_w.set(w);
                            c.viewport_h.set(h);
                        }
                    }
                    let active_key = tabs.active_key.get_untracked();
                    let specs: Vec<Value> = tabs.tabs.with_untracked(|items| {
                        items
                            .iter()
                            .map(|t| json!({ "clientKey": t.key, "url": t.url }))
                            .collect()
                    });
                    let mut init = json!({
                        "type": "init",
                        "tabs": specs,
                        "activeClientKey": active_key,
                    });
                    if let Some((w, h)) = measure_stage(stage_ref) {
                        init["width"] = json!(w);
                        init["height"] = json!(h);
                        c.last_sent_size.set(Some((w, h)));
                    }
                    c.send(&init);
                }
                Some("viewport") => {
                    if let (Some(w), Some(h)) = (msg["width"].as_f64(), msg["height"].as_f64()) {
                        if w > 0.0 && h > 0.0 {
                            c.viewport_w.set(w);
                            c.viewport_h.set(h);
                        }
                    }
                }
                Some("tabs") => {
                    c.reconcile_tabs(tabs, &msg);
                }
                Some("frame") => {
                    let active_cdp = tabs.active_cdp_id_untracked();
                    let msg_tab = msg["tabId"].as_str();
                    if msg_tab.is_none() || active_cdp.as_deref() == msg_tab {
                        if let Some(data) = msg["data"].as_str() {
                            let _ =
                                frame_src.try_set(Some(format!("data:image/jpeg;base64,{data}")));
                        }
                    }
                }
                Some("url") => {
                    if let Some(u) = msg["url"].as_str().filter(|u| !u.is_empty()) {
                        tabs.sync_active_meta(Some(u.to_owned()), None);
                    }
                }
                Some("meta") => {
                    let u = msg["url"]
                        .as_str()
                        .filter(|u| !u.is_empty())
                        .map(str::to_owned);
                    let t = msg["title"].as_str().map(str::to_owned);
                    tabs.sync_active_meta(u, t);
                }
                Some("captured") => {
                    super::send_to_agent::apply_capture(
                        chat,
                        tabs,
                        super::send_to_agent::CapturedPage {
                            url: msg["url"].as_str().unwrap_or("").to_owned(),
                            title: msg["title"].as_str().unwrap_or("").to_owned(),
                            text: msg["text"].as_str().unwrap_or("").to_owned(),
                            screenshot_b64: msg["screenshot"].as_str().map(str::to_owned),
                        },
                    );
                }
                Some("unavailable") => {
                    if let Some(reason) = msg["message"].as_str().filter(|m| !m.is_empty()) {
                        let _ = tabs.error.try_set(Some(reason.to_owned()));
                    }
                    let _ = unavailable.try_set(true);
                }
                _ => {}
            }
        });

        let on_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if frame_src.with_untracked(Option::is_none) {
                let _ = unavailable.try_set(true);
            }
        });
        let on_close = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if frame_src.with_untracked(Option::is_none) {
                let _ = unavailable.try_set(true);
            }
        });

        ws.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
        ws.set_onerror(Some(on_err.as_ref().unchecked_ref()));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));

        *client._on_msg.borrow_mut() = Some(on_msg);
        *client._on_err.borrow_mut() = Some(on_err);
        *client._on_close.borrow_mut() = Some(on_close);
        *client.socket.borrow_mut() = Some(ws);
        client
    }

    fn reconcile_tabs(&self, tabs: BrowserTabs, msg: &Value) {
        let Some(server_tabs) = msg["tabs"].as_array() else {
            return;
        };
        let active_cdp = msg["activeTabId"].as_str().map(str::to_owned);
        let mut resolved_active_key = None;
        let mut next_tabs = Vec::with_capacity(server_tabs.len());
        let existing = tabs.tabs.get_untracked();
        let mut matched_keys = Vec::new();

        for st in server_tabs {
            let Some(cdp_id) = st["id"].as_str() else {
                continue;
            };
            let client_key = st["clientKey"].as_u64();
            let server_url = st["url"].as_str().unwrap_or("").to_owned();
            let server_title = st["title"].as_str().unwrap_or("").to_owned();

            let matched = existing
                .iter()
                .find(|t| t.cdp_id.as_deref() == Some(cdp_id))
                .or_else(|| client_key.and_then(|k| existing.iter().find(|t| t.key == k)));

            let (key, history, history_idx) = if let Some(prev) = matched {
                matched_keys.push(prev.key);
                (prev.key, prev.history.clone(), prev.history_idx)
            } else {
                (tabs.alloc_key(), Vec::new(), 0)
            };

            let url = if server_url.is_empty() {
                String::new()
            } else {
                server_url
            };
            if active_cdp.as_deref() == Some(cdp_id) {
                resolved_active_key = Some(key);
            }
            let mut item = TabItem {
                key,
                cdp_id: Some(cdp_id.to_owned()),
                url: url.clone(),
                title: server_title,
                history,
                history_idx,
            };
            item.record_url(&url);
            next_tabs.push(item);
        }

        // Keep any newly created local tab whose CDP target hasn't attached yet.
        for prev in &existing {
            if prev.cdp_id.is_none() && !matched_keys.contains(&prev.key) {
                next_tabs.push(prev.clone());
            }
        }
        if next_tabs.is_empty() {
            let key = tabs.alloc_key();
            next_tabs.push(TabItem::new(key, String::new()));
        }

        let current_active_is_pending = existing
            .iter()
            .find(|t| t.key == tabs.active_key.get_untracked())
            .is_some_and(|t| t.cdp_id.is_none() && !matched_keys.contains(&t.key));
        let server_active_changed = *self.last_server_active.borrow() != active_cdp;
        *self.last_server_active.borrow_mut() = active_cdp;

        let _ = tabs.tabs.try_set(next_tabs.clone());
        if server_active_changed && !current_active_is_pending {
            if let Some(next_key) = resolved_active_key {
                let _ = tabs.active_key.try_set(next_key);
            }
        }
        let active_key = tabs.active_key.get_untracked();
        if !next_tabs.iter().any(|t| t.key == active_key) {
            if let Some(first) = next_tabs.first() {
                let _ = tabs.active_key.try_set(first.key);
            }
        }
        tabs.sync_address_from_active();
    }

    pub(super) fn send(&self, payload: &Value) {
        if let Some(ws) = self.socket.borrow().as_ref() {
            if ws.ready_state() == WebSocket::OPEN {
                let _ = ws.send_with_str(&payload.to_string());
            }
        }
    }

    pub(super) fn run_cmd(&self, cmd: BrowserCmd) {
        if !self.ready.get() {
            return;
        }
        match cmd {
            BrowserCmd::Navigate { key, cdp_id, url } => {
                self.send(&json!({
                    "type": "navigate",
                    "clientKey": key,
                    "tabId": cdp_id,
                    "url": url,
                }));
            }
            BrowserCmd::NewTab { key, url } => {
                self.send(&json!({
                    "type": "newTab",
                    "clientKey": key,
                    "url": (!url.is_empty()).then_some(url),
                }));
            }
            BrowserCmd::SelectTab { key, cdp_id } => {
                self.send(&json!({
                    "type": "selectTab",
                    "clientKey": key,
                    "tabId": cdp_id,
                }));
            }
            BrowserCmd::CloseTab {
                cdp_id,
                key,
                new_client_key,
            } => {
                self.send(&json!({
                    "type": "closeTab",
                    "tabId": cdp_id,
                    "clientKey": key,
                    "newClientKey": new_client_key,
                }));
            }
            BrowserCmd::Reload => self.send(&json!({ "type": "reload" })),
            BrowserCmd::Back => self.send(&json!({ "type": "history", "delta": -1 })),
            BrowserCmd::Forward => self.send(&json!({ "type": "history", "delta": 1 })),
            BrowserCmd::CapturePage { include_screenshot } => self.send(&json!({
                "type": "capturePage",
                "includeScreenshot": include_screenshot,
            })),
        }
    }

    pub(super) fn sync_viewport(&self, w: u32, h: u32) {
        if !self.ready.get() {
            return;
        }
        if self
            .last_sent_size
            .get()
            .is_some_and(|(pw, ph)| pw.abs_diff(w) < 4 && ph.abs_diff(h) < 4)
        {
            return;
        }
        self.last_sent_size.set(Some((w, h)));
        self.send(&json!({ "type": "resize", "width": w, "height": h }));
    }

    pub(super) fn close(&self) {
        if let Some(ws) = self.socket.borrow_mut().take() {
            ws.set_onmessage(None);
            ws.set_onerror(None);
            ws.set_onclose(None);
            let _ = ws.close();
        }
        *self._on_msg.borrow_mut() = None;
        *self._on_err.borrow_mut() = None;
        *self._on_close.borrow_mut() = None;
    }
}

pub(super) fn viewport(
    api: StoredValue<String>,
    chat: Chat,
    tabs: BrowserTabs,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let agent = super::available_computer(computer, status);
    let frame_src = RwSignal::new(Option::<String>::None);
    let unavailable = RwSignal::new(false);
    let stage_ref = NodeRef::<leptos::html::Div>::new();

    tabs.set_live_mounted(true);
    let initial_remember = tabs.remember_login.get_untracked();
    let client = StoredValue::new_local(LiveBrowser::connect(
        &api.get_value(),
        chat,
        tabs,
        initial_remember,
        stage_ref,
        frame_src,
        unavailable,
    ));
    let last_remember = StoredValue::new(initial_remember);

    Effect::new(move |_| {
        let remember = tabs.remember_login.get();
        if remember == last_remember.get_value() {
            return;
        }
        last_remember.set_value(remember);
        frame_src.set(None);
        unavailable.set(false);
        tabs.error.set(None);
        client.update_value(|prev| {
            prev.close();
            *prev = LiveBrowser::connect(
                &api.get_value(),
                chat,
                tabs,
                remember,
                stage_ref,
                frame_src,
                unavailable,
            );
        });
    });

    Effect::new(move |_| {
        let Some(el) = stage_ref.get() else {
            return;
        };
        let timer: ResizeTimer = Rc::new(RefCell::new(None));
        let timer_for_cb = Rc::clone(&timer);
        let on_resize = Closure::<dyn FnMut()>::new(move || {
            if let Some((id, _)) = timer_for_cb.borrow_mut().take() {
                window().clear_timeout_with_handle(id);
            }
            let timer_clear = Rc::clone(&timer_for_cb);
            let fire = Closure::<dyn FnMut()>::new(move || {
                *timer_clear.borrow_mut() = None;
                if let Some((w, h)) = measure_stage(stage_ref) {
                    let _ = client.try_with_value(|c| c.sync_viewport(w, h));
                }
            });
            if let Ok(id) = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                fire.as_ref().unchecked_ref(),
                RESIZE_DEBOUNCE_MS,
            ) {
                *timer_for_cb.borrow_mut() = Some((id, fire));
            }
        });
        if let Ok(observer) = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()) {
            observer.observe(&el);
            let handle = StoredValue::new_local((observer, on_resize, timer));
            on_cleanup(move || {
                let _ = handle.try_with_value(|(observer, _, timer)| {
                    observer.disconnect();
                    if let Some((id, _)) = timer.borrow_mut().take() {
                        window().clear_timeout_with_handle(id);
                    }
                });
            });
        }
    });

    Effect::new(move |_| {
        tabs.cmd_seq.track();
        let pending = tabs.take_commands();
        client.with_value(|c| {
            for cmd in pending {
                c.run_cmd(cmd);
            }
        });
    });

    on_cleanup(move || {
        tabs.set_live_mounted(false);
        let _ = client.try_with_value(|c| c.close());
    });

    let active_url = move || tabs.active_url();
    let capturing = RwSignal::new(false);
    let focused = RwSignal::new(false);

    let map_coords = move |cx: i32, cy: i32| -> Option<(f64, f64)> {
        let el = stage_ref.get_untracked()?;
        let (vw, vh) =
            client.with_value(|c| (c.viewport_w.get().max(1.0), c.viewport_h.get().max(1.0)));
        let rect = el.get_bounding_client_rect();
        let w = rect.width().max(1.0);
        let h = rect.height().max(1.0);
        let scale = (w / vw).min(h / vh);
        let rw = (vw * scale).max(1.0);
        let rh = (vh * scale).max(1.0);
        let ox = (w - rw) / 2.0;
        let oy = (h - rh) / 2.0;
        let x = ((f64::from(cx) - rect.left() - ox) * vw / rw).clamp(0.0, vw);
        let y = ((f64::from(cy) - rect.top() - oy) * vh / rh).clamp(0.0, vh);
        Some((x, y))
    };

    let send_mouse = move |kind: &'static str, ev: &MouseEvent| {
        let Some((x, y)) = map_coords(ev.client_x(), ev.client_y()) else {
            return;
        };
        let button = match ev.button() {
            2 => "right",
            1 => "middle",
            0 if kind != "mouseMoved" => "left",
            _ => "none",
        };
        let mods = key_modifiers(ev.alt_key(), ev.ctrl_key(), ev.meta_key(), ev.shift_key());
        client.with_value(|c| {
            c.send(&json!({
                "type": "mouse",
                "kind": kind,
                "x": x,
                "y": y,
                "button": button,
                "buttons": ev.buttons(),
                "clickCount": 1,
                "modifiers": mods
            }));
        });
    };

    let on_mouse_down = move |ev: MouseEvent| {
        capturing.set(true);
        if let Some(el) = stage_ref.get_untracked() {
            let _ = el.focus();
        }
        ev.prevent_default();
        send_mouse("mousePressed", &ev);
    };

    let on_mouse_up = move |ev: MouseEvent| {
        ev.prevent_default();
        send_mouse("mouseReleased", &ev);
    };

    let on_mouse_move = move |ev: MouseEvent| {
        let now = js_sys::Date::now();
        let skip = client.with_value(|c| {
            if ev.buttons() == 0 && now - c.last_move_ms.get() < 32.0 {
                true
            } else {
                c.last_move_ms.set(now);
                false
            }
        });
        if !skip {
            send_mouse("mouseMoved", &ev);
        }
    };

    let on_wheel = move |ev: WheelEvent| {
        ev.prevent_default();
        let Some((x, y)) = map_coords(ev.client_x(), ev.client_y()) else {
            return;
        };
        client.with_value(|c| {
            c.send(&json!({
                "type": "wheel",
                "x": x,
                "y": y,
                "deltaX": ev.delta_x(),
                "deltaY": ev.delta_y()
            }));
        });
    };

    let send_key = move |kind: &'static str, ev: &KeyboardEvent| {
        let key = ev.key();
        if ev.shift_key() && key == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            capturing.set(false);
            if let Some(el) = stage_ref.get_untracked() {
                let _ = el.blur();
            }
            if let Ok(Some(input)) = document().query_selector(".right-panel__browser-bar .k-input")
            {
                if let Ok(input) = input.dyn_into::<web_sys::HtmlElement>() {
                    let _ = input.focus();
                }
            }
            return;
        }
        if !capturing.get_untracked() && key == "Tab" {
            return;
        }
        if kind == "keyDown" && !capturing.get_untracked() && matches!(key.as_str(), "Enter" | " ")
        {
            capturing.set(true);
        }
        ev.prevent_default();
        let mods = key_modifiers(ev.alt_key(), ev.ctrl_key(), ev.meta_key(), ev.shift_key());
        let text = if kind == "keyDown" && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() {
            if key == "Enter" {
                "\r".to_owned()
            } else if key.chars().count() == 1 {
                key.clone()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        client.with_value(|c| {
            c.send(&json!({
                "type": "key",
                "kind": kind,
                "key": key,
                "code": ev.code(),
                "text": text,
                "vk": virtual_key_code(&ev.key()),
                "modifiers": mods
            }));
        });
    };

    view! {
        <div class="k-stack right-panel__browser-stage">
            <div class="right-panel__browser-empty" hidden=move || !active_url().is_empty()>
                <p>"Enter a URL above or click any link in the chat to browse it live here."</p>
            </div>
            {move || (unavailable.get() && !active_url().is_empty()).then(|| {
                let fallback_url = active_url();
                let ext = is_external_origin(&fallback_url);
                view! {
                    <div class="k-stack">
                        {ext.then(|| view! {
                            <p class="right-panel__browser-notice" role="note">
                                "Headless Chromium is unavailable on this host; external sites may block embedded iframe previews."
                            </p>
                        })}
                        <iframe class="right-panel__preview" title="Browser preview" sandbox="" referrerpolicy="no-referrer" src=fallback_url></iframe>
                    </div>
                }
            })}
            <div
                class="right-panel__live-browser"
                node_ref=stage_ref
                tabindex="0"
                role="application"
                aria-label="Interactive live browser preview. Press Shift+Escape to leave keyboard focus."
                hidden=move || active_url().is_empty() || unavailable.get()
                on:focus=move |_| focused.set(true)
                on:blur=move |_| {
                    focused.set(false);
                    capturing.set(false);
                }
                on:mousedown=on_mouse_down
                on:mouseup=on_mouse_up
                on:mousemove=on_mouse_move
                on:contextmenu=move |ev| ev.prevent_default()
                on:wheel=on_wheel
                on:keydown=move |ev| send_key("keyDown", &ev)
                on:keyup=move |ev| send_key("keyUp", &ev)
            >
                {move || match frame_src.get() {
                    Some(src) => view! {
                        <img class="right-panel__live-canvas" src=src alt="Live Chromium viewport" draggable="false" />
                    }.into_any(),
                    None => view! {
                        <div class="right-panel__live-loading" role="status">
                            <span>"Starting live Chromium session..."</span>
                        </div>
                    }.into_any(),
                }}
                <span class="right-panel__live-hint" hidden=move || !focused.get()>
                    "Shift+Esc to exit keyboard focus"
                </span>
            </div>
            {move || (agent.get().is_some() && !active_url().is_empty()).then(|| view! {
                <button type="button" class="k-btn k-btn--md k-btn--secondary" on:click=move |_| {
                    let _ = results::open(chat, results::ResultTarget {
                        view: results::Kind::Computer,
                        path: active_url(),
                        name: String::new(),
                        agent: agent.get_untracked(),
                    });
                }>"Open in Computer"</button>
            })}
        </div>
    }
}
