mod delegations;
mod run;

use super::*;
use serde_json::json;

pub(super) use rich_blocks::{component_data, ComponentReply};
pub use rich_blocks::form_reply;

fn rich_reply(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let html = Memo::new(move |_| row.with(|turn| turn.html.clone()));
    let apps = Memo::new(move |_| row.with(|turn| turn.apps.clone()));
    let components = Memo::new(move |_| row.with(|turn| turn.components.clone()));
    view! {
        <For each=move || html.get().into_iter().take(4) key=|reply| reply.id.clone()
            children=move |reply| frames::rich_frame(chat, reply, false) />
        <For each=move || apps.get().into_iter().take(4) key=|reply| reply.id.clone()
            children=move |reply| frames::rich_frame(chat, reply, true) />
        {move || components.get().into_iter().map(|value| cards::component(chat, value)).collect_view()}
    }
}

pub fn exchanges(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    delegations::exchanges(chat, row)
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct ComputerStatus {
    pub(super) available: bool,
    enabled: bool,
    state: String,
    #[serde(default)]
    control: Control,
    #[serde(default)]
    revision: u64,
    #[serde(rename = "stopsInMs")]
    stops_in_ms: Option<u64>,
    #[serde(default)]
    requests: Vec<ComputerWait>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(super) struct ComputerWait {
    turn: String,
    call_id: String,
    reason: String,
    secret_entry: Option<String>,
    secret_origin: Option<String>,
}

impl ComputerWait {
    fn label(&self, name: &str, viewer: bool) -> String {
        if self.secret_entry.is_some() {
            format!(
                "{name} needs a secure value for {}",
                self.secret_origin.as_deref().unwrap_or_default()
            )
        } else {
            let reason = if !self.reason.is_empty() {
                &self.reason
            } else if viewer {
                "Computer access is waiting for you."
            } else {
                "The user is controlling this computer."
            };
            format!("{name} needs you to take over: {reason}")
        }
    }
}
#[derive(Clone, PartialEq, Deserialize, Default)]
struct Control {
    mode: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputerCommand {
    id: String,
    revision: u64,
    operation: String,
    turn: Option<String>,
}

fn valid_computer_command(raw: &str) -> bool {
    serde_json::from_str::<ComputerCommand>(raw).is_ok_and(|command| {
        protocol::id(&command.id)
            && command.revision <= 9_007_199_254_740_991
            && match command.operation.as_str() {
                "take" | "hand-back" => command.turn.is_none(),
                "dismiss" => command.turn.as_deref().is_some_and(protocol::id),
                _ => false,
            }
    })
}

#[derive(Clone, Copy)]
struct ComputerControl {
    path: StoredValue<String>,
    key: StoredValue<String>,
    pending: RwSignal<Option<String>>,
    status: RwSignal<Option<ComputerStatus>>,
    error: RwSignal<String>,
    busy: RwSignal<bool>,
}

impl ComputerControl {
    fn new(agent: &str) -> Self {
        let key = format!("minarbot-computer-control:{agent}");
        let control = Self {
            path: StoredValue::new(format!("/api/agents/{agent}/computer")),
            pending: RwSignal::new(saved(&key)),
            key: StoredValue::new(key),
            status: RwSignal::new(None),
            error: RwSignal::new(String::new()),
            busy: RwSignal::new(false),
        };
        let reading = RwSignal::new(false);
        let failed = RwSignal::new(false);
        let refresh = move || control.refresh(reading, failed);
        refresh();
        crate::connection_ui::poll_with_backoff(
            1000,
            move || (!reading.get_untracked()).then(|| failed.get_untracked()),
            refresh,
        );
        control
    }

    fn locked(self) -> bool {
        self.busy.get() || self.pending.with(Option::is_some) || self.status.with(Option::is_none)
    }

    fn user(self) -> bool {
        self.status.with(|status| {
            status
                .as_ref()
                .is_some_and(|value| value.control.mode == "user")
        })
    }

    fn refresh(self, reading: RwSignal<bool>, failed: RwSignal<bool>) {
        reading.set(true);
        let path = self.path.get_value();
        let previous = self.status.get_untracked();
        leptos::task::spawn_local(async move {
            let result = get::<ComputerStatus>(&path).await;
            reading.try_set(false);
            failed.try_set(result.is_err());
            {
                if self.status.is_disposed() {
                    return;
                }
                if !self.busy.get_untracked() && self.status.get_untracked() == previous {
                    match result {
                        Ok(next) => {
                            if previous.as_ref().is_none_or(|previous| {
                                next.control.revision >= previous.control.revision
                                    && previous != &next
                            }) {
                                self.status.set(Some(next));
                            }
                        }
                        Err(reason) => self.error.set(reason.message),
                    }
                }
            }
        });
    }

    fn reload(self) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        let endpoint = self.path.get_value();
        let key = self.key.get_value();
        leptos::task::spawn_local(async move {
            match get::<ComputerStatus>(&endpoint).await {
                Ok(value) if remove(&key) => {
                    self.status.try_set(Some(value));
                    self.pending.try_set(None);
                    self.error.try_set(String::new());
                }
                Ok(_) => {
                    self.error
                        .try_set("Computer recovery data could not be cleared.".into());
                }
                Err(reason) => {
                    self.error.try_set(reason.message);
                }
            }
            self.busy.try_set(false);
        });
    }

    fn submit(self, operation: Option<(&str, Option<&str>)>) {
        if self.busy.get_untracked() {
            return;
        }
        let key = self.key.get_value();
        let raw = match (operation, self.pending.get_untracked()) {
            (None, Some(raw)) if valid_computer_command(&raw) => raw,
            (Some((operation, turn)), None) => {
                let Some(revision) = self
                    .status
                    .with_untracked(|s| s.as_ref().map(|s| s.control.revision))
                else {
                    return;
                };
                let Some(id) = uuid() else {
                    return;
                };
                let mut value = json!({"id":id, "revision":revision, "operation":operation});
                if let Some(turn) = turn.filter(|turn| protocol::id(turn)) {
                    value["turn"] = json!(turn);
                }
                let raw = value.to_string();
                if !valid_computer_command(&raw) {
                    return;
                }
                raw
            }
            _ => return,
        };
        if !save(&key, &raw) {
            self.error
                .set("Computer request could not be saved.".into());
            return;
        }
        self.pending.set(Some(raw.clone()));
        self.busy.set(true);
        self.error.set(String::new());
        let endpoint = format!("{}/control", self.path.get_value());
        leptos::task::spawn_local(async move {
            match post::<ComputerStatus>(&endpoint, &raw).await {
                Ok(value) => {
                    self.status.try_set(Some(value));
                    if remove(&key) {
                        self.pending.try_set(None);
                    } else {
                        self.error.try_set(
                            "Computer control changed. Recovery data could not be cleared.".into(),
                        );
                    }
                }
                Err(reason) => {
                    self.error.try_set(reason.message);
                }
            }
            self.busy.try_set(false);
        });
    }
}

pub(super) fn computer_panel(
    agent: String,
    name: String,
    popout: bool,
    url: Option<String>,
) -> impl IntoView {
    computer_panel_inner(agent, name, popout, url, None)
}

pub(super) fn computer_panel_modal(
    agent: String,
    name: String,
    url: Option<String>,
    on_close: Callback<()>,
) -> impl IntoView {
    computer_panel_inner(agent, name, true, url, Some(on_close))
}

fn computer_panel_inner(
    agent: String,
    name: String,
    popout: bool,
    url: Option<String>,
    on_close: Option<Callback<()>>,
) -> impl IntoView {
    let controls = ComputerControl::new(&agent);
    let ComputerControl {
        path,
        pending,
        status,
        error,
        busy,
        ..
    } = controls;
    let settings_key = StoredValue::new(format!("minarbot-computer:{agent}"));
    let settings_pending = RwSignal::new(saved(&settings_key.get_value()));
    let clipboard = RwSignal::new(String::new());
    let connection = RwSignal::new(String::new());
    let screen = NodeRef::<leptos::html::Div>::new();
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let stop_dialog = NodeRef::<leptos::html::Dialog>::new();
    let recover_dialog = NodeRef::<leptos::html::Dialog>::new();
    let hand_back = NodeRef::<leptos::html::Button>::new();
    let settings_dialog = NodeRef::<leptos::html::Dialog>::new();
    let reconnect = RwSignal::new(0_u32);
    let visible = RwSignal::new(!document().hidden());
    let locked = move || controls.locked() || settings_pending.with(Option::is_some);
    let listener = window_event_listener(leptos::ev::visibilitychange, move |_| {
        visible.set(!document().hidden())
    });
    on_cleanup(move || listener.remove());

    let user = move || controls.user();
    let running = move || {
        status.with(|status| {
            status
                .as_ref()
                .is_some_and(|s| matches!(s.state.as_str(), "running" | "idle"))
        })
    };
    let waits = Memo::new(move |_| {
        if running() {
            status.with(|value| {
                value
                    .as_ref()
                    .map_or_else(Vec::new, |value| value.requests.clone())
            })
        } else {
            Vec::new()
        }
    });
    let popup = (!popout)
        .then(use_context::<computer_popup::ComputerPopup>)
        .flatten();
    let pop_agent = StoredValue::new(agent.clone());
    let pop_name = StoredValue::new(name.clone());
    let pop_url = StoredValue::new(url.clone());
    let popped_out = move || {
        popup.is_some_and(|p| pop_agent.with_value(|id| p.is_open_for(id)))
    };
    if let Some(popup) = popup {
        let last_closed = StoredValue::new(popup.closed_seq.get_untracked());
        Effect::new(move |_| {
            let seq = popup.closed_seq.get();
            if seq != last_closed.get_value() {
                last_closed.set_value(seq);
                if !controls.locked() {
                    controls.reload();
                }
            }
        });
    }
    let request_agent = StoredValue::new(agent.clone());
    let visible_mount = Memo::new(move |_| {
        (
            running(),
            visible.get(),
            !popped_out(),
            locked(),
            user(),
            status.with(|s| s.as_ref().map_or(0, |s| s.control.revision)),
        )
    });
    vnc::mount_screen(screen, move |node| {
        reconnect.track();
        clipboard.set(String::new());
        connection.set(String::new());
        let (running, visible, inline_active, locked, user, revision) = visible_mount.get();
        if !running || !visible || !inline_active || locked {
            return None;
        }
        vnc::VncScreen::mount(
            node,
            agent.clone(),
            revision,
            user,
            move |update| match update {
                vnc::Update::Clipboard(text) => clipboard.set(text),
                vnc::Update::Status(text) => connection.set(text.into()),
            },
        )
    });
    let control = move |operation: Option<&str>| {
        controls.submit(operation.map(|operation| (operation, None)))
    };
    let command = move |operation: &str, retry: bool| {
        if controls.locked() || !retry && settings_pending.with_untracked(Option::is_some) {
            return;
        }
        let path = path.get_value();
        let endpoint = format!("{path}/{operation}");
        let settings_key = settings_key.get_value();
        let mut enable = None;
        if operation == "start" {
            if let Some(raw) = settings_pending.get_untracked() {
                let valid = serde_json::from_str::<Value>(&raw).ok().filter(|value| {
                    value.as_object().is_some_and(|object| {
                        object.len() == 3
                            && value["enabled"] == true
                            && value["id"].as_str().is_some_and(protocol::id)
                            && value["revision"]
                                .as_u64()
                                .is_some_and(|revision| revision <= 9_007_199_254_740_991)
                    })
                });
                if valid.is_none() {
                    error.set(
                        "Saved computer request is invalid. Load latest status before continuing."
                            .into(),
                    );
                    return;
                }
                enable = Some(raw);
            } else if let Some(revision) = status.with_untracked(|status| {
                status
                    .as_ref()
                    .filter(|status| !status.enabled)
                    .map(|status| status.revision)
            }) {
                let Some(id) = uuid() else {
                    return;
                };
                let raw = json!({"id":id,"revision":revision,"enabled":true}).to_string();
                if !save(&settings_key, &raw) {
                    error.set("Browser could not save recovery data. Check site storage.".into());
                    return;
                }
                settings_pending.set(Some(raw.clone()));
                enable = Some(raw);
            }
        }
        error.set(String::new());
        busy.set(true);
        leptos::task::spawn_local(async move {
            if let Some(raw) = enable {
                match post::<ComputerStatus>(&path, &raw).await {
                    Ok(value) if remove(&settings_key) => {
                        let enabled = value.enabled;
                        status.try_set(Some(value));
                        settings_pending.try_set(None);
                        if !enabled || busy.is_disposed() {
                            busy.try_set(false);
                            return;
                        }
                    }
                    Ok(_) => {
                        error.try_set(
                            "Computer change confirmed. Recovery data could not be cleared.".into(),
                        );
                        busy.try_set(false);
                        return;
                    }
                    Err(reason) => {
                        error.try_set(reason.message);
                        busy.try_set(false);
                        return;
                    }
                }
            }
            let result = post::<ComputerStatus>(&endpoint, "{}").await;
            match result {
                Ok(value) => {
                    status.try_set(Some(value));
                }
                Err(reason) => {
                    error.try_set(reason.message);
                }
            }
            busy.try_set(false);
        });
    };
    let paste = move || {
        if !running() || !user() || locked() {
            return;
        }
        let revision = status.with_untracked(|s| s.as_ref().map(|s| s.control.revision));
        leptos::task::spawn_local(async move {
            let result = crate::clipboard::read_text().await;
            if busy.is_disposed()
                || locked()
                || !running()
                || !user()
                || status.with_untracked(|s| s.as_ref().map(|s| s.control.revision)) != revision
            {
                return;
            }
            let Ok(text) = result else {
                error.set("Clipboard could not be read.".into());
                return;
            };
            if text.encode_utf16().count() > 4000 {
                error.set("Clipboard text exceeds 4000 characters.".into());
                return;
            }
            if text.is_empty() {
                return;
            }
            let body =
                json!({"revision": revision, "name": "computer_type", "args": {"text": text}});
            if let Err(reason) =
                post::<Value>(&format!("{}/input", path.get_value()), &body.to_string()).await
            {
                error.try_set(reason.message);
            }
        });
    };
    let icons = use_context::<Icons>().unwrap_or_default();
    let title = format!("{name}'s computer");
    let name = StoredValue::new(name);
    let title_attr = title.clone();
    let menu = NodeRef::<leptos::html::Details>::new();
    let close_menu = move || {
        if let Some(menu) = menu.get_untracked() {
            menu.set_open(false);
        }
    };
    view! {
        <section class="computer-viewer bs-root" aria-label="Computer">
            {on_close.map(|close_cb| {
                let heading = title.clone();
                let close_icon = icons.close.clone();
                view! {
                    <div class="computer-viewer__popup-bar" hidden=running>
                        <h2 class="computer-viewer__title">{heading}</h2>
                        <button type="button" class="k-icon-btn" aria-label="Close popup" title="Close popup"
                            on:click=move |_| close_cb.run(())>
                            <span class="appearance-icon" inner_html=close_icon></span>
                        </button>
                    </div>
                }
            })}
            {url.map(|url| {
                let target = url.clone();
                view! { <div class="k-row-actions"><span class="right-panel__path">{url}</span>
                    <button class="k-btn k-btn--sm k-btn--secondary" type="button" disabled=move || !running() || !user() || locked() on:click=move |_| {
                        let revision = status.with_untracked(|status| status.as_ref().map(|status| status.control.revision));
                        let endpoint = format!("{}/input", path.get_value());
                        let raw = json!({"revision":revision,"name":"computer_open_url","args":{"url":target}}).to_string();
                        leptos::task::spawn_local(async move { if let Err(reason) = post::<Value>(&endpoint, &raw).await { error.try_set(reason.message); } });
                    }>"Open URL"</button>
                </div> }
            })}
            <header class="computer-viewer__toolbar" hidden=move || !running()>
                <div class="computer-viewer__identity">
                    <div class="computer-viewer__heading">
                        <h2 class="computer-viewer__title" title=title_attr>{title}</h2>
                        <span class="k-badge is-success"><span class="computer-viewer__status-dot is-live" aria-hidden="true"></span>"Live"</span>
                    </div>
                    <div class="computer-viewer__meta"><span class="computer-viewer__owner">
                        {move || if user() { "You're in control" } else { "Agent in control" }}
                    </span>{move || status.with(|status| status.as_ref().and_then(|status| status.stops_in_ms).map(|ms| view! {
                        <span class="computer-viewer__since">{format!("Stops in {} min", ms.div_ceil(60000).max(1))}</span>
                    }))}</div>
                </div>
                <div class="computer-viewer__actions">
                    <button type="button" class="k-icon-btn" aria-label="Pop out" title="Pop out" hidden=popout on:click=move |_| {
                        if let Some(popup) = popup {
                            popup.open(pop_agent.get_value(), pop_name.get_value(), pop_url.get_value());
                        }
                    }><span class="appearance-icon" inner_html=icons.external></span></button>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked hidden=move || !user() on:click=move |_| paste()>"Paste clipboard"</button>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || !user() || clipboard.with(String::is_empty)
                        on:click=move |_| {
                            let text = clipboard.get_untracked();
                            leptos::task::spawn_local(async move { if crate::clipboard::copy_text(&text).await.is_err() { error.try_set("Clipboard could not be written.".into()); } });
                        }>"Copy clipboard"</button>
                    <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=locked hidden=user
                        on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { let _ = dialog.show_modal(); } }>"Take control"</button>
                    <button type="button" class="k-btn k-btn--sm k-btn--primary" node_ref=hand_back disabled=locked hidden=move || !user()
                        aria-label="Hand back to agent" on:click=move |_| control(Some("hand-back"))>"Hand back"</button>
                    <details node_ref=menu class="chat-pilot-menu computer-actions" on:keydown=move |event| { if event.key() == "Escape" { close_menu(); event.stop_propagation(); } }>
                        <summary class="k-icon-btn" aria-label="More computer actions" title="More computer actions"><span class="appearance-icon" inner_html=icons.more></span></summary>
                        <div class="k-pop k-menu task-actions">
                            <button type="button" class="k-menu__item" disabled=locked on:click=move |_| { close_menu(); reconnect.update(|count| *count = count.wrapping_add(1)); }>"Reconnect"</button>
                            <button type="button" class="k-menu__item is-danger" disabled=locked
                                on:click=move |_| { close_menu(); if let Some(dialog) = stop_dialog.get_untracked() { let _ = dialog.show_modal(); } }>"Stop computer"</button>
                        </div>
                    </details>
                    {on_close.map(|close_cb| {
                        let close_icon = icons.close.clone();
                        view! {
                            <button type="button" class="k-icon-btn" aria-label="Close popup" title="Close popup"
                                on:click=move |_| close_cb.run(())>
                                <span class="appearance-icon" inner_html=close_icon></span>
                            </button>
                        }
                    })}
                </div>
            </header>
            <Show when=move || !waits.with(Vec::is_empty)>
                <div class="computer-viewer__requests">
                    <For each=move || waits.get() key=|wait| (wait.turn.clone(), wait.call_id.clone()) children=move |wait| {
                        let turn = wait.turn.clone();
                        let label = name.with_value(|name| wait.label(name, true));
                        view! { <div class="computer-viewer__request"><span>{label}</span>
                            {wait.secret_entry.is_some().then(|| secure_request(request_agent.get_value(), wait, controls))}
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost" hidden=user disabled=locked
                                on:click=move |_| controls.submit(Some(("dismiss", Some(&turn))))>"Dismiss"</button>
                        </div> }
                    }/>
                </div>
            </Show>
            <p class="computer-viewer__idle-control" hidden=move || running() || !user()>"You still hold control. "
                <button class="k-btn k-btn--sm k-btn--ghost" type="button" disabled=locked on:click=move |_| control(Some("hand-back"))>"Hand back"</button>
            </p>
            <div class="computer-viewer__screen" role=move || running().then_some("application") aria-label=move || running().then_some("Agent computer. Shift+Escape returns to controls.")
                class:is-controlled=user on:keydown:capture=move |event| {
                if user() && event.shift_key() && event.key() == "Escape" {
                    event.prevent_default(); event.stop_propagation();
                    if let Some(button) = hand_back.get_untracked() { let _ = button.focus(); }
                }
                if user() && (event.ctrl_key() || event.meta_key()) && event.key().eq_ignore_ascii_case("v") {
                    event.prevent_default(); event.stop_propagation(); paste();
                }
            }><div class="computer-viewer__canvas" node_ref=screen aria-label="Agent computer screen" hidden=move || !running()></div>
                <div class="computer-viewer__empty" role="status" aria-live="polite"
                    hidden=move || running() && visible.get() && connection.with(|state| state == "Live")>
                    {move || {
                        let starting = status.with(|value| value.as_ref().is_some_and(|value| value.state == "starting"));
                        let unavailable = !running()
                            && !starting
                            && status.with(|value| value.as_ref().is_some_and(|value| !value.available));
                        let screen_error = connection.with(|state| !state.is_empty() && !matches!(state.as_str(), "Live" | "Connecting to computer…"));
                        let connecting = visible.get() && running() && !screen_error;
                        let message = if !visible.get() { Some("Viewer paused while window is hidden.".to_owned()) }
                            else if screen_error && running() { Some(connection.get()) }
                            else if starting { Some("Starting computer...".into()) }
                            else if connecting { Some("Connecting to computer...".into()) }
                            else if status.with(Option::is_none) { Some("Loading computer status...".into()) }
                            else if unavailable { Some("Agent computer isn't set up on this host yet.".into()) }
                            else { None };
                        view! {
                            {if starting || connecting { view! { <span class="k-spinner computer-viewer__spinner" aria-hidden="true"></span> }.into_any() }
                            else { view! { <span class="appearance-icon computer-empty-icon" inner_html=icons.computer.clone()></span> }.into_any() }}
                            {message.map(|message| view! { <p>{message}</p> })}
                            {if screen_error && running() && visible.get() {
                                view! { <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                                    on:click=move |_| reconnect.update(|count| *count = count.wrapping_add(1))>"Reconnect"</button> }.into_any()
                            } else if !running() && !starting && status.with(|value| value.as_ref().is_some_and(|value| value.available)) {
                                view! { <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=locked on:click=move |_| command("start", false)>"Turn on computer"</button> }.into_any()
                            } else if unavailable {
                                let settings_href = crate::settings::section_url("/settings/computer", &crate::router::current());
                                view! { <a class="k-btn k-btn--sm k-btn--primary" href=settings_href>"Open Computer settings"</a> }.into_any()
                            } else { ().into_any() }}
                        }
                    }}
                </div>
            </div>
            <p class="sr-only" role="status" hidden=move || !running()>{connection}</p>

            <div class="k-row-actions" hidden=move || settings_pending.with(Option::is_none)>
                <p role="status">"Couldn't confirm the change"</p>
                <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=busy on:click=move |_| command("start", true)>"Try again"</button>
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy on:click=move |_| controls::dialog_open(settings_dialog)>"Reload"</button>
            </div>
            <dialog class="conversation-dialog" node_ref=settings_dialog aria-label="Discard computer request?">
                <p>"Changes already accepted by the server still apply."</p>
                <form method="dialog" class="k-row-actions">
                    <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                    <button class="k-btn k-btn--sm k-btn--danger" on:click=move |_| {
                        if busy.get_untracked() { return; }
                        busy.set(true);
                        let path = path.get_value();
                        let key = settings_key.get_value();
                        leptos::task::spawn_local(async move {
                            match get::<ComputerStatus>(&path).await {
                                Ok(value) if remove(&key) => {
                                    status.try_set(Some(value));
                                    settings_pending.try_set(None);
                                    error.try_set(String::new());
                                }
                                Ok(_) => { error.try_set("Computer recovery data could not be cleared.".into()); }
                                Err(reason) => { error.try_set(reason.message); }
                            }
                            busy.try_set(false);
                        });
                    }>"Discard and reload"</button>
                </form>
            </dialog>
            <div class="k-row-actions" hidden=move || pending.with(Option::is_none)>
                <p role="status">"Control change not confirmed"</p>
                <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=busy
                    hidden=move || !pending.with(|raw| raw.as_deref().is_some_and(valid_computer_command))
                    on:click=move |_| control(None)>"Retry saved request"</button>
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy
                    on:click=move |_| { if let Some(dialog) = recover_dialog.get_untracked() { let _ = dialog.show_modal(); } }>"Load current control"</button>
            </div>
            <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            <dialog class="conversation-dialog" node_ref=recover_dialog aria-label="Load current control?">
                <p>"Accepted changes still apply. Check current control before taking another action."</p>
                <form method="dialog" class="k-row-actions">
                    <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                    <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| controls.reload()>"Load current control"</button>
                </form>
            </dialog>
            <dialog class="conversation-dialog" node_ref=stop_dialog aria-label="Stop computer?">
                <p>"Unsaved work in the desktop may be lost."</p>
                <form method="dialog" class="k-row-actions">
                    <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                    <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| command("stop", false)>"Stop computer"</button>
                </form>
            </dialog>
            <dialog class="conversation-dialog" node_ref=dialog aria-label="Take control?">
                <p>"Computer tools pause until you hand control back."</p>
                <form method="dialog" class="k-row-actions">
                    <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                    <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| control(Some("take"))>"Take control"</button>
                </form>
            </dialog>
        </section>
    }
}

pub(super) fn right_panel_impl(chat: Chat) -> impl IntoView {
    let browser_tabs = browser_panel::BrowserTabs::new(chat);
    provide_context(browser_tabs);
    let computer_popup = computer_popup::ComputerPopup::new();
    provide_context(computer_popup);
    let context = RwSignal::new(None::<Result<files::Context, String>>);
    let files_page = RwSignal::new(None::<Result<Vec<files::PanelFile>, String>>);
    let git = RwSignal::new(None::<Result<changes::Status, String>>);
    let refresh = RwSignal::new(0_u32);
    let computer = Memo::new(move |_| {
        chat.result
            .with(|result| result.as_ref().and_then(|target| target.agent.clone()))
            .or_else(|| {
                context.with(|value| {
                    value
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .and_then(|value| value.computer.clone())
                })
            })
            .filter(|id| protocol::id(id) && chat.machine().is_none())
    });
    let status = RwSignal::new(None::<Result<ComputerStatus, String>>);
    files::watch(
        move || {
            if chat.details.get() {
                format!("{}/panel", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        context,
    );
    files::watch(
        move || {
            if chat.details.get() {
                format!("{}/panel/files", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        files_page,
    );
    files::watch(
        move || {
            if chat.details.get()
                && context.with(|value| {
                    value
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .is_some_and(|context| context.workspace.is_some())
                })
            {
                format!("{}/panel/git", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        git,
    );
    files::watch(
        move || match computer.get().filter(|_| chat.details.get()) {
            Some(agent) => format!("/api/agents/{agent}/computer"),
            None => String::new(),
        },
        refresh,
        status,
    );
    let available = move || {
        status.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .is_some_and(|status| status.available)
        })
    };
    let current_tab = Memo::new(move |_| {
        chat.result.with(|target| {
            target
                .as_ref()
                .map_or_else(|| chat.tab.get(), results::ResultTarget::tab)
        })
    });
    let browser_mounted = RwSignal::new(false);
    let browser_active = Memo::new(move |_| {
        chat.details.get()
            && (current_tab.get() == "browser"
                || (current_tab.get() == "preview"
                    && chat
                        .result
                        .with(|target| target.as_ref().is_some_and(|t| t.view == results::Kind::Url))))
    });
    Effect::new(move |_| {
        if browser_active.get() {
            browser_mounted.set(true);
        }
    });
    let remembered_file = RwSignal::new(None::<files::Preview>);
    Effect::new(move |_| {
        if let Some(target) = chat
            .result
            .get()
            .filter(|target| target.view == results::Kind::File)
        {
            remembered_file.set(Some(files::Preview {
                path: target.path,
                name: target.name,
                transcribe: false,
            }));
        }
    });
    let selected_tab = move || match current_tab.get() {
        "preview" | "diff" => "files",
        tab => tab,
    };
    let icons = use_context::<Icons>().unwrap_or_default();
    let channel = chat.config.with_value(|c| c.channel);
    let tabs = [
        (
            "chats",
            if channel { "Members" } else { "Chats" },
            if channel { icons.members } else { icons.chats },
        ),
        ("files", "Files", icons.files),
        ("browser", "Browser", icons.globe.clone()),
        ("computer", "Computer", icons.computer),
        ("run", "Run", icons.inspect.clone()),
    ];
    let thread_settings = NodeRef::<leptos::html::Dialog>::new();
    let (agent, thread) = chat
        .config
        .with_value(|config| (config.agent.clone(), config.thread.clone()));
    let settings_label = if thread.is_some() {
        "Conversation settings"
    } else if agent.as_ref().is_some_and(|agent| agent.builtin) {
        "AI connection"
    } else {
        "Edit profile"
    };
    let thread_open = thread.is_some();
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let profile = Callback::new({
        let id = agent.as_ref().map(|agent| agent.id.clone());
        move |()| {
            if let (Some(lifecycle), Some(id)) = (lifecycle, &id) {
                lifecycle.edit(chat.machine(), id.clone());
            }
        }
    });
    let settings_icon = icons.settings;
    let drawer = NodeRef::<leptos::html::Dialog>::new();
    let narrow = RwSignal::new(details_overlay());
    let embedded = use_context::<EmbeddedStep>().is_some();
    // A workflow step's panel sits inside the step, not beside the chat.
    let widths = use_context::<crate::panel_resize::Widths>().filter(|_| !embedded);
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        let overlay = details_overlay();
        if embedded && overlay && !narrow.get_untracked() {
            chat.details.set(false);
        }
        narrow.set(overlay);
    });
    on_cleanup(move || resize.remove());
    Effect::new(move |previous: Option<bool>| {
        let overlay = narrow.get();
        let open = chat.details.get();
        if let Some(drawer) = drawer.get() {
            if drawer.open()
                && (!open || previous.is_some_and(|was_overlay| was_overlay != overlay))
            {
                drawer.close();
            }
            if open && !drawer.open() {
                if !overlay
                    || drawer
                        .query_selector(".secure-entry-dialog:modal")
                        .is_ok_and(|modal| modal.is_some())
                {
                    drawer.set_open(true);
                } else {
                    let connected = drawer.is_connected();
                    let show = move || {
                        if chat.details.try_get_untracked() != Some(true)
                            || !drawer.is_connected()
                            || drawer.open()
                            || drawer.show_modal().is_err()
                        {
                            return;
                        }
                        if let Ok(Some(tab)) =
                            drawer.query_selector("[role=tab][aria-selected=true]")
                        {
                            if let Ok(tab) = tab.dyn_into::<web_sys::HtmlElement>() {
                                let _ = tab.focus();
                            }
                        }
                    };
                    if connected {
                        show();
                    } else {
                        request_animation_frame(show);
                    }
                }
            }
        }
        if let Some(widths) = widths {
            request_animation_frame(move || widths.fit());
        }
        overlay
    });
    view! {
        <div class="right-panel-backdrop conversation-panel-backdrop" aria-hidden="true"></div>
        <dialog class="conversation-panel-shell" class:is-overlay=narrow class:is-resizable=widths.is_some()
            node_ref=drawer aria-label="Conversation panel"
            on:cancel=move |event: web_sys::Event| { event.prevent_default(); chat.set_details(false); }>
        {widths.map(|_| view! {
            <Show when=move || !narrow.get()>
                {crate::panel_resize::handle(crate::panel_resize::Pane::Details)}
            </Show>
        })}
        <aside class="details right-panel conversation-panel bs-root" aria-label="Conversation details">
            <div class="k-tabs">
                <div class="right-panel__header">
                    <div class="k-tabs__list" role="tablist" aria-label="Conversation panel" aria-orientation="horizontal"
                        on:keydown=move |event| crate::settings::move_focus(&event, "[role=tablist]", true)>
                        {tabs.into_iter().map(|(tab, label, icon)| view! {
                            <button type="button" role="tab" class="k-tabs__tab" title=label
                                data-state=move || if selected_tab() == tab { "active" } else { "inactive" }
                                aria-selected=move || (selected_tab() == tab).to_string() tabindex=move || if selected_tab() == tab { 0 } else { -1 }
                                hidden=move || tab == "computer" && !available() && current_tab.get() != "computer" || tab == "run" && chat.run.with(String::is_empty)
                                on:click=move |_| chat.select_tab(tab)>
                                <span class="appearance-icon" inner_html=icon></span><span class="right-panel__tab-label">{label}</span>
                            </button>
                        }).collect_view()}
                    </div>
                    <div class="right-panel__actions">
                        {agent.as_ref().filter(|_| !embedded).map(|agent| if agent.builtin {
                            let from = routes::link(&format!("/agents/{}", agent.id));
                            view! { <a class="k-icon-btn" aria-label=settings_label title=settings_label href=crate::settings::section_url("/settings/providers", &from)>
                                <span class="appearance-icon" inner_html=settings_icon.clone()></span>
                            </a> }.into_any()
                        } else {
                            view! { <button type="button" class="k-icon-btn" aria-label=settings_label title=settings_label on:click=move |_| { if thread_open { controls::dialog_open(thread_settings); } else { profile.run(()); } }>
                                <span class="appearance-icon" inner_html=settings_icon.clone()></span>
                            </button> }.into_any()
                        })}
                        <button type="button" class="k-icon-btn" aria-label="Close details" title="Close details" on:click=move |_| chat.set_details(false)>
                            <span class="appearance-icon" inner_html=icons.close></span>
                        </button>
                    </div>
                </div>
                {move || {
                    let error = [context.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned()),
                        files_page.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned()),
                        git.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned())].into_iter().flatten().next();
                    error.map(|error| view! { <div class="right-panel__error">{files::retry(error, refresh)}</div> })
                }}
                <div class="k-tabs__panel" role="tabpanel" aria-label=selected_tab>
                    <Show when=move || browser_mounted.get()>
                        <div class="right-panel__browser-host"
                            style:display=move || if browser_active.get() { "" } else { "none" }
                            hidden=move || !browser_active.get()>
                            {browser_panel::panel(chat, computer, status)}
                        </div>
                    </Show>
                    {move || {
                        if !chat.details.get() || browser_active.get() { return ().into_any() }
                        match current_tab.get() {
                            "files" => files::panel(chat, context, git, files_page, refresh, remembered_file).into_any(),
                            "diff" => changes::panel(chat, git).into_any(),
                            "preview" => context.with(|value| value.as_ref().and_then(|result| result.as_ref().ok()).cloned())
                                .map_or_else(|| files::loading("Loading preview...").into_any(), |context| files::artifacts(chat, context).into_any()),
                            "computer" => {
                                if let Some(target) = chat.result.get().filter(|target| target.view == results::Kind::Computer) {
                                    browser_panel::result_preview(chat, target, computer, status).into_any()
                                } else {
                                    computer.get().map(|agent| view! { <div class="right-panel__computer">{computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, None)}</div> }).into_any()
                                }
                            }
                            "run" => view! { <div class="right-panel__body">{run::panel(chat)}</div> }.into_any(),
                            _ => routes::chats(chat, profile).into_any(),
                        }
                    }}
                </div>
            </div>
        </aside>
        {agent.filter(|agent| !agent.builtin).map(|agent| view! {
            {thread.map(|thread| controls::edit_dialog(agent, Some(thread), thread_settings))}
        })}
        </dialog>
        {computer_popup::modal(computer_popup)}
    }
}

pub(super) fn details_overlay() -> bool {
    window()
        .match_media("(max-width: 767px)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches())
}

pub fn rich_replies(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    rich_reply(chat, row)
}

fn secure_request(agent: String, wait: ComputerWait, controls: ComputerControl) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let input = NodeRef::<leptos::html::Input>::new();
    let trigger = NodeRef::<leptos::html::Button>::new();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let Some(entry) = wait.secret_entry else {
        return ().into_any();
    };
    let drawer = StoredValue::new_local(None::<web_sys::HtmlDialogElement>);
    let restore_drawer = move || {
        let Some(Some(drawer)) = drawer.try_update_value(Option::take) else {
            return;
        };
        if drawer.is_connected()
            && drawer.open()
            && drawer.matches(".is-overlay:not(:modal)").unwrap_or(false)
        {
            drawer.close();
            let _ = drawer.show_modal();
        }
    };
    on_cleanup(move || {
        if let Some(Some(dialog)) = dialog.try_get_untracked() {
            dialog.close();
        }
        restore_drawer();
    });
    let data = StoredValue::new((agent, wait.turn, wait.call_id));
    let icon = use_context::<Icons>().unwrap_or_default().close;
    let origin = wait.secret_origin.unwrap_or_default();
    let clear = move || {
        if let Some(input) = input.get_untracked() {
            input.set_value("");
        }
        error.set(String::new());
    };
    let cancel = move || {
        if !busy.get_untracked() {
            clear();
            if let Some(dialog) = dialog.get_untracked() {
                dialog.close();
            }
        }
    };
    let send = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() || controls.locked() || controls.user() {
            return;
        }
        let Some(input) = input.get_untracked() else {
            return;
        };
        let value = input.value();
        if value.is_empty() || value.encode_utf16().count() > 4000 {
            return;
        }
        let (agent, turn, call) = data.get_value();
        let raw = json!({"agent":agent, "turn":turn, "call":call, "value":value}).to_string();
        input.set_value("");
        busy.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            let response = post::<Value>("/api/vault/respond", &raw).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            if response.is_ok() {
                cancel();
            } else {
                clear();
                error.set(
                    "Secure fill could not be confirmed. Check the request before trying again."
                        .into(),
                );
            }
        });
    };
    view! {
        <button type="button" class="k-btn k-btn--sm k-btn--primary" node_ref=trigger hidden=move || controls.user()
            disabled=move || controls.locked() || busy.get() on:click=move |_| {
                clear();
                let Some(dialog) = dialog.get_untracked() else { return; };
                if let Some(host) = dialog.closest(".conversation-panel-shell").ok().flatten()
                    .and_then(|host| host.dyn_into::<web_sys::HtmlDialogElement>().ok()) {
                    // Secure entry owns the top layer while the open sheet supplies its background.
                    if host.matches(":modal").unwrap_or(false) {
                        host.close();
                        host.show();
                    }
                    drawer.set_value(Some(host));
                }
                if dialog.show_modal().is_err() {
                    restore_drawer();
                }
            }>"Enter value"</button>
        <dialog class="k-dialog k-dialog--md conversation-kit-dialog secure-entry-dialog" aria-label="Enter a secure value" node_ref=dialog
            on:cancel=move |event: web_sys::Event| { event.prevent_default(); cancel(); }
            on:close=move |_| {
                clear();
                restore_drawer();
                if let Some(trigger) = trigger.get_untracked() {
                    let options = web_sys::FocusOptions::new();
                    options.set_prevent_scroll(true);
                    let _ = trigger.focus_with_options(&options);
                }
            }>
            <div class="k-dialog__head"><div><h2 class="k-dialog__title">"Enter a secure value"</h2>
                <p class="k-dialog__desc">{origin}</p></div>
                <button type="button" class="k-icon-btn" aria-label="Close" title="Close" disabled=busy on:click=move |_| cancel()><span class="appearance-icon" inner_html=icon></span></button>
            </div>
            <form autocomplete="off" on:submit=send>
                <div class="k-dialog__body k-stack">
                    <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
                    <label class="k-field"><span class="k-field__label">{entry}</span>
                        <input class="k-input" type="password" name="value" node_ref=input autocomplete="new-password" required maxlength="4000" autofocus disabled=busy />
                    </label>
                </div>
                <div class="k-dialog__foot">
                    <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=busy on:click=move |_| cancel()>"Cancel"</button>
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=busy aria-busy=move || busy.get().to_string()>"Save and fill"</button>
                </div>
            </form>
        </dialog>
    }.into_any()
}

