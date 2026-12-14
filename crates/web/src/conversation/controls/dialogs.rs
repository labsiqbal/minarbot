use super::*;
use serde_json::json;
use web_sys::HtmlFormElement;

fn field(form: &HtmlFormElement, name: &str) -> String {
    web_sys::FormData::new_with_form(form)
        .ok()
        .and_then(|data| data.get(name).as_string())
        .unwrap_or_default()
}

pub(super) fn mode_form(
    chat: Chat,
    dialog: NodeRef<leptos::html::Dialog>,
    mode: RwSignal<&'static str>,
    prompt: RwSignal<String>,
    interval: RwSignal<u32>,
    pending: RwSignal<Option<String>>,
) -> impl IntoView {
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let scheduled = RwSignal::new(false);
    let agent = RwSignal::new(String::new());
    let agent_options = StoredValue::new(chat.config.with_value(|config| {
        std::iter::once((String::new(), "Default agent".into()))
            .chain(
                config
                    .members
                    .iter()
                    .map(|member| (member.id.clone(), member.name.clone())),
            )
            .collect::<Vec<_>>()
    }));
    let form = NodeRef::<leptos::html::Form>::new();
    let title = move || {
        if mode.get() == "goal" {
            "Start goal"
        } else {
            "Schedule loop"
        }
    };
    view! {
        <div class="composer__note" role="status" hidden=move || !scheduled.get()>"Loop scheduled. " <a class="k-link" href="/routines">"View routines"</a></div>
        <dialog node_ref=dialog class="conversation-dialog" aria-label=title on:cancel=move |event: web_sys::Event| { if busy.get_untracked() { event.prevent_default(); } }>
            <h2>{title}</h2>
            <form node_ref=form class="k-stack" on:submit=move |event| {
                event.prevent_default();
                if busy.get_untracked() { return }
                let key = chat.key("goal-loop");
                let raw = if let Some(raw) = pending.get_untracked() { raw } else {
                    let Some(form) = form.get_untracked() else { return };
                    let Some(id) = uuid() else { return };
                    let text = field(&form, "prompt");
                    let text = text.trim();
                    if text.is_empty() { error.set("Enter a prompt.".into()); return }
                    let number = |name| field(&form, name).parse::<u32>().unwrap_or(0);
                    let kind = mode.get_untracked();
                    let mut body = if kind == "goal" {
                        json!({"id": id, "target": text, "maxTurns": number("turns"), "maxMinutes": number("minutes"), "maxTokens": number("tokens")})
                    } else {
                        json!({"id": id, "prompt": text, "intervalSeconds": number("interval") * 60, "maxRuns": number("runs")})
                    };
                    if kind == "goal" && !chat.files.with_untracked(Vec::is_empty) { body["files"] = json!(chat.files.get_untracked()); }
                    let until = field(&form, "until");
                    if kind == "loop" && !until.trim().is_empty() { body["until"] = json!(until.trim()); }
                    let recipient = agent.get_untracked();
                    if protocol::id(&recipient) { body["recipient"] = json!(recipient); }
                    json!({"mode": kind, "body": body}).to_string()
                };
                let Ok(command) = serde_json::from_str::<Value>(&raw) else { error.set("Saved request could not be read.".into()); return };
                let Some(kind @ ("goal" | "loop")) = command["mode"].as_str() else { error.set("Saved request could not be read.".into()); return };
                if !command["body"]["id"].as_str().is_some_and(protocol::id) || !save(&key, &raw) {
                    error.set("Request recovery could not be saved.".into()); return
                }
                let loop_mode = kind == "loop";
                let path = format!("{}/{kind}", chat.base());
                let body = command["body"].to_string();
                pending.set(Some(raw)); busy.set(true); error.set(String::new());
                leptos::task::spawn_local(async move {
                    let result = post::<Value>(&path, &body).await;
                    if busy.is_disposed() { return }
                    match result {
                        Ok(_) => {
                            let _ = remove(&key); pending.set(None); chat.draft(String::new()); chat.attach(Vec::new());
                            if loop_mode { scheduled.set(true); }
                            if let Some(dialog) = dialog.get_untracked() { dialog.close(); }
                        }
                        Err(reason) => { if reason.definitive && remove(&key) { pending.set(None); } error.set(reason.message); }
                    }
                    busy.set(false);
                });
            }>
                <label class="k-field"><span>{move || if mode.get() == "goal" { "Target" } else { "Prompt" }}</span>
                    <textarea class="k-input" name="prompt" prop:value=prompt required maxlength="12000" readonly=move || pending.with(Option::is_some) />
                </label>
                {move || if mode.get() == "goal" {
                    view! { <div class="goal-mode__limits">
                        {number_field("Max turns", "turns", 100, 20)}
                        {number_field("Max minutes", "minutes", 1440, 120)}
                        {number_field("Token budget", "tokens", 10_000_000, 250_000)}
                    </div> }.into_any()
                } else {
                    view! { <div class="goal-mode__limits">
                        {number_field("Interval (minutes)", "interval", 525_600, interval.get())}
                        {number_field("Max runs", "runs", 1000, 20)}
                        <label class="k-field"><span>"Until"</span><textarea class="k-input" name="until" maxlength="4000"></textarea></label>
                    </div> }.into_any()
                }}
                {chat.config.with_value(|c| c.channel.then(|| view! {
                    <crate::select::Select name="goal-agent" label="Agent"
                        value=Signal::derive(move || agent.get()) change=Callback::new(move |value| agent.set(value))
                        options=Signal::derive(move || agent_options.get_value()) />
                }))}
                <p role="alert" class="message-error" hidden=move || error.with(String::is_empty)>{error}</p>
                <div class="k-row-actions">
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy
                        on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { dialog.close(); } }>"Cancel"</button>
                    <button type="submit" class="k-btn k-btn--sm k-btn--primary" disabled=busy>{move || if pending.with(Option::is_some) { "Retry request" } else { title() }}</button>
                </div>
            </form>
        </dialog>
    }
}

