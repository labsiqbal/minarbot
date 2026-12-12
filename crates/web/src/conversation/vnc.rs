//! The Computer screen: noVNC draws the agent's desktop from the server's
//! VNC relay, which a single-use ticket opens.
//!
//! noVNC is vendored unchanged under `crates/web/vendor/novnc-1.7.0` (see
//! its `provenance.json`); `cargo xtask leptos` copies it to
//! [`NOVNC`]'s directory and the screen imports it when it first mounts.

mod keyboard;
pub(super) use keyboard::keyboard;

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gloo_net::http::Request;
use leptos::{html::Div, prelude::*};
use serde_json::{json, Value};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortController, AddEventListenerOptions, BinaryType, Event, HtmlElement, WebSocket,
};

/// noVNC's RFB module, served beside the client.
const NOVNC: &str = "/_leptos/novnc-1.7.0/core/rfb.js";
/// The relay's measured protocol: it sends one sample message first, so the
/// screen can tell a slow link before the first frame.
const PROTOCOL: &str = "minarbot-vnc-v1";
/// A sample slower than this asks the desktop for low quality and high
/// compression.
const SLOW_LINK_MS: f64 = 130.0;
/// The screen gives up when the desktop has not answered by then.
const TIMEOUT_MS: i32 = 15_000;
/// The longest desktop clipboard text the screen hands to the page.
const CLIPBOARD_LIMIT: usize = 4000;

#[wasm_bindgen(inline_js = "
export function importModule(url) { return import(url); }
export function configureCursor(rfbClass, client, target, control) {
    if (rfbClass?.cursors?.dot && rfbClass.cursors.dot.w < 12) {
        const rows = [
            'XX',
            'X.X',
            'X..X',
            'X...X',
            'X....X',
            'X.....X',
            'X......X',
            'X.......X',
            'X........X',
            'X.........X',
            'X..........X',
            'X...........X',
            'X.......XXXXX',
            'X...X...X',
            'X..X X...X',
            'X.X   X...X',
            'XX    X...X',
            'X      X...X',
            '       X...X',
            '        X...X',
            '        X...X',
            '         XXX',
        ];
        const w = 16;
        const h = rows.length;
        const rgba = new Uint8Array(w * h * 4);
        for (let y = 0; y < h; y++) {
            const row = rows[y];
            for (let x = 0; x < row.length && x < w; x++) {
                const ch = row[x];
                if (ch === ' ') continue;
                const i = (y * w + x) * 4;
                const c = ch === '.' ? 255 : 0;
                rgba[i] = c;
                rgba[i + 1] = c;
                rgba[i + 2] = c;
                rgba[i + 3] = 255;
            }
        }
        rfbClass.cursors.dot = { rgbaPixels: rgba, w, h, hotx: 0, hoty: 0 };
    }
    const cursor = client?._cursor;
    const cursorCanvas = cursor?._canvas;
    if (!cursor) return;
    if (!control) {
        cursor._shouldShowCursor = () => false;
        cursor._hideCursor?.();
        return;
    }
    const topLayerHost = target?.closest?.('dialog:modal');
    if (cursorCanvas && topLayerHost && cursorCanvas.parentNode === document.body) {
        topLayerHost.appendChild(cursorCanvas);
        const origDetach = cursor.detach.bind(cursor);
        cursor.detach = () => {
            cursorCanvas.remove();
            return origDetach();
        };
    }
}
")]
extern "C" {
    #[wasm_bindgen(js_name = importModule)]
    fn import_module(url: &str) -> js_sys::Promise;
    #[wasm_bindgen(js_name = configureCursor)]
    fn configure_cursor(rfb_class: &JsValue, client: &Rfb, target: &HtmlElement, control: bool);
}

#[wasm_bindgen]
extern "C" {
    /// noVNC's `RFB` client.
    #[wasm_bindgen(extends = web_sys::EventTarget)]
    type Rfb;
    #[wasm_bindgen(method, setter = viewOnly)]
    fn set_view_only(this: &Rfb, value: bool);
    #[wasm_bindgen(method, setter = scaleViewport)]
    fn set_scale_viewport(this: &Rfb, value: bool);
    #[wasm_bindgen(method, setter = resizeSession)]
    fn set_resize_session(this: &Rfb, value: bool);
    #[wasm_bindgen(method, setter = background)]
    fn set_background(this: &Rfb, value: &str);
    #[wasm_bindgen(method, setter = focusOnClick)]
    fn set_focus_on_click(this: &Rfb, value: bool);
    #[wasm_bindgen(method, setter = showDotCursor)]
    fn set_show_dot_cursor(this: &Rfb, value: bool);
    #[wasm_bindgen(method, setter = qualityLevel)]
    fn set_quality_level(this: &Rfb, value: u8);
    #[wasm_bindgen(method, setter = compressionLevel)]
    fn set_compression_level(this: &Rfb, value: u8);
    #[wasm_bindgen(method)]
    fn disconnect(this: &Rfb);
    #[wasm_bindgen(method, js_name = sendKey)]
    fn send_key(this: &Rfb, keysym: u32);
}

