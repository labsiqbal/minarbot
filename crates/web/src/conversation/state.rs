use super::*;

thread_local! {
    /// Draft checks that wait for a frame to paint.
    static CHECKING: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    static UNLOADS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A document that unloads before the frame painted closed in good order: its draft did
/// not stop it, and its marks go with it.
fn clear_checks_on_unload() {
    if UNLOADS.replace(true) {
        return;
    }
    let handle = window_event_listener(leptos::ev::pagehide, |_| {
        if !crate::failure::failed() {
            for mark in CHECKING.take() {
                let _ = remove(&mark);
            }
        }
    });
    std::mem::forget(handle);
}

/// Marks the draft as unchecked until the next frame has painted. A change to the draft,
/// or showing a saved one, runs code that once stopped the client on some text; a mark still
/// there at the next load means the draft stopped it, and the draft is then set aside rather
/// than stopping the client again. A healthy draft is never marked across a reload, or
/// across the tab or app closing: marks live in local storage, with the draft.
fn check_draft(mark: String) {
    if !CHECKING.with_borrow_mut(|marks| marks.insert(mark.clone())) {
        return;
    }
    clear_checks_on_unload();
    if !save(&mark, "1") {
        CHECKING.with_borrow_mut(|marks| marks.remove(&mark));
        return;
    }
    // The second frame comes after every effect and frame callback of this change.
    request_animation_frame(move || {
        request_animation_frame(move || {
            CHECKING.with_borrow_mut(|marks| marks.remove(&mark));
            if !crate::failure::failed() {
                let _ = remove(&mark);
            }
        });
    });
}

/// The saved draft, or an empty one with `true` when the last attempt to show or change
/// it stopped the client.
fn restore_draft(key: &str, mark: String) -> (String, bool) {
    if saved(&mark).is_some() {
        let had_draft = saved(key).is_some_and(|draft| !draft.is_empty());
        let _ = remove(key);
        let _ = remove(&mark);
        return (String::new(), had_draft);
    }
    let draft = saved(key).unwrap_or_default();
    if !draft.is_empty() {
        check_draft(mark);
    }
    (draft, false)
}

fn storage_key(config: &ConversationConfig, name: &str) -> String {
    match name {
        "focus" | "focus-card" | "right-panel" => format!("minarbot:{name}:{}", config.scope),
        _ => format!(
            "minarbot:installation:{}:{name}:{}",
            config.installation, config.scope
        ),
    }
}

impl Chat {
    pub(super) fn new(config: ConversationConfig) -> Self {
        let key = |name| storage_key(&config, name);
        super::leftovers::forget_old();
        let raw = saved(&key("pending"));
        let pending = raw.and_then(|raw| {
            Some(Pending {
                command: protocol::restore(&raw, config.channel)?,
                raw,
            })
        });
        let blocked = pending.is_none() && saved(&key("pending")).is_some();
        let focus_key = key("focus");
        let focus = web_sys::UrlSearchParams::new_with_str(
            &window().location().search().unwrap_or_default(),
        )
        .ok()
        .and_then(|params| params.get("focus"))
        .filter(|id| protocol::id(id))
        .or_else(|| saved(&focus_key))
        .filter(|id| protocol::id(id))
        .unwrap_or_default();
        let _ = remove(&focus_key);
        let card_key = key("focus-card");
        let focus_card = saved(&card_key).unwrap_or_default();
        let _ = remove(&card_key);
        let files = saved(&key("attachments"))
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .filter(|files| files.len() <= MAX_FILES && files.iter().all(|id| protocol::id(id)))
            .unwrap_or_default();
        let result = if use_context::<EmbeddedStep>().is_some() {
            None
        } else {
            results::current().ok().flatten()
        };
        let stored_tab = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|storage| storage.get_item(&key("right-panel")).ok().flatten())
            .and_then(|raw| serde_json::from_str::<String>(&raw).ok());
        let is_vulp = config.agent.as_ref().is_some_and(|a| a.builtin);
        let tab = match stored_tab.as_deref() {
            Some("swarm") => "swarm",
            Some("files") => "files",
            Some("diff") => "diff",
            Some("preview") => "preview",
            Some("browser") => "browser",
            Some("monitor") if is_vulp && config.machine.is_none() => "monitor",
            Some("computer") if !is_vulp && config.machine.is_none() => "computer",
            Some("tasks") if is_vulp && config.machine.is_none() => "tasks",
            Some("chats") => "chats",
            _ if is_vulp && config.machine.is_none() => "monitor",
            _ => "chats",
        };
        let workspace_connected = RwSignal::new(
            config
                .room
                .as_ref()
                .is_some_and(|room| room.project.is_some())
                || config.agent.is_some()
                || config.thread.is_some(),
        );
        let workspace_root = RwSignal::new(None::<String>);
        let panel_url = format!("{}/panel", config.base);
        leptos::task::spawn_local(async move {
            if let Ok(value) = get::<Value>(&panel_url).await {
                let root = value["workspaceRoot"]
                    .as_str()
                    .or_else(|| value["workspace"]["root"].as_str())
                    .or_else(|| value["workspace"]["path"].as_str())
                    .or_else(|| value["workspace"]["directory"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let connected = !value["workspace"].is_null() || root.is_some();
                let _ = workspace_connected.try_set(connected);
                let _ = workspace_root.try_set(root);
            }
        });
        let (draft, set_aside) = restore_draft(&key("draft"), key("draft-check"));
        Self {
            draft: RwSignal::new(draft),
            files: RwSignal::new(files),
            context: RwSignal::new(
                pending
                    .as_ref()
                    .and_then(|pending| pending.command.html_context.clone()),
            ),
            pending: RwSignal::new(pending),
            blocked: RwSignal::new(blocked),
            busy: RwSignal::new(false),
            error: RwSignal::new(if set_aside {
                "Your unsent message was cleared because Minarbot stopped while showing it.".into()
            } else {
                String::new()
            }),
            read_error: RwSignal::new(String::new()),
            turns: RwSignal::new(None),
            latest: RwSignal::new(Vec::new()),
            changed: RwSignal::new(0),
            optimistic: RwSignal::new(Vec::new()),
            active: RwSignal::new(Vec::new()),
            addressed: RwSignal::new(String::new()),
            focus: RwSignal::new(focus.clone()),
            focus_card: StoredValue::new(focus_card),
            refresh: RwSignal::new(0),
            query: RwSignal::new(String::new()),
            finding: RwSignal::new(false),
            history: RwSignal::new(Vec::new()),
            move_focus: RwSignal::new(!focus.is_empty()),
            tab: RwSignal::new(tab),
            details: RwSignal::new(result.is_some() || restore_details()),
            url_open_seq: RwSignal::new(u64::from(
                result
                    .as_ref()
                    .is_some_and(|target| target.view == results::Kind::Url),
            )),
            result: RwSignal::new(result),
            panel_upload: RwSignal::new(false),
            workspace: RwSignal::new(false),
            workspace_connected,
            workspace_root,
            run: RwSignal::new(String::new()),
            new_thread: RwSignal::new(false),
            guide_connection: RwSignal::new(false),
            guide_ready: RwSignal::new(None),
            config: StoredValue::new(config),
        }
    }

    pub(super) fn key(self, name: &str) -> String {
        self.config.with_value(|config| storage_key(config, name))
    }

    pub(super) fn base(self) -> String {
        self.config.with_value(|config| config.base.clone())
    }

    /// The paired machine this chat's agent runs on.
    pub(super) fn machine(self) -> Option<String> {
        self.config.with_value(|config| config.machine.clone())
    }

    /// `path` (`/api/...`) on this chat's machine.
    pub(super) fn api(self, path: &str) -> String {
        crate::machine_scope::api_on(self.machine().as_deref(), path)
    }

    /// The page `path` (`/agents/...`) on this chat's machine.
    pub(super) fn page(self, path: &str) -> String {
        crate::machine_scope::page_on(self.machine().as_deref(), path)
    }

    pub(super) fn locked(self) -> bool {
        self.blocked.get()
            || self.panel_upload.get()
            || self.busy.get()
            || self.pending.get().is_some()
            || self.config.with_value(|config| config.archived)
    }

    pub(super) fn target(self) -> Option<Dispatch> {
        let channel = self.config.with_value(|config| config.channel);
        self.active.with(|active| {
            active
                .iter()
                .find(|run| !channel || self.addressed.with(|id| *id == run.id))
                .cloned()
        })
    }

    pub(super) fn can_steer(self) -> bool {
        self.context.with(Option::is_none)
            && self.target().is_some_and(|run| run.capabilities.steer)
    }

    pub(super) fn can_send(self) -> bool {
        if let Some(ready) = self.guide_ready.get() {
            return ready;
        }
        self.config.with_value(|config| {
            if config.channel {
                if let Some(target) = self.target() {
                    return config
                        .members
                        .iter()
                        .any(|agent| agent.id == target.agent && agent.runnable);
                }
                let direct = self.addressed.with(|addressed| {
                    addressed.strip_prefix("member:").map(|member_id| {
                        config
                            .members
                            .iter()
                            .any(|agent| agent.id == member_id && agent.runnable)
                    })
                });
                if let Some(runnable) = direct {
                    return runnable;
                }
            }
            config.can_send
        })
    }

    pub(super) fn queued(self, turn: &Turn) -> bool {
        !self.config.with_value(|config| config.channel)
            && self
                .active
                .with(|active| active.iter().any(|active| active.id != turn.id))
            && turn.status == "queued"
            && turn.paused == 0
            && !turn.needs_you()
            && turn.parent.is_none()
            && turn.waiting_for.is_none()
            && turn.routine_report.is_none()
            && turn.workflow_run.is_none()
            && turn.activity.calls.is_empty()
            && turn.exchanges.is_empty()
            && !turn.events.iter().any(|event| event["status"] == "waiting")
    }

    pub(super) fn draft(self, text: String) {
        check_draft(self.key("draft-check"));
        // An empty draft leaves nothing behind in storage.
        let key = self.key("draft");
        let kept = if text.is_empty() {
            remove(&key)
        } else {
            save(&key, &text)
        };
        if !kept {
            self.error
                .set("Draft was not saved. Copy your message before leaving.".into());
        }
        self.draft.set(text);
    }

    pub(super) fn attach(self, files: Vec<String>) {
        if files.len() > MAX_FILES {
            self.error.set("Attach up to four files.".into());
            return;
        }
        let key = self.key("attachments");
        let kept = if files.is_empty() {
            remove(&key)
        } else {
            serde_json::to_string(&files).is_ok_and(|raw| save(&key, &raw))
        };
        if kept {
            self.files.set(files);
        } else {
            self.error
                .set("Attachment selection could not be saved.".into());
        }
    }

    pub(super) fn finish(self) {
        // Clear the draft first. If removal fails, the same pending ID stays safe to retry.
        for key in ["draft", "attachments", "pending"] {
            if !remove(&self.key(key)) {
                self.error
                    .set("Message received. Browser recovery data could not be cleared.".into());
                return;
            }
        }
        self.pending.set(None);
        self.draft.set(String::new());
        self.files.set(Vec::new());
        self.context.set(None);
        if !self.addressed.with_untracked(|value| value == "auto") {
            self.addressed.set(String::new());
        }
        self.error.set(String::new());
    }

    pub(super) fn send(self, steer: bool) {
        if self.busy.get_untracked() || self.blocked.get_untracked() {
            return;
        }
        let config = self.config.get_value();
        if config.archived {
            return;
        }
        let pending = if let Some(pending) = self.pending.get_untracked() {
            pending
        } else {
            if !self.can_send() {
                return;
            }
            let Some(id) = uuid() else {
                self.error.set("Could not create a message ID.".into());
                return;
            };
            let files = self.files.get_untracked();
            let target = self.target();
            let context = self.context.get_untracked();
            let steer = steer
                && context.is_none()
                && target.as_ref().is_some_and(|run| run.capabilities.steer);
            let (recipient, automatic) = if config.channel {
                self.addressed.with_untracked(|addressed| {
                    channel_recipient(target.as_ref().map(|run| run.agent.as_str()), addressed)
                })
            } else {
                (None, None)
            };
            let command = Command {
                id,
                text: self.draft.get_untracked().trim().into(),
                files: (!files.is_empty()).then_some(files),
                recipient,
                automatic,
                dispatch_mode: steer.then(|| "steer".into()),
                target_turn: if steer {
                    target.map(|run| run.id)
                } else {
                    None
                },
                html_context: context,
            };
            if !command.valid(config.channel) {
                self.error
                    .set("Enter a valid message or attach a file.".into());
                return;
            }
            let Ok(raw) = serde_json::to_string(&command) else {
                return;
            };
            Pending { raw, command }
        };
        let key = self.key("pending");
        if !save(&key, &pending.raw) {
            self.error.set(
                "Message status could not be saved. Enable browser storage before sending.".into(),
            );
            return;
        }
        self.busy.set(true);
        self.error.set(String::new());
        self.pending.set(Some(pending.clone()));
        let queued = self.target().is_some();
        let local = Turn {
            id: pending.command.id.clone(),
            text: pending.command.text.clone(),
            status: if queued { "queued" } else { "running" }.into(),
            created: js_sys::Date::new_0()
                .to_iso_string()
                .as_string()
                .unwrap_or_default(),
            agent: config
                .agent
                .as_ref()
                .map_or_else(String::new, |agent| agent.id.clone()),
            dispatch_mode: pending.command.dispatch_mode.clone(),
            ..Turn::default()
        };
        self.optimistic.update(|rows| {
            if !rows.iter().any(|row| row.id == local.id) {
                rows.push(local);
            }
        });
        self.query.set(String::new());
        self.focus.set(String::new());
        self.history.set(Vec::new());
        self.finding.set(false);
        let path = format!("{}/turns", config.base);
        leptos::task::spawn_local(async move {
            let result = post::<Value>(&path, &pending.raw).await;
            if self.busy.is_disposed() {
                return;
            }
            match result {
                Ok(_) => {
                    self.finish();
                    self.refresh();
                }
                Err(error) => {
                    if error.definitive && remove(&key) {
                        self.pending.set(None);
                        self.optimistic
                            .update(|rows| rows.retain(|row| row.id != pending.command.id));
                    }
                    self.error.set(error.message);
                }
            }
            self.busy.set(false);
        });
    }

    pub(super) fn set_details(self, open: bool) {
        if !open {
            results::clear(self);
        }
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item("minarbot:details-open", if open { "1" } else { "0" });
        }
        self.details.set(open);
    }

    pub(super) fn inspect(self, turn: String) {
        self.run.set(turn);
        self.select_tab("run");
        self.set_details(true);
    }

    pub(super) fn select_tab(self, tab: &'static str) {
        self.tab.set(tab);
        results::clear(self);
        if tab != "run" {
            if let Ok(Some(storage)) = window().local_storage() {
                let _ = storage.set_item(&self.key("right-panel"), &format!("\"{tab}\""));
            }
        }
    }

    /// Moves to the request a notification or the "Needs you" list opened
    /// while this conversation was already on screen.
    pub(super) fn focus_requested(self) {
        let key = |name| self.config.with_value(|config| storage_key(config, name));
        let (focus, card) = (key("focus"), key("focus-card"));
        let Some(id) = saved(&focus) else { return };
        self.focus_card.set_value(saved(&card).unwrap_or_default());
        let _ = remove(&focus);
        let _ = remove(&card);
        self.focus_turn(&id);
    }

    pub(super) fn focus_turn(self, id: &str) {
        if protocol::id(id) {
            self.finding.set(false);
            self.query.set(String::new());
            self.history.set(Vec::new());
            self.move_focus.set(true);
            if self.focus.get_untracked() != id {
                self.turns.set(None);
                self.focus.set(id.into());
            }
        }
    }

    pub(super) fn refresh(self) {
        self.refresh.update(|value| *value += 1);
    }

    pub(super) fn before(self) -> Option<u64> {
        self.history.with(|pages| pages.last().copied())
    }

    pub(super) fn send_from_app(self, text: &str) {
        if self.locked() || !self.can_send() {
            return;
        }
        let Some(id) = uuid() else { return };
        let key = self.key("mcp-app-send");
        let mut command = Command {
            id,
            text: text.trim().into(),
            files: None,
            recipient: None,
            automatic: None,
            dispatch_mode: None,
            target_turn: None,
            html_context: self.context.get_untracked(),
        };
        let channel = self.config.with_value(|config| config.channel);
        if !command.valid(channel) {
            self.error.set("App message could not be sent.".into());
            return;
        }
        let raw = if let Some(raw) = saved(&key) {
            let Some(previous) = protocol::restore(&raw, channel) else {
                self.error
                    .set("App message recovery could not be read.".into());
                return;
            };
            command.id.clone_from(&previous.id);
            if previous != command {
                self.error
                    .set("Retry the previous app message to resolve its outcome.".into());
                return;
            }
            raw
        } else {
            let Ok(raw) = serde_json::to_string(&command) else {
                return;
            };
            raw
        };
        if !save(&key, &raw) {
            self.error
                .set("App message recovery could not be saved.".into());
            return;
        }
        let path = format!("{}/turns", self.base());
        self.busy.set(true);
        leptos::task::spawn_local(async move {
            let result = post::<Value>(&path, &raw).await;
            if self.busy.is_disposed() {
                return;
            }
            match result {
                Ok(_) => {
                    let _ = remove(&key);
                    if self
                        .context
                        .with_untracked(|context| *context == command.html_context)
                    {
                        self.context.set(None);
                    }
                }
                Err(reason) => {
                    if reason.definitive {
                        let _ = remove(&key);
                    }
                    self.error.set(reason.message);
                }
            }
            self.busy.set(false);
        });
    }
}

fn restore_details() -> bool {
    let viewport = window()
        .inner_width()
        .ok()
        .and_then(|width| width.as_f64())
        .unwrap_or_default();
    let storage = window().local_storage().ok().flatten();
    let preference = |name| {
        storage
            .as_ref()
            .and_then(|store| store.get_item(name).ok().flatten())
    };
    let sidebar = if preference("minarbot:sidebar-collapsed").as_deref() == Some("1") {
        0.0
    } else {
        300.0
    };
    viewport - sidebar >= 920.0
        && preference("minarbot:details-open").map_or(viewport >= 1280.0, |open| open == "1")
}

fn channel_recipient(
    target_agent: Option<&str>,
    addressed: &str,
) -> (Option<String>, Option<bool>) {
    if let Some(agent) = target_agent {
        (Some(agent.to_owned()), None)
    } else if addressed == "auto" {
        (None, Some(true))
    } else if let Some(member_id) = addressed
        .strip_prefix("member:")
        .filter(|id| protocol::id(id))
    {
        (Some(member_id.to_owned()), None)
    } else {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_recipient_maps_everyone_best_fit_active_and_idle_members() -> Result<(), String> {
        let member = "00000000-0000-4000-8000-000000000011";
        let active = "00000000-0000-4000-8000-000000000022";
        let turn_id = "00000000-0000-4000-8000-000000000033";

        let cases = [
            ((None, ""), (None, None)),
            ((None, "auto"), (None, Some(true))),
            (
                (None, "member:00000000-0000-4000-8000-000000000011"),
                (Some(member.to_owned()), None),
            ),
            ((None, "member:not-a-uuid"), (None, None)),
            (
                (Some(active), "00000000-0000-4000-8000-000000000099"),
                (Some(active.to_owned()), None),
            ),
            ((None, "00000000-0000-4000-8000-000000000099"), (None, None)),
        ];
        for ((target, addressed), expected) in cases {
            let actual = channel_recipient(target, addressed);
            if actual != expected {
                return Err(format!("for ({target:?}, {addressed:?}): got {actual:?}"));
            }
            let command = Command {
                id: turn_id.to_owned(),
                text: "Hello room".to_owned(),
                files: None,
                recipient: actual.0,
                automatic: actual.1,
                dispatch_mode: None,
                target_turn: None,
                html_context: None,
            };
            if !command.valid(true) {
                return Err(format!("command invalid for ({target:?}, {addressed:?})"));
            }
        }
        Ok(())
    }
}
