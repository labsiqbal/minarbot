// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! The HTML reply bridge: theme in, size, draft, context and links out.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use leptos::prelude::{document, window};
use wasm_bindgen::JsCast;

use super::{
    data::{self, has_control, js_trim, utf16_len, Data, Host},
    Bindings, FrameAction, FrameQueue, FrameQueueGuard, Listener, ThemeObserver,
};

/// Host theme tokens sent to the frame as its public presentation variables.
const THEME_TOKENS: [(&str, &str); 16] = [
    ("--background", "--color-bg-pane"),
    ("--foreground", "--color-text-primary"),
    ("--muted", "--color-bg-active-solid"),
    ("--muted-foreground", "--color-text-secondary"),
    ("--card", "--color-bg-elevated"),
    ("--border", "--color-border-primary"),
    ("--primary", "--color-brand"),
    ("--primary-soft", "--color-brand-soft"),
    ("--primary-foreground", "--bot-on-action"),
    ("--accent", "--color-brand-text"),
    ("--ring", "--color-border-focus"),
    ("--chart-1", "--color-brand"),
    ("--radius", "--radius-md"),
    ("--font-sans", "--font-stack"),
    ("--text-sm", "--text-sm"),
    ("--font-mono", "--font-mono-stack"),
];
const DARK_CHART: [&str; 5] = ["#5eead4", "#fbbf24", "#c084fc", "#fb7185", "#a3e635"];
const LIGHT_CHART: [&str; 5] = ["#087f70", "#875400", "#8d2fc1", "#b11b56", "#4b7014"];
const MAX_CONTEXT: usize = 4096;
const MAX_DRAFT: usize = 16_000;
const MAX_LINK: usize = 2048;
const MIN_HEIGHT: f64 = 80.0;
const MAX_HEIGHT: f64 = 20_000.0;
/// Messages of one kind, other than sizes, closer together than this are dropped.
const THROTTLE_MS: f64 = 250.0;

/// A validated message from an HTML reply frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Message {
    Ready,
    Size(u32),
    /// Trimmed draft text; `well_formed` is false when it has lone surrogates.
    Draft {
        text: String,
        well_formed: bool,
    },
    /// JSON context for the next message.
    Context {
        data: String,
        well_formed: bool,
    },
    Link(String),
}

impl Message {
    fn kind(&self) -> usize {
        match self {
            Self::Ready => 0,
            Self::Size(_) => 1,
            Self::Draft { .. } => 2,
            Self::Context { .. } => 3,
            Self::Link(_) => 4,
        }
    }
}

/// Read one `message` event. `from_frame` says whether its source is this
/// reply's own window; `origin` is the event's origin.
pub(super) fn read_message<D: Data>(
    data: &D,
    from_frame: bool,
    origin: &str,
    channel: &str,
    render_id: &str,
    host: &impl Host,
) -> Option<Message> {
    if !from_frame || origin != "null" {
        return None;
    }
    if !matches!(data.shape(), data::Shape::Record | data::Shape::Object)
        || !data.get("channel").is(channel)
    {
        return None;
    }
    let value = data.get("value");
    match data.get("method").text()?.value.as_str() {
        "ready" => Some(Message::Ready),
        "size" => {
            let height = value
                .number()
                .filter(|height| height.is_finite() && *height > 0.0)?;
            Some(Message::Size(
                height.ceil().clamp(MIN_HEIGHT, MAX_HEIGHT) as u32
            ))
        }
        "draft" => {
            let text = value.text()?;
            let trimmed = js_trim(&text.value);
            (utf16_len(&text.value) <= MAX_DRAFT
                && !trimmed.is_empty()
                && !has_control(&text.value))
            .then(|| Message::Draft {
                text: trimmed.to_owned(),
                well_formed: text.well_formed(),
            })
        }
        "context" => {
            let data = value.text()?;
            valid_context(render_id, &data.value, host).then(|| Message::Context {
                well_formed: data.well_formed(),
                data: data.value,
            })
        }
        "link" => {
            let href = value.text()?.value;
            let bytes = href.as_bytes();
            let web = |scheme: &[u8]| {
                bytes.len() >= scheme.len() && bytes[..scheme.len()].eq_ignore_ascii_case(scheme)
            };
            if utf16_len(&href) > MAX_LINK || !(web(b"http://") || web(b"https://")) {
                return None;
            }
            host.url(&href)
                .filter(|url| !url.credentials)
                .map(|url| Message::Link(url.href))
        }
        _ => None,
    }
}

/// Context the server accepts: this reply's ID and at most 4 KiB of JSON.
pub(super) fn valid_context(render_id: &str, data: &str, host: &impl Host) -> bool {
    data::uuid_v4(render_id)
        && utf16_len(data) <= MAX_CONTEXT
        && data.len() <= MAX_CONTEXT
        && host.json_parses(data)
}