/// What the screen tells its panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Update {
    /// Connection status, such as `Live` or why the screen closed.
    Status(&'static str),
    /// Clipboard text the desktop offered while the person is in control.
    Clipboard(String),
}

/// The status a relay close code means.
fn close_status(code: u16) -> &'static str {
    match code {
        4408 => "Viewer limit reached.",
        4409 => "Desktop stopped.",
        _ => "Screen connection closed.",
    }
}

/// The status for a failed ticket request, by the server's error code.
fn ticket_status(code: Option<&str>) -> &'static str {
    if code == Some("viewer_limit") {
        "Viewer limit reached."
    } else {
        "Screen connection failed."
    }
}

/// The code of an error reply: `error.code` when `error` is an object,
/// otherwise a top-level `code`.
fn error_code(body: &Value) -> Option<&str> {
    match body.get("error") {
        Some(error @ (Value::Object(_) | Value::Array(_) | Value::Null)) => error["code"].as_str(),
        _ => body["code"].as_str(),
    }
}

/// What desktop clipboard text becomes: the text, or why it was refused.
/// The limit counts UTF-16 code units, as the server does.
fn clipboard_update(text: String) -> Update {
    if text.encode_utf16().count() <= CLIPBOARD_LIMIT {
        Update::Clipboard(text)
    } else {
        Update::Status("Clipboard text exceeds 4000 characters.")
    }
}

type Listener = Closure<dyn FnMut(Event)>;

struct Inner {
    target: HtmlElement,
    control: bool,
    report: Box<dyn Fn(Update)>,
    /// Aborts the ticket request and removes every listener on dispose.
    abort: AbortController,
    disposed: Cell<bool>,
    socket: RefCell<Option<WebSocket>>,
    client: RefCell<Option<Rfb>>,
    timer: Cell<Option<i32>>,
    timeout: RefCell<Option<Closure<dyn FnMut()>>>,
    listeners: RefCell<Vec<Listener>>,
}

/// One mounted screen. Dropping it disconnects and clears the screen.
pub(super) struct VncScreen(Rc<Inner>);

impl Drop for VncScreen {
    fn drop(&mut self) {
        self.0.dispose();
    }
}

impl VncScreen {
    /// Connect `target` to `agent`'s desktop, watching or (with `control`)
    /// in control at control `revision`. `report` receives every update.
    pub(super) fn mount(
        target: HtmlElement,
        agent: String,
        revision: u64,
        control: bool,
        report: impl Fn(Update) + 'static,
    ) -> Option<Self> {
        let inner = Rc::new(Inner {
            target,
            control,
            report: Box::new(report),
            abort: AbortController::new().ok()?,
            disposed: Cell::new(false),
            socket: RefCell::new(None),
            client: RefCell::new(None),
            timer: Cell::new(None),
            timeout: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&inner);
        let timeout = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.timer.set(None);
                inner.fail("Screen connection timed out.");
            }
        });
        inner.timer.set(
            window()
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    timeout.as_ref().unchecked_ref(),
                    TIMEOUT_MS,
                )
                .ok(),
        );
        inner.timeout.replace(Some(timeout));
        inner.status("Connecting to computer…");
        let weak = Rc::downgrade(&inner);
        leptos::task::spawn_local(async move {
            let failure = connect(&weak, &agent, revision).await;
            if let (Err(status), Some(inner)) = (failure, weak.upgrade()) {
                if !inner.disposed.get() {
                    inner.fail(status);
                }
            }
        });
        Some(Self(inner))
    }
}

/// Keep the screen `mount` returns in `node` while it exists; the effect
/// replaces it whenever what `mount` reads changes.
pub(super) fn mount_screen(
    node: NodeRef<Div>,
    mount: impl Fn(HtmlElement) -> Option<VncScreen> + 'static,
) -> Callback<u32> {
    let screen = StoredValue::new_local(None::<VncScreen>);
    Effect::new(move |_| {
        let next = node.get().and_then(|node| {
            screen.set_value(None);
            mount(node.unchecked_into())
        });
        screen.set_value(next);
    });
    on_cleanup(move || screen.set_value(None));
    // Never capture an old connection across a change of control.
    Callback::new(move |key| {
        screen.try_with_value(|mounted| {
            if let Some(VncScreen(inner)) = mounted
                .as_ref()
                .filter(|s| s.0.control && !s.0.disposed.get())
            {
                if let Some(client) = inner.client.borrow().as_ref() {
                    client.send_key(key);
                }
            }
        });
    })
}

