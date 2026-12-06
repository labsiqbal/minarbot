// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! The MCP app host: the JSON-RPC side of an app frame, its server
//! requests and the approvals they need.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use leptos::prelude::{document, window};
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::{
    approval,
    data::{error_message, Browser, Data},
    mcp_app::{self, Admission, Incoming, Requests},
    Bindings, FrameAction, FrameQueue, FrameQueueGuard, Listener, Scheduled, ThemeObserver,
};

/// Host theme tokens sent to the app as MCP style variables.
const STYLES: [(&str, &str); 10] = [
    ("--color-background-primary", "--color-bg-pane"),
    ("--color-background-secondary", "--color-bg-elevated"),
    ("--color-background-tertiary", "--color-bg-active-solid"),
    ("--color-text-primary", "--color-text-primary"),
    ("--color-text-secondary", "--color-text-secondary"),
    ("--color-border-primary", "--color-border-primary"),
    ("--color-ring-primary", "--color-border-focus"),
    ("--font-sans", "--font-stack"),
    ("--font-mono", "--font-mono-stack"),
    ("--border-radius-md", "--radius-md"),
];
/// How long an app may take to finish `ui/initialize` after it loads.
const START_TIMEOUT_MS: i32 = 12_000;
const CLOSED: &str = "MCP app closed after navigation.";

thread_local! {
    /// One approval at a time across every app on the page.
    static APPROVAL_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// One mounted app frame.
pub(super) struct App {
    pub(super) iframe: web_sys::HtmlIFrameElement,
    /// `<conversation>/mcp-apps/<id>`, the base of the app's server routes.
    pub(super) path: String,
    pub(super) channel: String,
    pub(super) id: String,
    /// The loading and error line above the frame.
    pub(super) status: web_sys::HtmlElement,
    pub(super) action: Rc<dyn Fn(FrameAction)>,
    pub(super) set_height: Rc<dyn Fn(u32)>,
}

/// A JSON-RPC error for the app.
#[derive(Debug)]
struct Failure {
    code: i32,
    message: String,
}

fn invalid(message: &str) -> Failure {
    Failure {
        code: -32602,
        message: message.into(),
    }
}

fn failed(message: impl Into<String>) -> Failure {
    Failure {
        code: -32000,
        message: message.into(),
    }
}

struct Host {
    app: App,
    abort: web_sys::AbortController,
    queue: FrameQueue,
    system: Option<web_sys::MediaQueryList>,
    requests: RefCell<Requests>,
    bootstrap: RefCell<Option<JsValue>>,
    initializing: Cell<bool>,
    initialized: Cell<bool>,
    sent_context: RefCell<String>,
    loads: Cell<u32>,
    measured: Cell<u32>,
    measuring: Cell<bool>,
    start_timer: RefCell<Option<Scheduled>>,
}

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = js_sys::Object::new();
    for (key, value) in fields {
        super::set(&object, key, value.clone());
    }
    object.into()
}

fn empty() -> JsValue {
    js_sys::Object::new().into()
}

/// `String(value)`, as a template literal shows it.
fn display(value: &JsValue) -> String {
    value.as_string().unwrap_or_else(|| {
        js_sys::Reflect::get(&js_sys::global(), &"String".into())
            .ok()
            .and_then(|string| string.dyn_into::<js_sys::Function>().ok())
            .and_then(|string| string.call1(&JsValue::UNDEFINED, value).ok())
            .and_then(|text| text.as_string())
            .unwrap_or_default()
    })
}

impl Host {
    fn aborted(&self) -> bool {
        self.abort.signal().aborted()
    }

    /// The bootstrap data, once `ui/initialize` loaded it.
    fn bootstrap(&self) -> Option<JsValue> {
        self.bootstrap.borrow().clone().filter(JsValue::is_truthy)
    }

    fn host_context(&self) -> JsValue {
        let variables = js_sys::Object::new();
        for (key, value) in super::computed_tokens(&self.app.iframe, &STYLES) {
            super::set(&variables, &key, value);
        }
        let mut fields = vec![
            (
                "theme",
                JsValue::from(super::theme_mode(self.system.as_ref())),
            ),
            ("styles", object(&[("variables", variables.into())])),
            ("displayMode", "inline".into()),
            (
                "availableDisplayModes",
                js_sys::Array::of1(&"inline".into()).into(),
            ),
            (
                "containerDimensions",
                object(&[
                    ("width", self.app.iframe.client_width().into()),
                    ("maxHeight", mcp_app::MAX_HEIGHT.into()),
                ]),
            ),
            ("platform", "web".into()),
            ("locale", window().navigator().language().into()),
        ];
        if let Some(bootstrap) = self.bootstrap() {
            fields.push(("toolInfo", object(&[("tool", bootstrap.get("tool"))])));
        }
        object(&fields)
    }

