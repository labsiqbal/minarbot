use super::computer_request::secure_request;
use crate::conversation::*;
use serde_json::json;

#[derive(Clone, PartialEq, Deserialize)]
pub(in crate::conversation) struct ComputerStatus {
    pub(in crate::conversation) available: bool,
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
pub(in crate::conversation) struct ComputerWait {
    pub(super) turn: String,
    pub(super) call_id: String,
    reason: String,
    pub(super) secret_entry: Option<String>,
    pub(super) secret_origin: Option<String>,
}

impl ComputerWait {
    pub(super) fn label(&self, name: &str, viewer: bool) -> String {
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

pub(super) fn valid_computer_command(raw: &str) -> bool {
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

/// The storage key of an unconfirmed request, kept apart for each machine.
fn machine_key(key: String) -> String {
    match crate::machine_scope::current() {
        Some(machine) => format!("{key}:{machine}"),
        None => key,
    }
}

#[derive(Clone, Copy)]
pub(super) struct ComputerControl {
    path: StoredValue<String>,
    key: StoredValue<String>,
    pub(super) pending: RwSignal<Option<String>>,
    status: RwSignal<Option<ComputerStatus>>,
    pub(super) error: RwSignal<String>,
    pub(super) busy: RwSignal<bool>,
}

impl ComputerControl {
    pub(super) fn new(agent: &str) -> Self {
        let key = machine_key(format!("minarbot-computer-control:{agent}"));
        let path = crate::machine_scope::api(&format!("/api/agents/{agent}/computer"));
        let control = Self {
            path: StoredValue::new(path),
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

    pub(super) fn locked(self) -> bool {
        self.busy.get() || self.pending.with(Option::is_some) || self.status.with(Option::is_none)
    }

    pub(super) fn user(self) -> bool {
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

    pub(super) fn reload(self) {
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

    pub(super) fn submit(self, operation: Option<(&str, Option<&str>)>) {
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

pub(in crate::conversation) fn computer_panel(
    agent: String,
    name: String,
    popout: bool,
    url: Option<String>,
) -> impl IntoView {
    computer_panel_inner(agent, name, popout, url, None)
}

pub(in crate::conversation) fn computer_panel_modal(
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
    let settings_key = StoredValue::new(machine_key(format!("minarbot-computer:{agent}")));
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
    let popped_out = move || popup.is_some_and(|p| pop_agent.with_value(|id| p.is_open_for(id)));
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
            path.get_value(),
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
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked hidden=move || !user() on:click=move |_| paste() aria-label="Paste clipboard">"Paste"<span class="computer-viewer__clipboard-label">" clipboard"</span></button>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || !user() || clipboard.with(String::is_empty)
                        on:click=move |_| {
                            let text = clipboard.get_untracked();
                            leptos::task::spawn_local(async move { if crate::clipboard::copy_text(&text).await.is_err() { error.try_set("Clipboard could not be written.".into()); } });
                        } aria-label="Copy clipboard">"Copy"<span class="computer-viewer__clipboard-label">" clipboard"</span></button>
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
                                let machine = crate::machine_scope::current();
                                let settings_href = crate::settings::target_url("/settings/computer", &crate::router::current(), machine.as_deref().unwrap_or_default());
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
                    <button type="button" class="k-btn k-btn--sm k-btn--primary" on:click=move |_| {
                        if let Some(modal) = dialog.get_untracked() {
                            modal.close();
                        }
                        // Restore focus to the viewer before replacing its canvas on Android.
                        request_animation_frame(move || {
                            if !busy.is_disposed() && !locked() && !user() { control(Some("take")); }
                        });
                    }>"Take control"</button>
                </form>
            </dialog>
        </section>
    }
}