pub(super) fn computer_request(agent: String, name: String, wait: ComputerWait) -> impl IntoView {
    if !protocol::id(&agent) || !protocol::id(&wait.turn) {
        return ().into_any();
    }
    let controls = ComputerControl::new(&agent);
    let take = NodeRef::<leptos::html::Dialog>::new();
    let reset = NodeRef::<leptos::html::Dialog>::new();
    let turn = wait.turn.clone();
    let label = wait.label(&name, false);
    let secret = wait.secret_entry.is_some();
    view! {
        <div class="bs-root computer-request"><div class="k-card">
            <p><strong>{label}</strong></p>
            <div class="k-inline">
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || !controls.user()
                    disabled=move || controls.locked() on:click=move |_| controls.submit(Some(("hand-back", None)))>"Hand back to agent"</button>
                {if secret { secure_request(agent, wait, controls).into_any() } else { view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--primary" hidden=move || controls.user()
                        disabled=move || controls.locked() on:click=move |_| controls::dialog_open(take)>"Take control"</button>
                }.into_any() }}
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || controls.user()
                    disabled=move || controls.locked() on:click=move |_| controls.submit(Some(("dismiss", Some(&turn))))>"Dismiss"</button>
            </div>
        </div>
        <dialog class="k-dialog k-dialog--sm conversation-kit-dialog" node_ref=take aria-label="Take control?">
            <div class="k-dialog__head"><div><h2 class="k-dialog__title">"Take control?"</h2>
                <p class="k-dialog__desc">"Computer tools will pause until you hand control back. Closing this viewer keeps you in control."</p></div></div>
            <form method="dialog" class="k-dialog__foot">
                <button class="k-btn k-btn--md k-btn--secondary">"Cancel"</button>
                <button class="k-btn k-btn--md k-btn--primary" on:click=move |_| controls.submit(Some(("take", None)))>"Take control"</button>
            </form>
        </dialog>
        <div class="k-row-actions" hidden=move || controls.pending.with(Option::is_none)>
            <p role="status">"Control change not confirmed"</p>
            <button class="k-btn k-btn--sm k-btn--primary" type="button" disabled=controls.busy
                hidden=move || !controls.pending.with(|raw| raw.as_deref().is_some_and(valid_computer_command))
                on:click=move |_| controls.submit(None)>"Retry saved request"</button>
            <button class="k-btn k-btn--sm k-btn--secondary" type="button" disabled=controls.busy on:click=move |_| controls::dialog_open(reset)>"Load current control"</button>
        </div>
        <dialog class="conversation-dialog" aria-label="Load current control?" node_ref=reset>
            <p>"Accepted changes still apply. Check current control before taking another action."</p>
            <form method="dialog" class="k-row-actions">
                <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| controls.reload()>"Load current control"</button>
            </form>
        </dialog>
        <p class="message-error" role="alert" hidden=move || controls.error.with(String::is_empty)>{controls.error}</p>
        </div>
    }.into_any()
}