    fn post(&self, fields: &[(&str, JsValue)]) {
        if self.aborted() {
            return;
        }
        let rpc = js_sys::Object::new();
        super::set(&rpc, "jsonrpc", "2.0");
        for (key, value) in fields {
            super::set(&rpc, key, value.clone());
        }
        let message = object(&[
            ("channel", self.app.channel.as_str().into()),
            ("rpc", rpc.into()),
        ]);
        // Opaque origins require "*" for delivery to the pinned Window.
        if let Some(frame) = self.app.iframe.content_window() {
            let _ = frame.post_message(&message, "*");
        }
    }

    fn notify(&self, method: &str, params: JsValue) {
        self.post(&[("method", method.into()), ("params", params)]);
    }

    fn reject(&self, id: &JsValue, failure: &Failure) {
        let error = object(&[
            ("code", failure.code.into()),
            ("message", failure.message.as_str().into()),
        ]);
        self.post(&[("id", id.clone()), ("error", error)]);
    }

    fn stop(&self, message: &str) {
        self.abort.abort();
        self.app.status.set_text_content(Some(message));
        self.app.status.set_hidden(false);
        self.app.iframe.set_hidden(true);
    }

    fn theme_changed(&self) {
        if !self.initialized.get() || self.aborted() {
            return;
        }
        let context = self.host_context();
        let next = context.json().unwrap_or_default();
        if *self.sent_context.borrow() != next {
            *self.sent_context.borrow_mut() = next;
            self.notify("ui/notifications/host-context-changed", context);
        }
    }

    /// A request to the app's server routes, read as Minarbot reads JSON.
    async fn request(&self, route: &str, body: Option<String>) -> Result<JsValue, Failure> {
        let init = web_sys::RequestInit::new();
        init.set_signal(Some(&self.abort.signal()));
        if let Some(body) = body {
            init.set_method("POST");
            init.set_headers(&object(&[("Content-Type", "application/json".into())]));
            init.set_body(&body.into());
        }
        let url = format!("{}{route}", self.app.path);
        let response = JsFuture::from(window().fetch_with_str_and_init(&url, &init))
            .await
            .map_err(|error| failed(error_message(&error, "MCP app request failed.")))?;
        let response: web_sys::Response = response.unchecked_into();
        let status = response.status();
        let text = match response.text() {
            Ok(text) => JsFuture::from(text).await,
            Err(error) => Err(error),
        };
        let text = text.map_err(|error| {
            let aborted = error
                .dyn_ref::<js_sys::Error>()
                .is_some_and(|error| error.name() == "AbortError");
            failed(if aborted {
                error_message(&error, "MCP app request failed.")
            } else {
                "Minarbot connection lost. Try again.".into()
            })
        })?;
        let fallback = format!("HTTP {status}");
        let Ok(body) = js_sys::JSON::parse(&text.as_string().unwrap_or_default()) else {
            return Err(failed(if matches!(status, 502..=504) {
                "Minarbot is restarting. Try again in a moment.".to_owned()
            } else if response.ok() {
                "Minarbot returned an invalid response. Try again.".to_owned()
            } else {
                fallback
            }));
        };
        if !response.ok() {
            let error = body.get("error");
            let message = if error.is_string() {
                error
            } else {
                error.get("message")
            };
            return Err(failed(message.as_string().unwrap_or(fallback)));
        }
        Ok(body)
    }

    async fn confirm(&self, title: &str, text: &str, label: &str) -> Result<(), Failure> {
        let busy = APPROVAL_OPEN.get()
            || document()
                .query_selector(
                    r#"dialog:modal, [role="dialog"]:not(dialog), [role="alertdialog"]:not(dialog)"#,
                )
                .map_err(|error| failed(error_message(&error, "MCP app request failed.")))?
                .is_some();
        if busy {
            return Err(failed("Finish the open dialog and try again."));
        }
        APPROVAL_OPEN.set(true);
        let approved = approval::ask(title, text, label, &self.abort.signal()).await;
        APPROVAL_OPEN.set(false);
        if !approved || self.aborted() {
            return Err(failed("Request declined."));
        }
        Ok(())
    }

