//! Agents' tabs in the Browser panel. An agent without a sign-in to do opens
//! pages here; the owner watches each one and can click or type to help.

use super::live::{key_modifiers, virtual_key_code};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::{cell::Cell, rc::Rc, time::Duration};
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{KeyboardEvent, MessageEvent, MouseEvent, WebSocket, WheelEvent};

const POLL: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AgentTab {
    pub agent: String,
    pub name: String,
    pub url: String,
    pub title: String,
}

impl AgentTab {
    fn page(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.trim().to_owned();
        }
        web_sys::Url::new(&self.url)
            .ok()
            .map(|url| url.host())
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| "New Tab".to_owned())
    }
}

fn parse(list: &Value) -> Vec<AgentTab> {
    let text = |item: &Value, name: &str| item[name].as_str().unwrap_or_default().to_owned();
    list["browsers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| AgentTab {
            agent: text(item, "agent"),
            name: text(item, "name"),
            url: text(item, "url"),
            title: text(item, "title"),
        })
        .filter(|tab| !tab.agent.is_empty())
        .collect()
}

/// The agents' open Browser panel tabs, refreshed while the panel is open.
/// Watching stops when the agent's browser closes.
pub(super) fn poll(
    api: StoredValue<String>,
    watching: RwSignal<Option<String>>,
) -> RwSignal<Vec<AgentTab>> {
    let list = RwSignal::new(Vec::<AgentTab>::new());
    let refresh = move || {
        let path = format!("{}/agents", api.get_value());
        leptos::task::spawn_local(async move {
            let Ok(reply) = crate::api::read::<Value>(&path).await else {
                return;
            };
            let tabs = parse(&reply);
            if let Some(agent) = watching.try_get_untracked().flatten() {
                if !tabs.iter().any(|tab| tab.agent == agent) {
                    let _ = watching.try_set(None);
                }
            }
            let _ = list.try_set(tabs);
        });
    };
    refresh();
    let timer = set_interval_with_handle(
        move || {
            if !document().hidden() {
                refresh();
            }
        },
        POLL,
    )
    .ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });
    list
}

pub(super) fn tabs(
    list: RwSignal<Vec<AgentTab>>,
    watching: RwSignal<Option<String>>,
    icon: String,
) -> impl IntoView {
    view! {
        <For
            each=move || list.get()
            key=|tab| (tab.agent.clone(), tab.name.clone(), tab.page())
            children=move |tab| {
                let agent = tab.agent.clone();
                let label = format!("{} · {}", tab.name, tab.page());
                let hint = format!("{} is browsing {}", tab.name, tab.url);
                let is_active = {
                    let agent = agent.clone();
                    move || watching.with(|watching| watching.as_deref() == Some(agent.as_str()))
                };
                let selected = is_active.clone();
                view! {
                    <div class="right-panel__browser-tab right-panel__browser-tab--agent" class:is-active=is_active>
                        <button
                            type="button"
                            role="tab"
                            class="right-panel__browser-tab-main"
                            aria-selected=move || selected().to_string()
                            title=hint
                            on:click=move |_| watching.set(Some(agent.clone()))
                        >
                            <span class="appearance-icon right-panel__browser-tab-icon" inner_html=icon.clone()></span>
                            <span class="right-panel__browser-tab-title">{label}</span>
                        </button>
                    </div>
                }
            }
        />
    }
}

/// The watched agent's page, or nothing while the owner uses their own tabs.
pub(super) fn stage(
    api: StoredValue<String>,
    list: RwSignal<Vec<AgentTab>>,
    watching: RwSignal<Option<String>>,
) -> impl IntoView {
    move || {
        watching.get().map(|agent| {
            let tab = Memo::new({
                let agent = agent.clone();
                move |_| list.with(|tabs| tabs.iter().find(|tab| tab.agent == agent).cloned())
            });
            viewer(&api.get_value(), agent, tab)
        })
    }
}

struct Socket {
    ws: WebSocket,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    size: Rc<Cell<(f64, f64)>>,
}

impl Socket {
    fn send(&self, message: &Value) {
        if self.ws.ready_state() == WebSocket::OPEN {
            let _ = self.ws.send_with_str(&message.to_string());
        }
    }
}

fn connect(
    api: &str,
    agent: &str,
    frame: RwSignal<Option<String>>,
    closed: RwSignal<bool>,
) -> Option<Socket> {
    let location = window().location();
    let path = format!("{api}/agents/{}/ws", js_sys::encode_uri_component(agent));
    let url = web_sys::Url::new_with_base(&path, &location.href().ok()?).ok()?;
    let secure = location.protocol().is_ok_and(|p| p == "https:");
    url.set_protocol(if secure { "wss:" } else { "ws:" });
    let ws = WebSocket::new(&url.href()).ok()?;
    let size = Rc::new(Cell::new((1280.0, 800.0)));
    let seen = Rc::clone(&size);
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let Some(message) = event
            .data()
            .as_string()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        else {
            return;
        };
        match message["type"].as_str() {
            Some("ready") => {
                if let (Some(w), Some(h)) = (message["width"].as_f64(), message["height"].as_f64())
                {
                    seen.set((w.max(1.0), h.max(1.0)));
                }
            }
            Some("frame") => {
                if let Some(data) = message["data"].as_str() {
                    let _ = frame.try_set(Some(format!("data:image/jpeg;base64,{data}")));
                }
            }
            Some("closed") => {
                let _ = closed.try_set(true);
            }
            _ => {}
        }
    });
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    Some(Socket {
        ws,
        _on_message: on_message,
        size,
    })
}