fn number_field(label: &'static str, name: &'static str, max: u32, value: u32) -> impl IntoView {
    view! { <label class="k-field"><span>{label}</span><input class="k-input" type="number" name=name required min=1 max=max value=value /></label> }
}

pub(super) fn goal_chip(chat: Chat) -> impl IntoView {
    let result = RwSignal::new(Value::Null);
    let busy = RwSignal::new(false);
    let reading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let path = StoredValue::new(format!("{}/goal", chat.base()));
    let refresh = move || {
        reading.set(true);
        let path = path.get_value();
        leptos::task::spawn_local(async move {
            let current = get(&path).await;
            failed.try_set(current.is_err());
            if let Ok(value) = current {
                result.try_set(value);
            }
            reading.try_set(false);
        });
    };
    // A goal moves with the turns it starts; a slow read catches the rest.
    Effect::new(move |_| {
        chat.changed.track();
        if !reading.get_untracked() && !busy.get_untracked() {
            refresh();
        }
    });
    crate::connection_ui::poll_with_backoff(
        15_000,
        move || (!reading.get_untracked() && !busy.get_untracked()).then(|| failed.get_untracked()),
        refresh,
    );
    view! {
        {move || result.with(|goal| {
            let target = goal["target"].as_str()?.to_owned();
            let turn = goal["current_turn"].as_str().unwrap_or_default().to_owned();
            let status = goal["status"].as_str().unwrap_or_default();
            let endpoint = format!("{}/goal/stop", chat.base());
            let goal_id = goal["id"].clone();
            let active = matches!(status, "active" | "judging" | "needs_you" | "paused");
            let status = match status {
                "active" => "Working", "judging" => "Judging", "stopped" => "Stopped", "needs_you" => "Needs you",
                "met" => "Met", "paused" => "Paused", "failed" => "Failed", "interrupted" => "Interrupted",
                "token_limit" => "Token limit", "turn_limit" => "Turn limit", "wall_limit" => "Time limit",
                "no_progress" => "No progress", _ => "Goal",
            };
            Some(view! { <div class="composer__note goal-chip" aria-label="Goal progress">
                <button class="k-link" type="button" on:click=move |_| chat.inspect(turn.clone())>{target}</button>
                <div class="goal-chip__limits" role="status"><span class="k-badge">{status}</span>
                    <span>{format!("{}/{} turns", goal["turn_count"], goal["max_turns"])}</span>
                    <span>{format!("{}/{} tokens", goal["tokens"], goal["max_tokens"])}</span>
                </div>
                {active.then(|| view! { <button type="button" class="k-btn k-btn--sm k-btn--ghost" aria-label="Stop goal" disabled=busy
                    on:click=move |_| mutate_then(endpoint.clone(), json!({"goalId": goal_id}), busy, chat.error, move || chat.refresh())>"Stop"</button> })}
            </div> })
        })}
    }
}