    async fn run(&self, method: &str, params: JsValue) -> Result<JsValue, Failure> {
        if method == "ping" {
            return Ok(empty());
        }
        if method == "ui/initialize" {
            if self.initializing.get()
                || self.bootstrap().is_some()
                || !params.get("protocolVersion").is_string()
            {
                return Err(invalid("Invalid app initialization."));
            }
            self.initializing.set(true);
            let loaded = self.request("/data", None).await;
            self.initializing.set(false);
            let bootstrap = loaded?;
            *self.bootstrap.borrow_mut() = Some(bootstrap.clone());
            let context = self.host_context();
            *self.sent_context.borrow_mut() = context.json().unwrap_or_default();
            let text = || object(&[("text", empty())]);
            return Ok(object(&[
                ("protocolVersion", mcp_app::PROTOCOL_VERSION.into()),
                (
                    "hostInfo",
                    object(&[
                        ("name", "Minarbot".into()),
                        ("version", bootstrap.get("hostVersion")),
                    ]),
                ),
                (
                    "hostCapabilities",
                    object(&[
                        ("serverTools", empty()),
                        ("openLinks", empty()),
                        ("message", text()),
                        (
                            "updateModelContext",
                            object(&[("text", empty()), ("structuredContent", empty())]),
                        ),
                        ("sandbox", object(&[("csp", bootstrap.get("csp"))])),
                    ]),
                ),
                ("hostContext", context),
            ]));
        }
        let Some(bootstrap) = self.bootstrap().filter(|_| self.initialized.get()) else {
            return Err(failed("Initialize the MCP app first."));
        };
        let server = display(&bootstrap.get("server"));
        match method {
            "tools/call" => {
                let call = mcp_app::tool(&params)
                    .ok_or_else(|| invalid("Expected a tool name and object arguments."))?;
                let reply = self.request("/call", Some(call.body(None))).await?;
                if reply.get("status").is("complete") {
                    return Ok(reply.get("result"));
                }
                let title = format!("Allow {server} to run {}?", call.name);
                self.confirm(&title, &call.arguments_pretty, "Run tool")
                    .await?;
                let approval = reply.get("id").json();
                let approved = self
                    .request("/call", Some(call.body(approval.as_deref())))
                    .await?;
                if !approved.get("status").is("complete") {
                    return Err(failed("Tool approval expired."));
                }
                Ok(approved.get("result"))
            }
            "ui/message" => {
                let text = mcp_app::message(&params)
                    .ok_or_else(|| invalid("Expected a text message from the user role."))?;
                let title = format!("Send message from {server}?");
                self.confirm(&title, &text.value, "Send message").await?;
                // A message with lone surrogates never reached the
                // conversation before either: its JSON form did not parse.
                if text.well_formed() {
                    (self.app.action)(FrameAction::Message(text.value));
                }
                Ok(empty())
            }
            "ui/update-model-context" => {
                let data = mcp_app::context(&params)
                    .ok_or_else(|| invalid("Expected text or structured context within 4 KiB."))?;
                (self.app.action)(FrameAction::Context {
                    render_id: self.app.id.clone(),
                    data,
                });
                Ok(empty())
            }
            "ui/open-link" => {
                let href = mcp_app::link(&params.get("url"), &Browser)
                    .ok_or_else(|| invalid("Expected an HTTP or HTTPS link."))?;
                if !super::interacting(&self.app.iframe) {
                    return Err(failed("Open links from the app."));
                }
                super::open_link(&href);
                Ok(empty())
            }
            _ => Err(Failure {
                code: -32601,
                message: "Method not supported.".into(),
            }),
        }
    }