fn viewer(api: &str, agent: String, tab: Memo<Option<AgentTab>>) -> impl IntoView {
    let frame = RwSignal::new(None::<String>);
    let closed = RwSignal::new(false);
    let stage_ref = NodeRef::<leptos::html::Div>::new();
    let socket = StoredValue::new_local(connect(api, &agent, frame, closed));
    on_cleanup(move || {
        let _ = socket.try_with_value(|socket| {
            if let Some(socket) = socket {
                socket.ws.set_onmessage(None);
                let _ = socket.ws.close();
            }
        });
    });
    let send = move |message: Value| {
        socket.with_value(|socket| {
            if let Some(socket) = socket {
                socket.send(&message);
            }
        });
    };
    // The page is drawn with object-fit: contain; map back to its pixels.
    let point = move |ev: &MouseEvent| -> Option<(f64, f64)> {
        let rect = stage_ref.get_untracked()?.get_bounding_client_rect();
        let (vw, vh) = socket.with_value(|s| s.as_ref().map(|s| s.size.get()))?;
        let scale = (rect.width() / vw)
            .min(rect.height() / vh)
            .max(f64::MIN_POSITIVE);
        let left = rect.left() + (rect.width() - vw * scale) / 2.0;
        let top = rect.top() + (rect.height() - vh * scale) / 2.0;
        Some((
            ((f64::from(ev.client_x()) - left) / scale).clamp(0.0, vw),
            ((f64::from(ev.client_y()) - top) / scale).clamp(0.0, vh),
        ))
    };
    let mouse = move |kind: &'static str, ev: MouseEvent| {
        ev.prevent_default();
        if kind == "mousePressed" {
            if let Some(stage) = stage_ref.get_untracked() {
                let _ = stage.focus();
            }
        }
        let Some((x, y)) = point(&ev) else { return };
        let button = match ev.button() {
            2 => "right",
            1 => "middle",
            0 if kind != "mouseMoved" => "left",
            _ => "none",
        };
        send(
            json!({"type": "mouse", "kind": kind, "x": x, "y": y, "button": button,
            "buttons": ev.buttons(), "clickCount": 1,
            "modifiers": key_modifiers(ev.alt_key(), ev.ctrl_key(), ev.meta_key(), ev.shift_key())}),
        );
    };
    let wheel = move |ev: WheelEvent| {
        ev.prevent_default();
        let Some((x, y)) = point(&ev) else { return };
        send(
            json!({"type": "wheel", "x": x, "y": y, "deltaX": ev.delta_x(), "deltaY": ev.delta_y()}),
        );
    };
    let key = move |kind: &'static str, ev: KeyboardEvent| {
        let key = ev.key();
        if key == "Tab" || (ev.shift_key() && key == "Escape") {
            return;
        }
        ev.prevent_default();
        let plain = kind == "keyDown" && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key();
        let text = match key.as_str() {
            "Enter" if plain => "\r".to_owned(),
            _ if plain && key.chars().count() == 1 => key.clone(),
            _ => String::new(),
        };
        send(
            json!({"type": "key", "kind": kind, "key": key, "code": ev.code(), "text": text,
            "vk": virtual_key_code(&key),
            "modifiers": key_modifiers(ev.alt_key(), ev.ctrl_key(), ev.meta_key(), ev.shift_key())}),
        );
    };
    let name = move || tab.get().map(|tab| tab.name).unwrap_or_default();

    view! {
        <div class="right-panel__browser-bar">
            <input type="text" class="k-input" readonly aria-label="Agent page URL"
                prop:value=move || tab.get().map(|tab| tab.url).unwrap_or_default() />
        </div>
        <div class="right-panel__browser-opts">
            <span class="k-field__hint">{move || format!("{}'s browser · fresh profile without sign-ins", name())}</span>
        </div>
        <div class="k-stack right-panel__browser-stage">
            {move || closed.get().then(|| view! {
                <p class="right-panel__browser-notice" role="status">"This browser has closed."</p>
            })}
            <div
                class="right-panel__live-browser"
                node_ref=stage_ref
                tabindex="0"
                role="application"
                aria-label=move || format!("{}'s browser", name())
                hidden=move || closed.get()
                on:mousedown=move |ev| mouse("mousePressed", ev)
                on:mouseup=move |ev| mouse("mouseReleased", ev)
                on:mousemove=move |ev: MouseEvent| if ev.buttons() != 0 { mouse("mouseMoved", ev) }
                on:contextmenu=move |ev| ev.prevent_default()
                on:wheel=wheel
                on:keydown=move |ev| key("keyDown", ev)
                on:keyup=move |ev| key("keyUp", ev)
            >
                {move || match frame.get() {
                    Some(src) => view! {
                        <img class="right-panel__live-canvas" src=src alt="Agent's page" draggable="false" />
                    }.into_any(),
                    None => view! {
                        <div class="right-panel__live-loading" role="status"><span>"Loading the agent's page..."</span></div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_named_agent_browsers() -> Result<(), String> {
        let tabs = parse(&json!({"browsers": [
            {"agent": "a1", "name": "Designer", "url": "http://shop.test/", "title": "Shop"},
            {"agent": "", "name": "Nobody", "url": "", "title": ""}
        ]}));
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].page(), "Shop");
        Ok(())
    }
}
