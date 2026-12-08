use super::{
    panels::{computer_panel, ComputerStatus},
    *,
};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use web_sys::{KeyboardEvent, MouseEvent, WebSocket, WheelEvent};

const LIVE_W: f64 = 1280.0;
const LIVE_H: f64 = 800.0;

fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let url = web_sys::Url::new(&candidate).ok()?;
    if !matches!(url.protocol().as_str(), "http:" | "https:")
        || !url.username().is_empty()
        || !url.password().is_empty()
    {
        return None;
    }
    Some(url.href())
}

fn is_external_origin(path: &str) -> bool {
    web_sys::Url::new(path)
        .ok()
        .is_some_and(|url| window().location().origin().ok().as_deref() != Some(&url.origin()))
}

fn available_computer(
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> Memo<Option<String>> {
    Memo::new(move |_| {
        computer.get().filter(|_| {
            status.with(|status| {
                status
                    .as_ref()
                    .and_then(|value| value.as_ref().ok())
                    .is_some_and(|value| value.available)
            })
        })
    })
}

fn key_modifiers(alt: bool, ctrl: bool, meta: bool, shift: bool) -> i64 {
    (if alt { 1 } else { 0 })
        | (if ctrl { 2 } else { 0 })
        | (if meta { 4 } else { 0 })
        | (if shift { 8 } else { 0 })
}

fn virtual_key_code(key: &str) -> i64 {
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

struct LiveBrowser {
    socket: RefCell<Option<WebSocket>>,
    ready: Cell<bool>,
    pending_url: RefCell<Option<String>>,
    last_sent_url: RefCell<String>,
    last_move_ms: Cell<f64>,
    _on_msg: RefCell<Option<Closure<dyn FnMut(MessageEvent)>>>,
    _on_err: RefCell<Option<Closure<dyn FnMut(web_sys::Event)>>>,
    _on_close: RefCell<Option<Closure<dyn FnMut(web_sys::Event)>>>,
}

impl LiveBrowser {
    fn connect(
        initial_url: String,
        frame_src: RwSignal<Option<String>>,
        live_url: RwSignal<String>,
        page_title: RwSignal<String>,
        unavailable: RwSignal<bool>,
        address_sync: Option<(RwSignal<String>, RwSignal<bool>)>,
    ) -> Rc<Self> {
        let client = Rc::new(Self {
            socket: RefCell::new(None),
            ready: Cell::new(false),
            pending_url: RefCell::new(Some(initial_url.clone())),
            last_sent_url: RefCell::new(initial_url.clone()),
            last_move_ms: Cell::new(0.0),
            _on_msg: RefCell::new(None),
            _on_err: RefCell::new(None),
            _on_close: RefCell::new(None),
        });
        live_url.set(initial_url);

        let ws_opt = (|| {
            let loc = window().location();
            let href = loc.href().ok()?;
            let ws_url = web_sys::Url::new_with_base("/api/browser-preview/ws", &href).ok()?;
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
            match msg["type"].as_str() {
                Some("ready") => {
                    if let Some(c) = weak_msg.upgrade() {
                        c.ready.set(true);
                        let next = c.pending_url.borrow_mut().take();
                        if let Some(url) = next {
                            c.send(&json!({ "type": "navigate", "url": url }));
                        }
                    }
                }
                Some("frame") => {
                    if let Some(data) = msg["data"].as_str() {
                        let _ = frame_src.try_set(Some(format!("data:image/jpeg;base64,{data}")));
                    }
                }
                Some("url") => {
                    if let Some(u) = msg["url"].as_str().filter(|u| !u.is_empty()) {
                        let owned = u.to_owned();
                        let _ = live_url.try_set(owned.clone());
                        if let Some((addr, editing)) = address_sync {
                            if !editing.get_untracked() {
                                let _ = addr.try_set(owned);
                            }
                        }
                    }
                }
                Some("meta") => {
                    if let Some(u) = msg["url"].as_str().filter(|u| !u.is_empty()) {
                        let owned = u.to_owned();
                        let _ = live_url.try_set(owned.clone());
                        if let Some((addr, editing)) = address_sync {
                            if !editing.get_untracked() {
                                let _ = addr.try_set(owned);
                            }
                        }
                    }
                    if let Some(t) = msg["title"].as_str() {
                        let _ = page_title.try_set(t.to_owned());
                    }
                }
                Some("unavailable") => {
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

    fn send(&self, payload: &Value) {
        if let Some(ws) = self.socket.borrow().as_ref() {
            if ws.ready_state() == WebSocket::OPEN {
                let _ = ws.send_with_str(&payload.to_string());
            }
        }
    }

    fn navigate(&self, url: &str, force: bool) {
        if !force && self.last_sent_url.borrow().as_str() == url {
            return;
        }
        *self.last_sent_url.borrow_mut() = url.to_owned();
        if self.ready.get() {
            self.send(&json!({ "type": "navigate", "url": url }));
        } else {
            *self.pending_url.borrow_mut() = Some(url.to_owned());
        }
    }

    fn reload(&self) {
        if self.ready.get() {
            self.send(&json!({ "type": "reload" }));
        }
    }

    fn history(&self, delta: i64) {
        if self.ready.get() {
            self.send(&json!({ "type": "history", "delta": delta }));
        }
    }

    fn close(&self) {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserCmd {
    Reload(u32),
    Back(u32),
    Forward(u32),
}

pub(super) fn panel(
    chat: Chat,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let address = RwSignal::new(String::new());
    let editing_address = RwSignal::new(false);
    let error = RwSignal::new(Option::<String>::None);
    let cmd_seq = RwSignal::new(0_u32);
    let cmd_signal = RwSignal::new(Option::<BrowserCmd>::None);

    Effect::new(move |_| {
        if let Some(target) = chat
            .result
            .get()
            .filter(|target| target.view == results::Kind::Url)
        {
            address.set(target.path);
            error.set(None);
        }
    });
    let navigate = move |raw: String| {
        let Some(url) = normalize_url(&raw) else {
            error.set(Some("Enter a valid http:// or https:// URL.".to_owned()));
            return;
        };
        error.set(None);
        address.set(url.clone());
        let already_same = chat
            .result
            .with_untracked(|r| r.as_ref().is_some_and(|t| t.view == results::Kind::Url && t.path == url));
        results::open(
            chat,
            results::ResultTarget {
                view: results::Kind::Url,
                path: url,
                name: String::new(),
                agent: None,
            },
        );
        if already_same {
            cmd_seq.update(|n| *n = n.wrapping_add(1));
            cmd_signal.set(Some(BrowserCmd::Reload(cmd_seq.get_untracked())));
        }
    };
    let active_target = Memo::new(move |_| {
        chat.result
            .get()
            .filter(|target| target.view == results::Kind::Url)
    });
    view! {
        <div class="right-panel__body k-stack">
            <form class="right-panel__browser-bar" on:submit=move |event| {
                event.prevent_default();
                editing_address.set(false);
                navigate(address.get_untracked());
            }>
                {move || active_target.get().is_some().then(|| view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" aria-label="Back" title="Back"
                        on:click=move |_| {
                            cmd_seq.update(|n| *n = n.wrapping_add(1));
                            cmd_signal.set(Some(BrowserCmd::Back(cmd_seq.get_untracked())));
                        }>"←"</button>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" aria-label="Forward" title="Forward"
                        on:click=move |_| {
                            cmd_seq.update(|n| *n = n.wrapping_add(1));
                            cmd_signal.set(Some(BrowserCmd::Forward(cmd_seq.get_untracked())));
                        }>"→"</button>
                })}
                <input
                    type="text"
                    inputmode="url"
                    class="k-input"
                    placeholder="https://example.com"
                    aria-label="Browser URL"
                    prop:value=address
                    on:focus=move |_| editing_address.set(true)
                    on:blur=move |_| editing_address.set(false)
                    on:input=move |event| {
                        error.set(None);
                        address.set(event_target_value(&event));
                    }
                />
                <button type="submit" class="k-btn k-btn--sm k-btn--primary">"Go"</button>
                {move || active_target.get().map(|_| view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                        on:click=move |_| {
                            cmd_seq.update(|n| *n = n.wrapping_add(1));
                            cmd_signal.set(Some(BrowserCmd::Reload(cmd_seq.get_untracked())));
                        }>"Reload"</button>
                    <a class="k-btn k-btn--sm k-btn--secondary" href=move || address.get() target="_blank" rel="noopener noreferrer">
                        "Open in new tab"
                    </a>
                })}
            </form>
            {move || error.get().map(|msg| view! { <p class="right-panel__browser-notice" role="alert">{msg}</p> })}
            {move || if active_target.with(Option::is_some) {
                let initial = active_target.with_untracked(|t| t.as_ref().map_or_else(String::new, |t| t.path.clone()));
                live_or_computer_view(
                    chat,
                    Signal::derive(move || active_target.get().map(|t| t.path).unwrap_or_default()),
                    initial,
                    false,
                    computer,
                    status,
                    Some(cmd_signal),
                    Some((address, editing_address)),
                ).into_any()
            } else {
                view! {
                    <div class="right-panel__browser-empty">
                        <p>"Enter a URL above or click any link in the chat to browse it live here."</p>
                    </div>
                }.into_any()
            }}
        </div>
    }
}

pub(super) fn result_preview(
    chat: Chat,
    target: results::ResultTarget,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let title = if target.name.is_empty() {
        target.path.clone()
    } else {
        target.name.clone()
    };
    let back_label = if target.view == results::Kind::Url {
        "Back"
    } else {
        "Back to files"
    };
    let in_computer = target.view == results::Kind::Computer;
    let initial = target.path.clone();
    view! {
        <div class="right-panel__body k-stack">
            <div class="right-panel__preview-head">
                {files::back(chat, back_label)}
                <span class="right-panel__path">{title}</span>
            </div>
            {live_or_computer_view(
                chat,
                Signal::stored(initial.clone()),
                initial,
                in_computer,
                computer,
                status,
                None,
                None,
            )}
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn live_or_computer_view(
    chat: Chat,
    url_sig: Signal<String>,
    initial_url: String,
    in_computer: bool,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
    cmd_signal: Option<RwSignal<Option<BrowserCmd>>>,
    address_sync: Option<(RwSignal<String>, RwSignal<bool>)>,
) -> impl IntoView {
    let agent = available_computer(computer, status);
    let opened = RwSignal::new(None::<Result<(), String>>);

    if in_computer {
        let comp_url = StoredValue::new(initial_url);
        Effect::new(move |_| {
            let Some(agent) = agent.get() else {
                return;
            };
            let path = comp_url.get_value();
            let endpoint = format!("/api/agents/{agent}/computer/open-url");
            opened.set(None);
            leptos::task::spawn_local(async move {
                let result = post::<Value>(&endpoint, &json!({"url":path}).to_string()).await;
                opened.try_set(Some(result.map(|_| ()).map_err(|error| error.message)));
            });
        });
        return view! {
            <div class="k-stack">
                {move || match (agent.get(), opened.get()) {
                    (None, _) if computer.get().is_some() && status.with(Option::is_none) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (None, _) => files::empty("Computer unavailable").into_any(),
                    (Some(_), None) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (Some(_), Some(Err(message))) => view! { <p role="status">{message}</p> }.into_any(),
                    (Some(agent), Some(Ok(()))) => computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, Some(comp_url.get_value())).into_any(),
                }}
            </div>
        }
        .into_any();
    }

    let frame_src = RwSignal::new(Option::<String>::None);
    let live_url = RwSignal::new(initial_url.clone());
    let page_title = RwSignal::new(String::new());
    let unavailable = RwSignal::new(false);
    let stage_ref = NodeRef::<leptos::html::Div>::new();

    let client = StoredValue::new_local(LiveBrowser::connect(
        initial_url,
        frame_src,
        live_url,
        page_title,
        unavailable,
        address_sync,
    ));

    Effect::new(move |_| {
        let next = url_sig.get();
        if !next.is_empty() {
            client.with_value(|c| c.navigate(&next, false));
        }
    });

    if let Some(cmds) = cmd_signal {
        Effect::new(move |_| {
            client.with_value(|c| match cmds.get() {
                Some(BrowserCmd::Reload(_)) => c.reload(),
                Some(BrowserCmd::Back(_)) => c.history(-1),
                Some(BrowserCmd::Forward(_)) => c.history(1),
                None => {}
            });
        });
    }

    on_cleanup(move || {
        let _ = client.try_with_value(|c| c.close());
    });

    let map_coords = move |cx: i32, cy: i32| -> Option<(f64, f64)> {
        let el = stage_ref.get_untracked()?;
        let rect = el.get_bounding_client_rect();
        let w = rect.width().max(1.0);
        let h = rect.height().max(1.0);
        let x = ((f64::from(cx) - rect.left()) * LIVE_W / w).clamp(0.0, LIVE_W);
        let y = ((f64::from(cy) - rect.top()) * LIVE_H / h).clamp(0.0, LIVE_H);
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
        <div class="k-stack">
            <span class="right-panel__path" title=move || live_url.get()>
                {move || {
                    let t = page_title.get();
                    let u = live_url.get();
                    if t.is_empty() { u } else { format!("{t} — {u}") }
                }}
            </span>
            {move || if unavailable.get() {
                let fallback_url = live_url.get();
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
                }.into_any()
            } else {
                view! {
                    <div
                        class="right-panel__live-browser"
                        node_ref=stage_ref
                        tabindex="0"
                        role="application"
                        aria-label="Interactive live browser preview"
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
                    </div>
                }.into_any()
            }}
            {move || agent.get().is_some().then(|| view! {
                <button type="button" class="k-btn k-btn--md k-btn--secondary" on:click=move |_| {
                    results::open(chat, results::ResultTarget {
                        view: results::Kind::Computer,
                        path: live_url.get_untracked(),
                        name: String::new(),
                        agent: agent.get_untracked(),
                    });
                }>"Open in Computer"</button>
            })}
        </div>
    }
    .into_any()
}