impl Inner {
    fn status(&self, status: &'static str) {
        if !self.disposed.get() {
            (self.report)(Update::Status(status));
        }
    }

    fn fail(&self, status: &'static str) {
        self.status(status);
        self.dispose();
    }

    fn stop_timer(&self) {
        if let Some(timer) = self.timer.take() {
            window().clear_timeout_with_handle(timer);
        }
    }

    fn dispose(&self) {
        if self.disposed.replace(true) {
            return;
        }
        self.abort.abort();
        self.stop_timer();
        if let Some(client) = self.client.borrow().as_ref() {
            client.disconnect();
        } else if let Some(socket) = self.socket.borrow().as_ref() {
            if socket.ready_state() < WebSocket::CLOSING {
                let _ = socket.close();
            }
        }
        self.target.replace_children_with_node_0();
    }

    /// Listen to `kind` on `target` until dispose; `once` removes the
    /// listener after its first event.
    fn listen(
        self: &Rc<Self>,
        target: &web_sys::EventTarget,
        kind: &str,
        once: bool,
        handle: impl FnMut(&Rc<Self>, Event) + 'static,
    ) {
        let weak: Weak<Self> = Rc::downgrade(self);
        let mut handle = handle;
        let listener = Listener::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                handle(&inner, event);
            }
        });
        let options = AddEventListenerOptions::new();
        options.set_once(once);
        options.set_signal(&self.abort.signal());
        let _ = target.add_event_listener_with_callback_and_add_event_listener_options(
            kind,
            listener.as_ref().unchecked_ref(),
            &options,
        );
        self.listeners.borrow_mut().push(listener);
    }

    /// Start noVNC on the open relay; `slow` asks for a lighter stream.
    fn attach(self: &Rc<Self>, class: &JsValue, socket: &WebSocket, slow: bool) {
        if self.disposed.get() {
            return;
        }
        let options = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&options, &"shared".into(), &JsValue::TRUE);
        let Ok(client) = js_sys::Reflect::construct(
            class.unchecked_ref::<js_sys::Function>(),
            &js_sys::Array::of3(&self.target, socket, &options),
        ) else {
            self.fail("Screen connection failed.");
            return;
        };
        let client: Rfb = client.unchecked_into();
        if slow {
            client.set_quality_level(0);
            client.set_compression_level(6);
        }
        client.set_view_only(!self.control);
        client.set_scale_viewport(true);
        client.set_resize_session(false);
        client.set_background("transparent");
        client.set_focus_on_click(self.control);
        configure_cursor(class, &client, &self.target, self.control);
        client.set_show_dot_cursor(self.control);
        self.listen(&client, "connect", true, |inner, _| {
            inner.stop_timer();
            inner.status("Live");
        });
        self.listen(&client, "clipboard", false, |inner, event| {
            let text = event
                .dyn_ref::<web_sys::CustomEvent>()
                .and_then(|event| js_sys::Reflect::get(&event.detail(), &"text".into()).ok())
                .and_then(|text| text.as_string());
            if let (true, Some(text)) = (inner.control, text) {
                match clipboard_update(text) {
                    Update::Status(status) => inner.status(status),
                    update => (inner.report)(update),
                }
            }
        });
        self.client.replace(Some(client));
    }
}