    fn receive(self: &Rc<Self>, event: &web_sys::MessageEvent) {
        if self.aborted() {
            return;
        }
        let from_frame = super::from_frame(event, &self.app.iframe);
        let Some(incoming) = mcp_app::read_message(
            &event.data(),
            from_frame,
            &event.origin(),
            &self.app.channel,
        ) else {
            return;
        };
        let (id, key, method, params) = match incoming {
            Incoming::Closed => return self.stop(CLOSED),
            Incoming::Notification { method, params } => return self.notified(&method, &params),
            Incoming::Request {
                id,
                key,
                method,
                params,
            } => (id, key, method, params),
        };
        let admission = self.requests.borrow_mut().admit(&key, super::now());
        match admission {
            Admission::Duplicate => {}
            Admission::TooMany => self.reject(&id, &failed("Too many requests.")),
            Admission::Run => {
                let host = self.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    match host.run(&method, params).await {
                        Ok(result) => host.post(&[("id", id), ("result", result)]),
                        Err(failure) => host.reject(&id, &failure),
                    }
                    host.requests.borrow_mut().finish(&key);
                });
            }
        }
    }

    fn notified(self: &Rc<Self>, method: &str, params: &JsValue) {
        if method == "ui/notifications/initialized" && !self.initialized.get() {
            if let Some(bootstrap) = self.bootstrap() {
                self.initialized.set(true);
                self.app.status.set_hidden(true);
                self.notify(
                    "ui/notifications/tool-input",
                    object(&[("arguments", bootstrap.get("arguments"))]),
                );
                self.notify("ui/notifications/tool-result", bootstrap.get("result"));
                self.theme_changed();
            }
        }
        if !self.initialized.get() || method != "ui/notifications/size-changed" {
            return;
        }
        let Some(height) = mcp_app::height(params) else {
            return;
        };
        self.measured.set(height);
        if !self.measuring.get() {
            self.measuring.set(true);
            let host = Rc::downgrade(self);
            self.queue.schedule(move || {
                if let Some(host) = host.upgrade() {
                    host.measuring.set(false);
                    (host.app.set_height)(host.measured.get());
                }
            });
        }
    }

    fn loaded(self: &Rc<Self>) {
        let loads = self.loads.get() + 1;
        self.loads.set(loads);
        if loads > 1 {
            self.stop(CLOSED);
        } else if !self.initialized.get() {
            let host = Rc::downgrade(self);
            let callback = Closure::<dyn FnMut()>::new(move || {
                if let Some(host) = host.upgrade() {
                    if !host.initialized.get() && !host.aborted() {
                        host.stop("MCP app did not start.");
                    }
                }
            });
            if let Ok(id) = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.as_ref().unchecked_ref(),
                START_TIMEOUT_MS,
            ) {
                *self.start_timer.borrow_mut() = Some((id, callback));
            }
        }
    }
}

/// Aborts the app's requests and approval and clears its start timer on drop.
struct Shutdown(Rc<Host>);

impl Drop for Shutdown {
    fn drop(&mut self) {
        self.0.abort.abort();
        if let Some((id, _)) = self.0.start_timer.borrow_mut().take() {
            window().clear_timeout_with_handle(id);
        }
    }
}

/// A `ResizeObserver` on the frame, disconnected on drop.
struct SizeObserver {
    observer: Option<web_sys::ResizeObserver>,
    _callback: Closure<dyn FnMut()>,
}

impl Drop for SizeObserver {
    fn drop(&mut self) {
        if let Some(observer) = &self.observer {
            observer.disconnect();
        }
    }
}

/// Bind the host for `app`; dropping the result unbinds it.
pub(super) fn bind(app: App) -> Option<Bindings> {
    let iframe = app.iframe.clone();
    let queue = FrameQueue::default();
    let host = Rc::new(Host {
        app,
        abort: web_sys::AbortController::new().ok()?,
        queue: queue.clone(),
        system: super::dark_scheme(),
        requests: RefCell::default(),
        bootstrap: RefCell::default(),
        initializing: Cell::new(false),
        initialized: Cell::new(false),
        sent_context: RefCell::default(),
        loads: Cell::new(0),
        measured: Cell::new(240),
        measuring: Cell::new(false),
        start_timer: RefCell::default(),
    });
    let weak = |host: &Rc<Host>| -> Weak<Host> { Rc::downgrade(host) };
    let theme_changed = {
        let host = weak(&host);
        move || {
            if let Some(host) = host.upgrade() {
                host.theme_changed();
            }
        }
    };
    let mut bindings: Vec<Box<dyn std::any::Any>> = vec![
        Box::new(Shutdown(host.clone())),
        Box::new(FrameQueueGuard(queue)),
    ];
    if let Some(root) = document().document_element() {
        bindings.push(Box::new(ThemeObserver::new(&root, theme_changed.clone())));
    }
    let callback = Closure::<dyn FnMut()>::new(theme_changed.clone());
    let observer = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()).ok();
    if let Some(observer) = &observer {
        observer.observe(&iframe);
    }
    bindings.push(Box::new(SizeObserver {
        observer,
        _callback: callback,
    }));
    if let Some(system) = &host.system {
        let theme_changed = theme_changed.clone();
        bindings.push(Box::new(Listener::new(system, "change", move |_| {
            theme_changed()
        })));
    }
    let receiver = weak(&host);
    bindings.push(Box::new(Listener::new(
        &window(),
        "message",
        move |event| {
            if let (Some(host), Some(event)) =
                (receiver.upgrade(), event.dyn_ref::<web_sys::MessageEvent>())
            {
                host.receive(event);
            }
        },
    )));
    let loader = weak(&host);
    bindings.push(Box::new(Listener::new(&iframe, "load", move |_| {
        if let Some(host) = loader.upgrade() {
            host.loaded();
        }
    })));
    Some(Bindings(bindings))
}