pub(in crate::conversation) fn edit_dialog(
    agent: Agent,
    thread: Option<Thread>,
    dialog: NodeRef<leptos::html::Dialog>,
) -> impl IntoView {
    let form = NodeRef::<leptos::html::Form>::new();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let thread_edit = thread.is_some();
    let title = if thread_edit {
        "Rename conversation"
    } else {
        "Edit profile"
    };
    let name = thread
        .as_ref()
        .map_or_else(|| agent.name.clone(), |value| value.name.clone());
    let endpoint = crate::machine_scope::api(&thread.as_ref().map_or_else(
        || format!("/api/agents/{}/edit", agent.id),
        |thread| format!("/api/threads/{}/edit", thread.id),
    ));
    let recovery = format!("minarbot:leptos-action:{endpoint}");
    let pending = RwSignal::new(saved(&recovery));
    let recovery = StoredValue::new(recovery);
    Effect::new(move |_| {
        busy.track();
        recovery.with_value(|key| pending.set(saved(key)));
    });
    let model = agent.model.unwrap_or_default();
    let role = agent.role.unwrap_or_default();
    let instructions = agent.instructions;
    let payload = move |form: &HtmlFormElement| {
        let mut body = json!({"name": field(form, "name").trim()});
        if let Some(thread) = &thread {
            body["revision"] = json!(thread.revision);
            body["archived"] = json!(thread.archived != 0);
        } else {
            body["revision"] = json!(agent.revision);
            body["role"] = json!(field(form, "role").trim());
            body["model"] = json!(field(form, "model").trim());
            body["instructions"] = json!(field(form, "instructions").trim());
        }
        body
    };
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        let body = if let Some(raw) = pending.get_untracked() {
            let Ok(body) = serde_json::from_str::<Value>(&raw) else {
                error.set("Saved profile change could not be read.".into());
                return;
            };
            body
        } else {
            let Some(form) = form.get_untracked() else {
                return;
            };
            payload(&form)
        };
        mutate_then(endpoint.clone(), body, busy, error, move || {
            let _ = window().location().reload();
        });
    };
    view! {
        <dialog class="conversation-dialog bs-root" node_ref=dialog aria-label=title
            on:cancel=move |event: web_sys::Event| { if busy.get_untracked() { event.prevent_default(); } }>
            <h2 class="k-dialog__title">{title}</h2>
            <form class="k-stack" node_ref=form on:submit=submit>
                <fieldset class="component-fields k-stack" disabled=move || busy.get() || pending.with(Option::is_some)>
                    <label class="k-field"><span class="k-field__label">"Name"</span><input class="k-input" name="name" value=name maxlength="80" required autofocus /></label>
                    {(!thread_edit).then(|| view! {
                        <label class="k-field"><span class="k-field__label">"Role"</span><input class="k-input" name="role" value=role maxlength="80" /></label>
                        <label class="k-field"><span class="k-field__label">"Model"</span><input class="k-input" name="model" value=model maxlength="160" required /></label>
                        <label class="k-field"><span class="k-field__label">"Instructions"</span><textarea class="k-input k-textarea" name="instructions" maxlength="8000" required>{instructions}</textarea></label>
                    })}
                </fieldset>
                <p role="alert" class="message-error" hidden=move || error.with(String::is_empty)>{error}</p>
                <div class="k-row-actions">
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy
                        on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { dialog.close(); } }>"Cancel"</button>
                    <button type="submit" class="k-btn k-btn--sm k-btn--primary" disabled=busy>
                        {move || if pending.with(Option::is_some) { "Retry saved change" } else { "Save" }}
                    </button>
                </div>
            </form>
        </dialog>
    }
}