/// Request a ticket, then open the relay. `Err` carries the status to fail
/// with; a dispose on the way stops quietly.
async fn connect(weak: &Weak<Inner>, agent: &str, revision: u64) -> Result<(), &'static str> {
    let failed = "Screen connection failed.";
    let module = JsFuture::from(import_module(NOVNC))
        .await
        .map_err(|_| failed)?;
    let class = js_sys::Reflect::get(&module, &"default".into()).map_err(|_| failed)?;
    let Some(inner) = weak.upgrade().filter(|inner| !inner.disposed.get()) else {
        return Ok(());
    };
    let signal = inner.abort.signal();
    let control = inner.control;
    drop(inner);
    let body = json!({"mode": if control { "control" } else { "watch" }, "revision": revision});
    let response = Request::post(&format!("/api/agents/{agent}/computer/vnc-ticket"))
        .abort_signal(Some(&signal))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .map_err(|_| failed)?
        .send()
        .await
        .map_err(|_| failed)?;
    let ok = response.ok();
    let value = response.json::<Value>().await.map_err(|_| failed)?;
    if !ok {
        return Err(ticket_status(error_code(&value)));
    }
    let ticket = value["ticket"].as_str().ok_or(failed)?;
    let Some(inner) = weak.upgrade().filter(|inner| !inner.disposed.get()) else {
        return Ok(());
    };
    let location = window().location();
    let href = location.href().map_err(|_| failed)?;
    let url = web_sys::Url::new_with_base(&format!("/api/agents/{agent}/computer/vnc"), &href)
        .map_err(|_| failed)?;
    let secure = location
        .protocol()
        .is_ok_and(|protocol| protocol == "https:");
    url.set_protocol(if secure { "wss:" } else { "ws:" });
    url.search_params().set("ticket", ticket);
    let protocols = js_sys::Array::of2(&PROTOCOL.into(), &"binary".into());
    let socket = WebSocket::new_with_str_sequence(&url.href(), &protocols).map_err(|_| failed)?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    inner.socket.replace(Some(socket.clone()));
    let opened_socket = socket.clone();
    inner.listen(&socket, "open", true, move |inner, _| {
        let opened = now();
        if opened_socket.protocol() == PROTOCOL {
            let (class, socket) = (class.clone(), opened_socket.clone());
            inner.listen(&opened_socket, "message", true, move |inner, _| {
                inner.attach(&class, &socket, now() - opened > SLOW_LINK_MS);
            });
        } else {
            inner.attach(&class, &opened_socket, false);
        }
    });
    inner.listen(&socket, "close", true, |inner, event| {
        let code = event
            .dyn_ref::<web_sys::CloseEvent>()
            .map_or(0, web_sys::CloseEvent::code);
        inner.fail(close_status(code));
    });
    Ok(())
}

fn now() -> f64 {
    window()
        .performance()
        .map_or(0.0, |performance| performance.now())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Result = std::result::Result<(), String>;

    fn check<T: PartialEq + std::fmt::Debug>(actual: T, expected: T) -> Result {
        if actual == expected {
            Ok(())
        } else {
            Err(format!("expected {expected:?}, got {actual:?}"))
        }
    }

    #[test]
    fn close_codes_name_the_reason() -> Result {
        check(close_status(4408), "Viewer limit reached.")?;
        check(close_status(4409), "Desktop stopped.")?;
        for code in [1000, 1006, 1011, 4401, 4410] {
            check(close_status(code), "Screen connection closed.")?;
        }
        Ok(())
    }

    #[test]
    fn only_a_viewer_limit_ticket_failure_names_the_limit() -> Result {
        check(ticket_status(Some("viewer_limit")), "Viewer limit reached.")?;
        check(
            ticket_status(Some("desktop_stopped")),
            "Screen connection failed.",
        )?;
        check(ticket_status(None), "Screen connection failed.")
    }

    #[test]
    fn error_code_reads_the_error_object_or_the_body() -> Result {
        let code = |body: Value| error_code(&body).map(str::to_owned);
        check(
            code(json!({"error": {"code": "viewer_limit", "message": "Too many."}})),
            Some("viewer_limit".into()),
        )?;
        check(
            code(json!({"error": "Too many.", "code": "viewer_limit"})),
            Some("viewer_limit".into()),
        )?;
        check(
            code(json!({"code": "viewer_limit"})),
            Some("viewer_limit".into()),
        )?;
        check(
            code(json!({"error": {"message": "x"}, "code": "viewer_limit"})),
            None,
        )?;
        check(code(json!({"error": null, "code": "viewer_limit"})), None)?;
        check(code(json!({"error": {"code": 429}})), None)
    }

    #[test]
    fn clipboard_text_counts_utf16_units_up_to_the_limit() -> Result {
        let fits = "a".repeat(4000);
        check(clipboard_update(fits.clone()), Update::Clipboard(fits))?;
        let over = "a".repeat(4001);
        check(
            clipboard_update(over),
            Update::Status("Clipboard text exceeds 4000 characters."),
        )?;
        // Each of these is two UTF-16 units, as JavaScript's `length` counts.
        let wide = "😀".repeat(2001);
        check(
            clipboard_update(wide),
            Update::Status("Clipboard text exceeds 4000 characters."),
        )?;
        let wide = "😀".repeat(2000);
        check(clipboard_update(wide.clone()), Update::Clipboard(wide))
    }
}
