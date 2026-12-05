// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! HTML replies and MCP apps: agent-made pages shown inline in a turn.
//!
//! Each page runs in an opaque sandboxed iframe (`allow-scripts allow-forms`)
//! served by Minarbot, and talks to the conversation only through
//! `postMessage`. A random channel ID in the frame's URL fragment, the
//! frame's own window as the source and the opaque `"null"` origin are
//! checked on every message, so other frames and the page cannot speak for
//! it. Only the validated actions in [`FrameAction`] reach the conversation.

mod approval;
mod data;
mod html_reply;
mod mcp_app;
mod mcp_bridge;
#[cfg(test)]
mod tests;

use std::{cell::RefCell, rc::Rc};

use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast, JsValue};

use super::{protocol::ReplyContext, Chat, Reply, MAX_MESSAGE};

/// What a frame may ask of the conversation.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum FrameAction {
    /// An MCP app sends a message the person approved.
    Message(String),
    /// An HTML reply adds text to the draft after a click inside it.
    Draft(String),
    /// Context for the next message; empty `data` clears it.
    Context { render_id: String, data: String },
}

/// Mount the frame for `reply` while the returned node is in the page.
pub(super) fn rich_frame(chat: Chat, reply: Reply, mcp: bool) -> impl IntoView {
    let scope = chat.base();
    let node = NodeRef::<leptos::html::Div>::new();
    let mounted = StoredValue::new_local(None::<Mounted>);
    Effect::new(move |_| {
        mounted.set_value(None);
        let wrapper: Option<web_sys::HtmlElement> = node.get().map(JsCast::unchecked_into);
        let action: Rc<dyn Fn(FrameAction)> = Rc::new(move |action| act(chat, action));
        mounted.set_value(wrapper.and_then(|wrapper| mount(&wrapper, &scope, &reply, mcp, action)));
    });
    on_cleanup(move || {
        let _ = mounted.try_set_value(None);
    });
    view! { <div node_ref=node></div> }
}

fn act(chat: Chat, action: FrameAction) {
    if chat.locked() {
        return;
    }
    match action {
        FrameAction::Message(text) => chat.send_from_app(&text),
        FrameAction::Draft(text) => {
            if text.trim().is_empty() {
                return;
            }
            let old = chat.draft.get_untracked();
            let text = if old.trim().is_empty() {
                text
            } else {
                format!("{old}\n\n{text}")
            };
            if text.encode_utf16().count() <= MAX_MESSAGE {
                chat.draft(text);
            } else {
                chat.error
                    .set("Free up space in your draft before adding this reply.".into());
            }
        }
        FrameAction::Context { render_id, data } => {
            if data.is_empty() {
                chat.context.set(None);
                return;
            }
            let context = ReplyContext { render_id, data };
            if context.valid() {
                chat.context.set(Some(context));
            }
        }
    }
}

/// A mounted frame; dropping it unbinds the bridge and empties the wrapper.
struct Mounted {
    wrapper: web_sys::HtmlElement,
    bindings: Bindings,
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.bindings.0.clear();
        self.wrapper.replace_children_with_node_0();
    }
}

fn mount(
    wrapper: &web_sys::HtmlElement,
    scope: &str,
    reply: &Reply,
    mcp: bool,
    action: Rc<dyn Fn(FrameAction)>,
) -> Option<Mounted> {
    let height = reply.height.unwrap_or(240);
    let valid = data::reference(&reply.id, &reply.title) && (mcp || (80..=2000).contains(&height));
    if !valid {
        return None;
    }
    let document = document();
    let channel = window().crypto().ok()?.random_uuid();
    let iframe: web_sys::HtmlIFrameElement =
        document.create_element("iframe").ok()?.unchecked_into();
    let path = format!(
        "{scope}{}{}",
        if mcp { "/mcp-apps/" } else { "/html-replies/" },
        reply.id
    );
    iframe.set_class_name(if mcp {
        "html-reply mcp-app-frame"
    } else {
        "html-reply"
    });
    iframe.set_title(&reply.title);
    let _ = iframe.sandbox().add_2("allow-scripts", "allow-forms");
    iframe.set_referrer_policy("no-referrer");
    let _ = iframe.set_attribute("loading", "lazy");
    iframe.set_height(&if mcp { 240 } else { height }.to_string());
    let frame = iframe.clone();
    let set_height: Rc<dyn Fn(u32)> = Rc::new(move |height| frame.set_height(&height.to_string()));
    let bindings = if mcp {
        let status: web_sys::HtmlElement = document.create_element("p").ok()?.unchecked_into();
        status.set_class_name("message-muted");
        let _ = status.set_attribute("role", "status");
        status.set_text_content(Some(&format!("Loading {}…", reply.title)));
        let _ = wrapper.append_with_node_1(&status);
        mcp_bridge::bind(mcp_bridge::App {
            iframe: iframe.clone(),
            path: path.clone(),
            channel: channel.clone(),
            id: reply.id.clone(),
            status,
            action,
            set_height,
        })?
    } else {
        html_reply::bind(&iframe, &channel, &reply.id, set_height, action)
    };
    iframe.set_src(&format!("{path}#bridge={channel}"));
    let _ = wrapper.append_with_node_1(&iframe);
    Some(Mounted {
        wrapper: wrapper.clone(),
        bindings,
    })
}

/// Everything a bridge registered; dropping it unregisters all of it.
pub(super) struct Bindings(Vec<Box<dyn std::any::Any>>);

/// An event listener, removed on drop.
pub(super) struct Listener {
    target: web_sys::EventTarget,
    name: &'static str,
    callback: Closure<dyn FnMut(web_sys::Event)>,
}

