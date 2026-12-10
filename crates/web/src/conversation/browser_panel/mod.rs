mod live;

use super::{
    panels::{computer_panel, ComputerStatus},
    *,
};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn is_ipv4_loopback(host: &str) -> bool {
    let mut parts = host.split('.');
    let (Some(a), Some(b), Some(c), Some(d), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    a.parse::<u8>() == Ok(127)
        && b.parse::<u8>().is_ok()
        && c.parse::<u8>().is_ok()
        && d.parse::<u8>().is_ok()
}

fn default_scheme_for_host_prefix(trimmed: &str) -> &'static str {
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
    let host = if authority.starts_with('[') {
        match authority.find(']') {
            Some(end) => {
                let rest = &authority[end + 1..];
                if rest.is_empty()
                    || rest.strip_prefix(':').is_some_and(|port| {
                        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                    })
                {
                    &authority[..=end]
                } else {
                    authority
                }
            }
            None => authority,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => authority,
        }
    };
    let lower = host.to_ascii_lowercase();
    let is_loopback = lower == "localhost"
        || lower
            .strip_suffix(".localhost")
            .is_some_and(|sub| !sub.is_empty())
        || lower == "0.0.0.0"
        || lower == "[::1]"
        || is_ipv4_loopback(&lower);
    if is_loopback {
        "http://"
    } else {
        "https://"
    }
}

fn with_default_scheme(trimmed: &str) -> String {
    if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("{}{trimmed}", default_scheme_for_host_prefix(trimmed))
    }
}

fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = with_default_scheme(trimmed);
    let url = web_sys::Url::new(&candidate).ok()?;
    if !matches!(url.protocol().as_str(), "http:" | "https:")
        || !url.username().is_empty()
        || !url.password().is_empty()
    {
        return None;
    }
    Some(url.href())
}

fn safe_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = web_sys::Url::new(trimmed).ok()?;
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