pub(super) fn resume_dialog(
    chat: Chat,
    row: RwSignal<Turn>,
    scope: StoredValue<String>,
    dialog: NodeRef<leptos::html::Dialog>,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
) -> impl IntoView {
    let checked = RwSignal::new(false);
    let recipient = RwSignal::new(String::new());
    let members = chat.config.with_value(|config| config.members.clone());
    let has_members = !members.is_empty();
    let member_select = row.with_untracked(|turn| format!("reassign-{}", turn.id));
    let acknowledge = row.with_untracked(|turn| format!("acknowledge-{}", turn.id));
    let icons = use_context::<Icons>().unwrap_or_default();
    let options = StoredValue::new(
        std::iter::once((String::new(), "Select agent".into()))
            .chain(members.into_iter().map(|member| (member.id, member.name)))
            .collect::<Vec<_>>(),
    );
    let disabled =
        move || !checked.get() || busy.get() || chat.config.with_value(|config| config.archived);
    let submit = move |kind: &str| {
        if disabled() {
            return;
        }
        let mut command = json!({"revision": row.with_untracked(|turn| turn.revision), "acknowledgeUncertain": true});
        if kind == "reassign" {
            let id = recipient.get_untracked();
            if !protocol::id(&id) {
                return;
            }
            command["recipient"] = json!(id);
        }
        mutate_then(
            format!("{}/{kind}", scope.get_value()),
            command,
            busy,
            error,
            move || {
                if let Some(dialog) = dialog.get_untracked() {
                    dialog.close();
                }
                chat.refresh();
            },
        );
    };
    view! {
        <dialog node_ref=dialog aria-label="Resume or reassign" class="k-dialog k-dialog--md workspace-dialog bs-root chat-control-dialog"
            on:close=move |_| { checked.set(false); recipient.set(String::new()); }
            on:cancel=move |event: web_sys::Event| { if busy.get_untracked() { event.prevent_default(); } }>
            <div class="k-dialog__head"><h2 class="k-dialog__title">"Resume or reassign"</h2>
                <form method="dialog"><button type="submit" class="k-icon-btn" aria-label="Close" disabled=busy autofocus><span class="appearance-icon" inner_html=icons.close></span></button></form>
            </div>
            <div class="k-dialog__body"><div class="k-stack">
                <p class="k-field__hint">"Check previous results and effects in the provider. Resuming may resend steps that are not confirmed yet."</p>
                <div class="k-check">
                    <button id=acknowledge.clone() type="button" role="checkbox" class="k-check__box" disabled=busy
                        aria-checked=move || checked.get().to_string() data-state=move || if checked.get() { "checked" } else { "unchecked" }
                        on:click=move |_| checked.update(|value| *value = !*value)>
                        <span class="appearance-icon" hidden=move || !checked.get()><crate::connection_ui::Icon name="check" /></span>
                    </button>
                    <label class="k-check__text" for=acknowledge><span class="k-check__label">"I have checked previous results and effects"</span></label>
                </div>
                <div><button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=disabled on:click=move |_| submit("resume")>"Resume task"</button></div>
                <div class="k-stack" hidden=move || !has_members || row.with(|turn| turn.approvals.iter().any(|approval| approval["state"] == "ready"))>
                    <div class="k-field"><label class="k-field__label" for=member_select.clone()>"New owner"</label>
                        <crate::select::Select name=member_select label="New owner" described_by=None
                            value=Signal::derive(move || recipient.get()) change=Callback::new(move |value| recipient.set(value))
                            disabled=Signal::derive(move || busy.get()) options=Signal::derive(move || options.get_value()) />
                    </div>
                    <div><button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=move || disabled() || recipient.with(String::is_empty)
                        on:click=move |_| submit("reassign")>"Reassign task"</button></div>
                </div>
                <p class="k-field__error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            </div>
            </div>
        </dialog>
    }
}