impl Listener {
    pub(super) fn new(
        target: &web_sys::EventTarget,
        name: &'static str,
        callback: impl FnMut(web_sys::Event) + 'static,
    ) -> Self {
        let callback = Closure::<dyn FnMut(web_sys::Event)>::new(callback);
        let _ = target.add_event_listener_with_callback(name, callback.as_ref().unchecked_ref());
        Self {
            target: target.clone(),
            name,
            callback,
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self
            .target
            .remove_event_listener_with_callback(self.name, self.callback.as_ref().unchecked_ref());
    }
}

/// A `MutationObserver` on the root's theme attributes, disconnected on drop.
pub(super) struct ThemeObserver {
    observer: Option<web_sys::MutationObserver>,
    _callback: Closure<dyn FnMut()>,
}

impl ThemeObserver {
    pub(super) fn new(root: &web_sys::Element, callback: impl FnMut() + 'static) -> Self {
        let callback = Closure::<dyn FnMut()>::new(callback);
        let observer = web_sys::MutationObserver::new(callback.as_ref().unchecked_ref()).ok();
        if let Some(observer) = &observer {
            let options = web_sys::MutationObserverInit::new();
            options.set_attributes(true);
            let filter = js_sys::Array::of3(
                &"data-theme".into(),
                &"data-color-theme".into(),
                &"style".into(),
            );
            options.set_attribute_filter(&filter);
            let _ = observer.observe_with_options(root, &options);
        }
        Self {
            observer,
            _callback: callback,
        }
    }
}

impl Drop for ThemeObserver {
    fn drop(&mut self) {
        if let Some(observer) = &self.observer {
            observer.disconnect();
        }
    }
}

/// The pending animation frame of a bridge; the bridges schedule one at a time.
#[derive(Clone, Default)]
pub(super) struct FrameQueue(Rc<RefCell<Option<Scheduled>>>);

/// A browser timer or animation frame ID and the callback it will run.
pub(super) type Scheduled = (i32, Closure<dyn FnMut()>);

impl FrameQueue {
    pub(super) fn schedule(&self, callback: impl FnOnce() + 'static) {
        let mut callback = Some(callback);
        let closure = Closure::<dyn FnMut()>::new(move || {
            if let Some(callback) = callback.take() {
                callback();
            }
        });
        if let Ok(id) = window().request_animation_frame(closure.as_ref().unchecked_ref()) {
            // The previous frame, if any, has already run.
            *self.0.borrow_mut() = Some((id, closure));
        }
    }

    pub(super) fn cancel(&self) {
        let pending = self.0.borrow_mut().take();
        if let Some((id, _)) = pending {
            let _ = window().cancel_animation_frame(id);
        }
    }
}

/// Cancels the queue's pending frame on drop.
pub(super) struct FrameQueueGuard(pub(super) FrameQueue);

impl Drop for FrameQueueGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// `light` or `dark`, from the page's theme setting and, for `system`, the
/// browser's color scheme.
pub(super) fn theme_mode(system: Option<&web_sys::MediaQueryList>) -> &'static str {
    let theme = document()
        .document_element()
        .and_then(|root| root.get_attribute("data-theme"));
    match theme.as_deref() {
        Some("system") if system.is_some_and(web_sys::MediaQueryList::matches) => "dark",
        Some("dark") => "dark",
        _ => "light",
    }
}

/// `matchMedia('(prefers-color-scheme: dark)')`.
pub(super) fn dark_scheme() -> Option<web_sys::MediaQueryList> {
    window()
        .match_media("(prefers-color-scheme: dark)")
        .ok()
        .flatten()
}

/// A link or draft request counts only while the person is interacting
/// with this frame: it has focus and the page has transient activation.
pub(super) fn interacting(iframe: &web_sys::HtmlIFrameElement) -> bool {
    let focused = document()
        .active_element()
        .is_some_and(|element| JsValue::from(element) == JsValue::from(iframe));
    let active = js_sys::Reflect::get(&window().navigator(), &"userActivation".into())
        .ok()
        .filter(|activation| !activation.is_undefined() && !activation.is_null())
        .and_then(|activation| js_sys::Reflect::get(&activation, &"isActive".into()).ok())
        .is_some_and(|active| active.is_truthy());
    focused && active
}

/// Whether `event` came from `iframe`'s own window with the opaque origin.
pub(super) fn from_frame(
    event: &web_sys::MessageEvent,
    iframe: &web_sys::HtmlIFrameElement,
) -> bool {
    let Some(frame) = iframe.content_window() else {
        return false;
    };
    event
        .source()
        .is_some_and(|source| JsValue::from(source) == JsValue::from(frame))
}

/// Open a link from a frame in a new tab without an opener or referrer.
pub(super) fn open_link(href: &str) {
    let _ = window().open_with_url_and_target_and_features(href, "_blank", "noopener,noreferrer");
}

/// `performance.now()`.
pub(super) fn now() -> f64 {
    window()
        .performance()
        .map_or(0.0, |performance| performance.now())
}

/// The trimmed computed value of each CSS custom property in `tokens`.
pub(super) fn computed_tokens(
    iframe: &web_sys::HtmlIFrameElement,
    tokens: &[(&str, &str)],
) -> Vec<(String, String)> {
    let styles = window().get_computed_style(iframe).ok().flatten();
    tokens
        .iter()
        .map(|(name, token)| {
            let value = styles
                .as_ref()
                .and_then(|styles| styles.get_property_value(token).ok())
                .unwrap_or_default();
            ((*name).to_owned(), data::js_trim(&value).to_owned())
        })
        .collect()
}

/// Set `key` on a JavaScript object.
pub(super) fn set(object: &js_sys::Object, key: &str, value: impl Into<JsValue>) {
    let _ = js_sys::Reflect::set(object, &key.into(), &value.into());
}