fn tab_display_title(tab: &TabItem) -> String {
    let title = tab.title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    if !tab.url.is_empty() {
        if let Ok(parsed) = web_sys::Url::new(&tab.url) {
            let host = parsed.host();
            if !host.is_empty() {
                return host;
            }
        }
        return tab.url.clone();
    }
    "New Tab".to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TabItem {
    pub key: u64,
    pub cdp_id: Option<String>,
    pub url: String,
    pub title: String,
    pub history: Vec<String>,
    pub history_idx: usize,
}

impl TabItem {
    pub(super) fn new(key: u64, url: String) -> Self {
        let history = if url.is_empty() {
            Vec::new()
        } else {
            vec![url.clone()]
        };
        Self {
            key,
            cdp_id: None,
            url,
            title: String::new(),
            history,
            history_idx: 0,
        }
    }

    pub(super) fn record_url(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        if self.history.is_empty() {
            self.history.push(url.to_owned());
            self.history_idx = 0;
        } else if self.history.get(self.history_idx).map(String::as_str) == Some(url) {
        } else if self.history_idx > 0
            && self.history.get(self.history_idx - 1).map(String::as_str) == Some(url)
        {
            self.history_idx -= 1;
        } else if self.history.get(self.history_idx + 1).map(String::as_str) == Some(url) {
            self.history_idx += 1;
        } else {
            self.history.truncate(self.history_idx + 1);
            self.history.push(url.to_owned());
            self.history_idx = self.history.len() - 1;
        }
    }
}

#[derive(Clone)]
pub(super) enum BrowserCmd {
    Navigate {
        key: u64,
        cdp_id: Option<String>,
        url: String,
    },
    NewTab {
        key: u64,
        url: String,
    },
    SelectTab {
        key: u64,
        cdp_id: Option<String>,
    },
    CloseTab {
        cdp_id: Option<String>,
        key: u64,
        new_client_key: Option<u64>,
    },
    Reload,
    Back,
    Forward,
}

#[derive(Clone, Copy)]
pub(super) struct BrowserTabs {
    chat: Chat,
    pub tabs: RwSignal<Vec<TabItem>>,
    pub active_key: RwSignal<u64>,
    next_key: StoredValue<u64>,
    pub address: RwSignal<String>,
    pub editing_address: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    live_mounted: RwSignal<bool>,
    cmd_queue: StoredValue<Rc<RefCell<Vec<BrowserCmd>>>, LocalStorage>,
    pub cmd_seq: RwSignal<u64>,
}

impl BrowserTabs {
    pub(super) fn new(chat: Chat) -> Self {
        let initial = chat
            .result
            .get_untracked()
            .filter(|target| target.view == results::Kind::Url);
        let initial_url = initial
            .as_ref()
            .map_or_else(String::new, |t| t.path.clone());
        let last_seq = StoredValue::new(chat.url_open_seq.get_untracked());

        let state = Self {
            chat,
            tabs: RwSignal::new(vec![TabItem::new(1, initial_url.clone())]),
            active_key: RwSignal::new(1),
            next_key: StoredValue::new(2),
            address: RwSignal::new(initial_url),
            editing_address: RwSignal::new(false),
            error: RwSignal::new(None),
            live_mounted: RwSignal::new(false),
            cmd_queue: StoredValue::new_local(Rc::new(RefCell::new(Vec::new()))),
            cmd_seq: RwSignal::new(0),
        };

        Effect::new(move |_| {
            let seq = chat.url_open_seq.get();
            if seq == last_seq.get_value() {
                return;
            }
            last_seq.set_value(seq);
            let Some(target) = chat
                .result
                .get_untracked()
                .filter(|target| target.view == results::Kind::Url)
            else {
                return;
            };
            state.open_from_chat(target.path);
        });

        state
    }

    pub(super) fn alloc_key(self) -> u64 {
        let mut next = 0_u64;
        self.next_key.update_value(|n| {
            next = *n;
            *n = n.wrapping_add(1);
        });
        next
    }

    fn set_live_mounted(self, mounted: bool) {
        self.live_mounted.set(mounted);
        self.cmd_queue.with_value(|q| q.borrow_mut().clear());
    }

    fn push_cmd(self, cmd: BrowserCmd) {
        if !self.live_mounted.get_untracked() {
            return;
        }
        self.cmd_queue.with_value(|q| q.borrow_mut().push(cmd));
        self.cmd_seq.update(|n| *n = n.wrapping_add(1));
    }

    fn take_commands(self) -> Vec<BrowserCmd> {
        self.cmd_queue
            .try_with_value(|q| std::mem::take(&mut *q.borrow_mut()))
            .unwrap_or_default()
    }

    fn active_tab_with<R>(self, f: impl FnOnce(&TabItem) -> R) -> Option<R> {
        let key = self.active_key.get();
        self.tabs
            .with(|tabs| tabs.iter().find(|t| t.key == key).map(f))
    }

    pub(super) fn active_url(self) -> String {
        self.active_tab_with(|t| t.url.clone()).unwrap_or_default()
    }

    pub(super) fn can_back(self) -> bool {
        self.active_tab_with(|t| t.history_idx > 0).unwrap_or(false)
    }

    pub(super) fn can_forward(self) -> bool {
        self.active_tab_with(|t| t.history_idx + 1 < t.history.len())
            .unwrap_or(false)
    }

    fn go_back(self) {
        let key = self.active_key.get_untracked();
        let mut moved = false;
        self.tabs.update(|tabs| {
            if let Some(tab) = tabs.iter_mut().find(|t| t.key == key) {
                if tab.history_idx > 0 {
                    tab.history_idx -= 1;
                    moved = true;
                }
            }
        });
        if moved {
            self.push_cmd(BrowserCmd::Back);
        }
    }

    fn go_forward(self) {
        let key = self.active_key.get_untracked();
        let mut moved = false;
        self.tabs.update(|tabs| {
            if let Some(tab) = tabs.iter_mut().find(|t| t.key == key) {
                if tab.history_idx + 1 < tab.history.len() {
                    tab.history_idx += 1;
                    moved = true;
                }
            }
        });
        if moved {
            self.push_cmd(BrowserCmd::Forward);
        }
    }

    pub(super) fn active_cdp_id_untracked(self) -> Option<String> {
        let key = self.active_key.get_untracked();
        self.tabs.with_untracked(|tabs| {
            tabs.iter()
                .find(|t| t.key == key)
                .and_then(|t| t.cdp_id.clone())
        })
    }

    pub(super) fn sync_address_from_active(self) {
        if self.editing_address.get_untracked() {
            return;
        }
        let key = self.active_key.get_untracked();
        let url = self
            .tabs
            .with_untracked(|tabs| tabs.iter().find(|t| t.key == key).map(|t| t.url.clone()))
            .unwrap_or_default();
        let _ = self.address.try_set(url);
    }

    fn sync_active_meta(self, url: Option<String>, title: Option<String>) {
        let key = self.active_key.get_untracked();
        let _ = self.tabs.try_update(|tabs| {
            if let Some(tab) = tabs.iter_mut().find(|t| t.key == key) {
                if let Some(u) = &url {
                    tab.url = u.clone();
                    tab.record_url(u);
                }
                if let Some(t) = title {
                    tab.title = t;
                }
            }
        });
        if let Some(u) = url {
            if !self.editing_address.get_untracked() {
                let _ = self.address.try_set(u);
            }
        }
    }

    fn sync_chat_url(self, url: &str, title: &str) {
        self.chat.tab.set("browser");
        if url.is_empty() {
            results::clear(self.chat);
        } else {
            let _ = results::open(
                self.chat,
                results::ResultTarget {
                    view: results::Kind::Url,
                    path: url.to_owned(),
                    name: title.to_owned(),
                    agent: None,
                },
            );
        }
    }

    fn open_from_chat(self, url: String) {
        self.error.set(None);
        self.chat.tab.set("browser");
        let single_blank = self
            .tabs
            .with_untracked(|tabs| tabs.len() == 1 && tabs[0].url.is_empty());
        if single_blank {
            let (key, cdp_id) = self
                .tabs
                .with_untracked(|tabs| (tabs[0].key, tabs[0].cdp_id.clone()));
            self.tabs.update(|tabs| {
                if let Some(first) = tabs.first_mut() {
                    first.url = url.clone();
                    first.title.clear();
                    first.record_url(&url);
                }
            });
            self.active_key.set(key);
            self.address.set(url.clone());
            self.push_cmd(BrowserCmd::Navigate { key, cdp_id, url });
            return;
        }
        let key = self.alloc_key();
        self.tabs.update(|tabs| {
            tabs.push(TabItem::new(key, url.clone()));
        });
        self.active_key.set(key);
        self.address.set(url.clone());
        self.push_cmd(BrowserCmd::NewTab { key, url });
    }

    fn add_blank_tab(self) {
        self.error.set(None);
        let key = self.alloc_key();
        self.tabs.update(|tabs| {
            tabs.push(TabItem::new(key, String::new()));
        });
        self.active_key.set(key);
        self.address.set(String::new());
        self.sync_chat_url("", "");
        self.push_cmd(BrowserCmd::NewTab {
            key,
            url: String::new(),
        });
    }

    fn select_tab(self, key: u64) {
        self.error.set(None);
        let Some((cdp_id, url, title)) = self.tabs.with_untracked(|tabs| {
            tabs.iter()
                .find(|t| t.key == key)
                .map(|t| (t.cdp_id.clone(), t.url.clone(), t.title.clone()))
        }) else {
            return;
        };
        self.active_key.set(key);
        self.address.set(url.clone());
        self.sync_chat_url(&url, &title);
        self.push_cmd(BrowserCmd::SelectTab { key, cdp_id });
    }

    fn close_tab(self, key: u64) {
        self.error.set(None);
        let len = self.tabs.with_untracked(Vec::len);
        if len <= 1 {
            let cdp_id = self
                .tabs
                .with_untracked(|tabs| tabs.first().and_then(|t| t.cdp_id.clone()));
            let new_key = self.alloc_key();
            self.tabs.update(|tabs| {
                if let Some(first) = tabs.first_mut() {
                    first.key = new_key;
                    first.url.clear();
                    first.title.clear();
                    first.history.clear();
                    first.history_idx = 0;
                }
            });
            self.active_key.set(new_key);
            self.address.set(String::new());
            self.sync_chat_url("", "");
            self.push_cmd(BrowserCmd::CloseTab {
                cdp_id,
                key,
                new_client_key: Some(new_key),
            });
            return;
        }

        let mut next_active: Option<(u64, String, String)> = None;
        let mut closed_cdp = None;
        let was_active = self.active_key.get_untracked() == key;
        self.tabs.update(|tabs| {
            let Some(idx) = tabs.iter().position(|t| t.key == key) else {
                return;
            };
            closed_cdp = tabs[idx].cdp_id.clone();
            tabs.remove(idx);
            if was_active && !tabs.is_empty() {
                let next = &tabs[idx.min(tabs.len() - 1)];
                next_active = Some((next.key, next.url.clone(), next.title.clone()));
            }
        });
        if let Some((next_key, url, title)) = next_active {
            self.active_key.set(next_key);
            self.address.set(url.clone());
            self.sync_chat_url(&url, &title);
        }
        self.push_cmd(BrowserCmd::CloseTab {
            cdp_id: closed_cdp,
            key,
            new_client_key: None,
        });
    }

    fn navigate_active(self, raw: String) {
        let Some(url) = normalize_url(&raw) else {
            self.error
                .set(Some("Enter a valid http:// or https:// URL.".to_owned()));
            return;
        };
        self.error.set(None);
        self.address.set(url.clone());
        let key = self.active_key.get_untracked();
        let mut cdp_id = None;
        let mut same = false;
        self.tabs.update(|tabs| {
            if let Some(tab) = tabs.iter_mut().find(|t| t.key == key) {
                same = tab.url == url;
                tab.url = url.clone();
                tab.record_url(&url);
                cdp_id = tab.cdp_id.clone();
            }
        });
        self.sync_chat_url(&url, "");
        if same {
            self.push_cmd(BrowserCmd::Reload);
        } else {
            self.push_cmd(BrowserCmd::Navigate { key, cdp_id, url });
        }
    }
}

pub(super) fn panel(
    chat: Chat,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let tabs = use_context::<BrowserTabs>().unwrap_or_else(|| BrowserTabs::new(chat));
    let url_input = NodeRef::<leptos::html::Input>::new();
    let icons = use_context::<Icons>().unwrap_or_default();

    view! {
        <div class="right-panel__body k-stack">
            <div class="right-panel__browser-tabs" role="tablist" aria-label="Browser tabs">
                <For
                    each=move || tabs.tabs.get()
                    key=|tab| tab.key
                    children=move |tab| {
                        let key = tab.key;
                        let title = tab_display_title(&tab);
                        let is_active = move || tabs.active_key.get() == key;
                        let label = move || {
                            tabs.tabs.with(|items| {
                                items
                                    .iter()
                                    .find(|t| t.key == key)
                                    .map_or_else(|| title.clone(), tab_display_title)
                            })
                        };
                        let close_icon = icons.close.clone();
                        let globe_icon = icons.globe.clone();
                        view! {
                            <div class="right-panel__browser-tab" class:is-active=is_active>
                                <button
                                    type="button"
                                    role="tab"
                                    class="right-panel__browser-tab-main"
                                    aria-selected=move || is_active().to_string()
                                    title=label.clone()
                                    on:click=move |_| tabs.select_tab(key)
                                    on:auxclick=move |ev: web_sys::MouseEvent| {
                                        if ev.button() == 1 {
                                            ev.prevent_default();
                                            tabs.close_tab(key);
                                        }
                                    }
                                >
                                    <span class="appearance-icon right-panel__browser-tab-icon" inner_html=globe_icon></span>
                                    <span class="right-panel__browser-tab-title">{label.clone()}</span>
                                </button>
                                <button
                                    type="button"
                                    class="right-panel__browser-tab-close"
                                    aria-label=move || format!("Close {}", label())
                                    title="Close tab"
                                    on:click=move |ev: web_sys::MouseEvent| {
                                        ev.stop_propagation();
                                        tabs.close_tab(key);
                                    }
                                >
                                    <span class="appearance-icon" inner_html=close_icon></span>
                                </button>
                            </div>
                        }
                    }
                />
                <button
                    type="button"
                    class="right-panel__browser-tab-add"
                    aria-label="New tab"
                    title="New tab"
                    on:click=move |_| {
                        tabs.add_blank_tab();
                        if let Some(input) = url_input.get_untracked() {
                            let _ = input.focus();
                        }
                    }
                >
                    "+"
                </button>
            </div>
            <form class="right-panel__browser-bar" on:submit=move |event| {
                event.prevent_default();
                tabs.editing_address.set(false);
                tabs.navigate_active(tabs.address.get_untracked());
            }>
                {move || (!tabs.active_url().is_empty()).then(|| view! {
                    <button type="button" class="k-icon-btn" aria-label="Back" title="Back"
                        disabled=move || !tabs.can_back()
                        on:click=move |_| tabs.go_back()>"←"</button>
                    <button type="button" class="k-icon-btn" aria-label="Forward" title="Forward"
                        disabled=move || !tabs.can_forward()
                        on:click=move |_| tabs.go_forward()>"→"</button>
                })}
                <span class="sr-only right-panel__path">{move || tabs.active_url()}</span>
                <input
                    type="text"
                    inputmode="url"
                    class="k-input"
                    node_ref=url_input
                    placeholder="https://example.com"
                    aria-label="Browser URL"
                    prop:value=tabs.address
                    on:focus=move |_| tabs.editing_address.set(true)
                    on:blur=move |_| tabs.editing_address.set(false)
                    on:input=move |event| {
                        tabs.error.set(None);
                        tabs.address.set(event_target_value(&event));
                    }
                />
                <button type="submit" class="k-btn k-btn--sm k-btn--primary right-panel__browser-go">"Go"</button>
                {move || (!tabs.active_url().is_empty()).then(|| {
                    let external_icon = icons.external.clone();
                    let valid_href = move || safe_external_url(&tabs.active_url());
                    view! {
                        <button type="button" class="k-icon-btn" aria-label="Reload" title="Reload"
                            on:click=move |_| tabs.push_cmd(BrowserCmd::Reload)>"↻"</button>
                        <a class="k-icon-btn" aria-label="Open in external browser" title="Open in external browser"
                            href=move || valid_href().unwrap_or_else(|| "#".to_owned())
                            aria-disabled=move || valid_href().is_none().then_some("true")
                            tabindex=move || valid_href().is_none().then_some("-1")
                            target="_blank" rel="noopener noreferrer"
                            on:click=move |ev: web_sys::MouseEvent| {
                                if valid_href().is_none() {
                                    ev.prevent_default();
                                }
                            }>
                            <span class="appearance-icon" inner_html=external_icon></span>
                        </a>
                    }
                })}
            </form>
            {move || tabs.error.get().map(|msg| view! { <p class="right-panel__browser-notice" role="alert">{msg}</p> })}
            {live::viewport(chat, tabs, computer, status)}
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
    let agent = available_computer(computer, status);
    let opened = RwSignal::new(None::<Result<(), String>>);
    let comp_url = StoredValue::new(target.path);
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

    view! {
        <div class="right-panel__body k-stack">
            <div class="right-panel__preview-head">
                {files::back(chat, "Back to files")}
                <span class="right-panel__path">{title}</span>
            </div>
            <div class="k-stack">
                {move || match (agent.get(), opened.get()) {
                    (None, _) if computer.get().is_some() && status.with(Option::is_none) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (None, _) => {
                        let settings_href = crate::settings::section_url("/settings/computer", &crate::router::current());
                        view! {
                            <div class="k-empty">
                                <div class="k-empty__title">"Computer unavailable"</div>
                                <p class="k-empty__text">"Agent computer isn't set up on this host yet."</p>
                                <a class="k-btn k-btn--sm k-btn--secondary" href=settings_href>"Open Computer settings"</a>
                            </div>
                        }.into_any()
                    }
                    (Some(_), None) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (Some(_), Some(Err(message))) => view! { <p role="status">{message}</p> }.into_any(),
                    (Some(agent), Some(Ok(()))) => computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, Some(comp_url.get_value())).into_any(),
                }}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts_default_to_http_and_external_hosts_default_to_https() {
        assert_eq!(
            with_default_scheme("localhost:3000"),
            "http://localhost:3000"
        );
        assert_eq!(
            with_default_scheme("localhost:3000/api/health"),
            "http://localhost:3000/api/health"
        );
        assert_eq!(
            with_default_scheme("LOCALHOST:5173?tab=1"),
            "http://LOCALHOST:5173?tab=1"
        );
        assert_eq!(
            with_default_scheme("app.localhost:5173"),
            "http://app.localhost:5173"
        );
        assert_eq!(
            with_default_scheme("127.0.0.1:8000"),
            "http://127.0.0.1:8000"
        );
        assert_eq!(with_default_scheme("[::1]:8080"), "http://[::1]:8080");
        assert_eq!(with_default_scheme("0.0.0.0:4000"), "http://0.0.0.0:4000");

        assert_eq!(with_default_scheme("example.com"), "https://example.com");
        assert_eq!(
            with_default_scheme("127.example.com"),
            "https://127.example.com"
        );
        assert_eq!(
            with_default_scheme("https://localhost:3000"),
            "https://localhost:3000"
        );
    }
}