/// Drops repeated messages of one kind within [`THROTTLE_MS`]; sizes always
/// pass. Holds the last time of each kind, in [`Message::kind`] order.
pub(super) struct Throttle([f64; 5]);

impl Default for Throttle {
    fn default() -> Self {
        Self([f64::NEG_INFINITY; 5])
    }
}

impl Throttle {
    pub(super) fn allow(&mut self, message: &Message, now: f64) -> bool {
        let kind = message.kind();
        if !matches!(message, Message::Size(_)) && now - self.0[kind] < THROTTLE_MS {
            return false;
        }
        self.0[kind] = now;
        true
    }
}

/// Send the page's theme to the frame.
fn send_theme(
    iframe: &web_sys::HtmlIFrameElement,
    channel: &str,
    system: Option<&web_sys::MediaQueryList>,
) {
    let mode = super::theme_mode(system);
    let variables = js_sys::Object::new();
    for (name, value) in super::computed_tokens(iframe, &THEME_TOKENS) {
        if !value.is_empty() {
            super::set(&variables, &name, value);
        }
    }
    let chart = if mode == "dark" {
        DARK_CHART
    } else {
        LIGHT_CHART
    };
    for (index, color) in chart.iter().enumerate() {
        super::set(&variables, &format!("--chart-{}", index + 2), *color);
    }
    let message = js_sys::Object::new();
    super::set(&message, "channel", channel);
    super::set(&message, "method", "theme");
    super::set(&message, "mode", mode);
    super::set(&message, "variables", variables);
    // Only public presentation tokens cross into the opaque frame.
    if let Some(frame) = iframe.content_window() {
        let _ = frame.post_message(&message, "*");
    }
}

/// Bind the bridge for `iframe`; dropping the result unbinds it.
pub(super) fn bind(
    iframe: &web_sys::HtmlIFrameElement,
    channel: &str,
    render_id: &str,
    set_height: Rc<dyn Fn(u32)>,
    action: Rc<dyn Fn(FrameAction)>,
) -> Bindings {
    let system = Rc::new(super::dark_scheme());
    let theme: Rc<dyn Fn()> = {
        let (iframe, channel, system) = (iframe.clone(), channel.to_owned(), system.clone());
        Rc::new(move || send_theme(&iframe, &channel, (*system).as_ref()))
    };
    let queue = FrameQueue::default();
    let throttle = RefCell::new(Throttle::default());
    let scheduled = Rc::new(Cell::new(false));
    let measured = Rc::new(Cell::new(0));
    let receive = {
        let (iframe, channel, render_id) =
            (iframe.clone(), channel.to_owned(), render_id.to_owned());
        let (theme, queue) = (theme.clone(), queue.clone());
        move |event: web_sys::Event| {
            let Some(event) = event.dyn_ref::<web_sys::MessageEvent>() else {
                return;
            };
            let from_frame = super::from_frame(event, &iframe);
            let now = super::now();
            let Some(message) = read_message(
                &event.data(),
                from_frame,
                &event.origin(),
                &channel,
                &render_id,
                &data::Browser,
            ) else {
                return;
            };
            if !throttle.borrow_mut().allow(&message, now) {
                return;
            }
            match message {
                Message::Size(height) => {
                    measured.set(height);
                    if !scheduled.get() {
                        scheduled.set(true);
                        let (scheduled, measured, set_height) =
                            (scheduled.clone(), measured.clone(), set_height.clone());
                        queue.schedule(move || {
                            scheduled.set(false);
                            set_height(measured.get());
                        });
                    }
                }
                Message::Ready => theme(),
                // A string with lone surrogates never reached the conversation
                // before either: its JSON form did not parse.
                Message::Context { data, well_formed } => {
                    if well_formed {
                        action(FrameAction::Context {
                            render_id: render_id.clone(),
                            data,
                        });
                    }
                }
                Message::Draft { text, well_formed } => {
                    if super::interacting(&iframe) && well_formed {
                        action(FrameAction::Draft(text));
                    }
                }
                Message::Link(href) => {
                    if super::interacting(&iframe) {
                        super::open_link(&href);
                    }
                }
            }
        }
    };
    let mut bindings: Vec<Box<dyn std::any::Any>> = vec![Box::new(FrameQueueGuard(queue))];
    if let Some(root) = document().document_element() {
        let theme = theme.clone();
        bindings.push(Box::new(ThemeObserver::new(&root, move || theme())));
    }
    if let Some(system) = (*system).as_ref() {
        let theme = theme.clone();
        bindings.push(Box::new(Listener::new(system, "change", move |_| theme())));
    }
    bindings.push(Box::new(Listener::new(iframe, "load", move |_| theme())));
    bindings.push(Box::new(Listener::new(&window(), "message", receive)));
    Bindings(bindings)
}
