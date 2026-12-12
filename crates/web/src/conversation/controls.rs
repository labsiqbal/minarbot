mod dialogs;
mod slash;

use super::composer_files;
use super::recording::recording_control;
use super::*;
pub(super) use dialogs::edit_dialog;
use dialogs::{goal_chip, mode_form, resume_dialog};
use serde_json::json;

pub(super) fn dialog_open(dialog: NodeRef<leptos::html::Dialog>) {
    if let Some(dialog) = dialog.get_untracked() {
        let _ = dialog.show_modal();
    }
}

pub fn composer(chat: Chat, rows: Memo<Vec<Turn>>) -> impl IntoView {
    let input = NodeRef::<leptos::html::Textarea>::new();
    let file_input = NodeRef::<leptos::html::Input>::new();
    let focus_composer = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "F6"
            && document()
                .query_selector("dialog:modal")
                .ok()
                .flatten()
                .is_none()
        {
            if let Some(input) = input.get_untracked() {
                event.prevent_default();
                let _ = input.focus();
            }
        }
    });
    on_cleanup(move || focus_composer.remove());
    let discard = NodeRef::<leptos::html::Dialog>::new();
    let mode_dialog = NodeRef::<leptos::html::Dialog>::new();
    let mode = RwSignal::new("");
    let prompt = RwSignal::new(String::new());
    let interval = RwSignal::new(5);
    let uploading = RwSignal::new(false);
    let recording = RwSignal::new("idle");
    let voice_config = voice::config();
    let icons = use_context::<Icons>().unwrap_or_default();
    let hidden_agent = chat.config.with_value(|config| {
        config
            .agent
            .as_ref()
            .filter(|agent| agent.hidden)
            .map(|agent| agent.id.clone())
    });
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let restoring = RwSignal::new(String::new());
    let is_hidden = hidden_agent.is_some();
    let label = chat.config.with_value(|c| {
        if c.channel {
            format!(
                "Message #{}",
                c.room
                    .as_ref()
                    .and_then(|room| room.section_name.as_deref())
                    .unwrap_or(&c.name)
            )
        } else {
            format!(
                "Message {}",
                c.agent
                    .as_ref()
                    .map_or(c.name.as_str(), |agent| agent.name.as_str())
            )
        }
    });
    let submit = move |steer| {
        if uploading.get_untracked() || recording.get_untracked() != "idle" {
            return;
        }
        let mut open_swarm_on_send = false;
        if chat.pending.with_untracked(Option::is_none) && !chat.locked() {
            let draft = chat.draft.get_untracked();
            if draft.trim().eq_ignore_ascii_case("/swarm-ui") {
                chat.draft(String::new());
                slash::dispatch_open_swarm();
                return;
            }
            if slash::is_swarm_mode(&draft) {
                open_swarm_on_send = true;
            }
            let mut parts = draft.trim().splitn(2, char::is_whitespace);
            if let Some(command @ ("/goal" | "/loop")) = parts.next() {
                let rest = parts.next().unwrap_or_default().trim_start();
                if command == "/goal" {
                    mode.set("goal");
                    prompt.set(rest.into());
                } else {
                    if !chat.files.with_untracked(Vec::is_empty) {
                        chat.error
                            .set("Remove attachments before scheduling a loop.".into());
                        return;
                    }
                    let mut parts = rest.splitn(2, char::is_whitespace);
                    let minutes = parts.next().and_then(|value| {
                        let multiplier = match value.as_bytes().last() {
                            Some(b'h') => 60,
                            Some(b'd') => 1440,
                            _ => 1,
                        };
                        value
                            .trim_end_matches(['m', 'h', 'd'])
                            .parse::<u32>()
                            .ok()?
                            .checked_mul(multiplier)
                    });
                    let Some(minutes) = minutes.filter(|value| (1..=525_600).contains(value))
                    else {
                        chat.error
                            .set("Enter a loop interval from 1m to 365d.".into());
                        return;
                    };
                    interval.set(minutes);
                    mode.set("loop");
                    prompt.set(parts.next().unwrap_or_default().trim_start().into());
                }
                dialog_open(mode_dialog);
                return;
            }
        }
        if open_swarm_on_send {
            slash::dispatch_open_swarm();
        }
        chat.send(steer);
    };
    let pending_mode = saved(&chat.key("goal-loop"));
    let mode_pending = RwSignal::new(pending_mode);
    if mode_pending.with_untracked(Option::is_some) {
        if let Some(raw) = mode_pending.get_untracked() {
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                if let Some(kind @ ("goal" | "loop")) = value["mode"].as_str() {
                    mode.set(if kind == "goal" { "goal" } else { "loop" });
                }
                prompt.set(
                    value["body"]["target"]
                        .as_str()
                        .or_else(|| value["body"]["prompt"].as_str())
                        .unwrap_or_default()
                        .into(),
                );
            }
        }
        request_animation_frame(move || dialog_open(mode_dialog));
    }
    let slash_index = RwSignal::new(0usize);
    let slash_dismissed = RwSignal::new(None::<String>);
    let slash_commands = Memo::new(move |_| {
        if chat.locked() || chat.pending.with(Option::is_some) {
            return Vec::new();
        }
        let draft = chat.draft.get();
        if slash_dismissed.with(|dismissed| dismissed.as_deref() == Some(draft.as_str())) {
            return Vec::new();
        }
        slash::matching_commands(&draft)
    });
    let apply_slash = Callback::new(move |cmd: slash::SlashCommand| {
        slash_dismissed.set(None);
        slash_index.set(0);
        if cmd.open_ui_only {
            chat.draft(String::new());
            slash::dispatch_open_swarm();
        } else {
            chat.draft(format!("{} ", cmd.name));
        }
        if let Some(el) = input.get_untracked() {
            let _ = el.focus();
        }
    });
    let mention_index = RwSignal::new(0usize);
    let mention_dismissed = RwSignal::new(None::<String>);
    let mentions = Memo::new(move |_| {
        if !chat.config.with_value(|c| c.channel) || chat.locked() {
            return Vec::new();
        }
        let draft = chat.draft.get();
        if mention_dismissed.with(|dismissed| dismissed.as_deref() == Some(draft.as_str())) {
            return Vec::new();
        }
        let Some(query) = draft
            .split_whitespace()
            .last()
            .and_then(|word| word.strip_prefix('@'))
        else {
            return Vec::new();
        };
        if draft.ends_with(char::is_whitespace) {
            return Vec::new();
        }
        let query = query.to_lowercase();
        chat.config.with_value(|c| {
            c.members
                .iter()
                .filter(|member| member.name.to_lowercase().starts_with(&query))
                .map(|m| m.name.clone())
                .collect()
        })
    });
    let apply_mention = move |name: String| {
        let mut draft = chat.draft.get_untracked();
        if let Some(at) = draft.rfind('@') {
            draft.truncate(at + 1);
            draft.push_str(&name);
            draft.push(' ');
            mention_dismissed.set(None);
            mention_index.set(0);
            chat.draft(draft);
        }
        if let Some(input) = input.get_untracked() {
            let _ = input.focus();
        }
    };
    let attachments = Memo::new(move |_| {
        chat.pending
            .with(|pending| {
                pending
                    .as_ref()
                    .and_then(|pending| pending.command.files.clone())
            })
            .unwrap_or_else(|| chat.files.get())
    });
    let file_names = composer_files::names(chat, attachments);
    let (live_control, live_dialog, live_captions) =
        live_voice::control(chat, rows, recording, uploading, voice_config);
    let channel = chat.config.with_value(|config| config.channel);
    let active = Memo::new(move |_| chat.target().map(|run| run.id));
    let value = move || {
        chat.pending
            .with(|pending| pending.as_ref().map(|pending| pending.command.text.clone()))
            .unwrap_or_else(|| chat.draft.get())
    };
    let swarm_active = Signal::derive(move || slash::is_swarm_mode(&value()));
    Effect::new(move |_| {
        let empty = value().is_empty();
        if let Some(element) = input.get() {
            if empty {
                // CSS already supplies the empty editor's height. Measuring it
                // on route mount forces a layout before the first frame.
                let style = element.unchecked_ref::<web_sys::HtmlElement>().style();
                let _ = style.remove_property("height");
                let _ = style.set_property("overflow-y", "hidden");
                return;
            }
            request_animation_frame(move || {
                if let Some(element) = input.try_get_untracked().flatten() {
                    let style = element.unchecked_ref::<web_sys::HtmlElement>().style();
                    let _ = style.set_property("height", "0px");
                    let height = element.scroll_height();
                    let _ = style.set_property("height", &format!("{}px", height.min(200)));
                    let _ = style
                        .set_property("overflow-y", if height > 200 { "auto" } else { "hidden" });
                }
            });
        }
    });
    let send_label = move || {
        if chat.busy.get() {
            "Sending..."
        } else if chat.pending.with(Option::is_some) {
            "Retry send"
        } else if chat.target().is_some() {
            "Queue message"
        } else {
            "Send message"
        }
    };
    view! {
        <footer class="composer-area">
            <div class="composer__inner">
                <div role="alert" class="composer__error" hidden=move || chat.error.with(String::is_empty)>
                    <span class="composer__error-text">{chat.error}</span>
                    <button type="button" class="k-icon-btn composer__error-dismiss" aria-label="Dismiss error" title="Dismiss"
                        on:click=move |_| chat.error.set(String::new())>
                        <span class="appearance-icon" inner_html=icons.close.clone()></span>
                    </button>
                </div>
                <p role="status" class="composer__note" hidden=move || chat.pending.with(Option::is_none) || chat.busy.get()>
                    "Send outcome is uncertain. Retry uses the same request."
                </p>
                <div class="composer__error" hidden=move || !chat.blocked.get()>
                    <p role="alert">"Message recovery data could not be read. Check history before sending."</p>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| dialog_open(discard)>"Discard message recovery"</button>
                </div>
                {hidden_agent.map(|id| {
                    let agent = StoredValue::new(id);
                    let lifecycle = lifecycle.map(|lifecycle| chat.machine().map_or(lifecycle, |machine| lifecycle.on_machine(machine)));
                    view! { <div class="composer__note">"Hidden "
                        <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=move || !restoring.with(String::is_empty) on:click=move |_| {
                            if let Some(lifecycle) = lifecycle {
                                let version = chat.config.with_value(|config| config.agent.as_ref().map_or(0, |agent| agent.visibility_revision));
                                crate::agent_profile::restore(lifecycle, agent, version, restoring);
                            }
                        } >"Restore"</button>
                    </div> }
                })}
                <p class="composer__note" hidden=move || is_hidden || !chat.config.with_value(|c| c.archived)>"Archived"</p>
                <p class="composer__note composer__note--blocked" hidden=move || is_hidden || chat.config.with_value(|c| c.archived) || chat.can_send()>
                    {if chat.config.with_value(|config| config.agent.as_ref().is_some_and(|agent| agent.builtin)) {
                        let target = StoredValue::new(
                            chat.config
                                .with_value(|config| config.agent.as_ref().map(|a| a.id.clone()).unwrap_or_default()),
                        );
                        view! { <button class="k-btn k-btn--sm k-btn--secondary" type="button" on:click=move |_| {
                            if let Some(lifecycle) = lifecycle {
                                lifecycle.edit(chat.machine(), target.get_value());
                            } else {
                                chat.guide_connection.set(true);
                            }
                        }>"Choose AI connection"</button> }.into_any()
                    } else { view! { <a class="k-link" href="/settings/providers">"Connect a provider"</a> }.into_any() }}
                </p>
                {goal_chip(chat)}
                {queue::queued_runs(chat, rows)}
                <Show when=move || chat.context.with(Option::is_some)>
                <div class="k-inline">
                    <span role="status">"Reply context attached"</span>
                    <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=move || chat.locked() on:click=move |_| chat.context.set(None)>"Remove context"</button>
                </div>
                </Show>
                <form class="composer" class:is-multiline=move || value().contains('\n') aria-label="Composer" on:submit=move |event| { event.prevent_default(); submit(false); }
                    on:dragover=move |event: web_sys::DragEvent| {
                        if event.data_transfer().is_some_and(|data| data.types().iter().any(|kind| kind.as_string().as_deref() == Some("Files"))) {
                            event.prevent_default();
                        }
                    }
                    on:drop=move |event: web_sys::DragEvent| {
                        if let Some(list) = event.data_transfer().and_then(|data| data.files()).filter(|list| list.length() != 0) {
                            event.prevent_default(); composer_files::files(chat, list, uploading, file_names);
                        }
                    }>
                    {slash::slash_menu(slash_commands, slash_index, apply_slash)}
                    {composer_files::tiles(chat, attachments, file_names)}
                    <div class="composer__left">
                    <label class="sr-only" for="message">{label.clone()}</label>
                    <textarea node_ref=input class="composer__input" id="message" rows="1" maxlength=MAX_MESSAGE
                        placeholder=move || if chat.config.with_value(|config| config.agent.as_ref().is_some_and(|agent| agent.builtin))
                            && rows.with(Vec::is_empty) { "Describe your work or ask about Minarbot".into() } else { label.clone() }
                        readonly=move || chat.locked()
                        aria-controls=move || {
                            if !slash_commands.with(Vec::is_empty) {
                                Some("composer-slash-menu")
                            } else if !mentions.with(Vec::is_empty) {
                                Some("composer-mentions")
                            } else {
                                None
                            }
                        }
                        aria-expanded=move || {
                            (!slash_commands.with(Vec::is_empty) || !mentions.with(Vec::is_empty))
                                .then_some("true")
                        }
                        aria-activedescendant=move || {
                            let slash_len = slash_commands.with(Vec::len);
                            if slash_len > 0 {
                                return Some(format!("slash-opt-{}", slash_index.get().min(slash_len - 1)));
                            }
                            let len = mentions.with(Vec::len);
                            (len > 0).then(|| format!("mention-opt-{}", mention_index.get().min(len - 1)))
                        }
                        prop:value=value
                        on:input=move |event| {
                            slash_dismissed.set(None);
                            slash_index.set(0);
                            mention_dismissed.set(None);
                            mention_index.set(0);
                            chat.draft(event_target_value(&event));
                        }
                        on:paste=move |event: web_sys::ClipboardEvent| {
                            if let Some(list) = event.clipboard_data().and_then(|data| data.files()).filter(|list| list.length() != 0) {
                                event.prevent_default(); composer_files::files(chat, list, uploading, file_names);
                            }
                        }
                        on:keydown=move |event| {
                            let slash_list = slash_commands.get_untracked();
                            if !slash_list.is_empty() {
                                match event.key().as_str() {
                                    "ArrowDown" => {
                                        event.prevent_default();
                                        slash_index.update(|idx| *idx = (*idx + 1) % slash_list.len());
                                        return;
                                    }
                                    "ArrowUp" => {
                                        event.prevent_default();
                                        slash_index.update(|idx| *idx = (*idx + slash_list.len() - 1) % slash_list.len());
                                        return;
                                    }
                                    "Tab" => {
                                        event.prevent_default();
                                        let idx = slash_index.get_untracked().min(slash_list.len() - 1);
                                        apply_slash.run(slash_list[idx]);
                                        return;
                                    }
                                    "Enter" if !event.shift_key() && !event.is_composing() && event.key_code() != 229 => {
                                        event.prevent_default();
                                        let idx = slash_index.get_untracked().min(slash_list.len() - 1);
                                        apply_slash.run(slash_list[idx]);
                                        return;
                                    }
                                    "Escape" => {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        slash_dismissed.set(Some(chat.draft.get_untracked()));
                                        return;
                                    }
                                    _ => {}
                                }
                            }
                            let list = mentions.get_untracked();
                            if !list.is_empty() {
                                match event.key().as_str() {
                                    "ArrowDown" => {
                                        event.prevent_default();
                                        mention_index.update(|idx| *idx = (*idx + 1) % list.len());
                                        return;
                                    }
                                    "ArrowUp" => {
                                        event.prevent_default();
                                        mention_index.update(|idx| *idx = (*idx + list.len() - 1) % list.len());
                                        return;
                                    }
                                    "Tab" => {
                                        event.prevent_default();
                                        let idx = mention_index.get_untracked().min(list.len() - 1);
                                        apply_mention(list[idx].clone());
                                        return;
                                    }
                                    "Enter" if !event.shift_key() && !event.is_composing() && event.key_code() != 229 => {
                                        event.prevent_default();
                                        let idx = mention_index.get_untracked().min(list.len() - 1);
                                        apply_mention(list[idx].clone());
                                        return;
                                    }
                                    "Escape" => {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        mention_dismissed.set(Some(chat.draft.get_untracked()));
                                        return;
                                    }
                                    _ => {}
                                }
                            }
                            if event.key() == "Enter" && !event.shift_key() && !event.is_composing() && event.key_code() != 229 {
                                event.prevent_default(); submit(event.ctrl_key() || event.meta_key());
                            }
                        } />
                    </div>
                    <div id="composer-mentions" class="composer__mentions" role="listbox" aria-label="Mention room member"
                        hidden=move || mentions.with(Vec::is_empty)>
                        {move || {
                            let list = mentions.get();
                            let len = list.len();
                            list.into_iter().enumerate().map(move |(idx, name)| {
                                let label = name.clone();
                                let selected = move || len > 0 && mention_index.get().min(len - 1) == idx;
                                view! {
                                    <button type="button" role="option"
                                        id=format!("mention-opt-{idx}")
                                        class="k-btn k-btn--sm k-btn--secondary composer__mention-pill"
                                        class:is-active=selected
                                        aria-selected=move || selected().to_string()
                                        on:mouseenter=move |_| mention_index.set(idx)
                                        on:mousedown=move |event: web_sys::MouseEvent| event.prevent_default()
                                        on:click=move |_| apply_mention(name.clone())>
                                        {format!("@{label}")}
                                    </button>
                                }
                            }).collect_view()
                        }}
                    </div>
                    {live_captions}
                    <div class="composer__toolbar">
                        <input node_ref=file_input type="file" multiple hidden on:change=move |_| {
                            if let Some(element) = file_input.get_untracked() {
                                if let Some(list) = element.files() { composer_files::files(chat, list, uploading, file_names); }
                                element.set_value("");
                            }
                        } />
                        <span class="composer__plus-anchor">
                            <button type="button" class="composer__btn" aria-label="Attach conversation file" title="Attach file"
                                disabled=move || chat.locked() || uploading.get() || recording.get() != "idle" || attachments.with(|files| files.len() >= MAX_FILES)
                                on:click=move |_| { if let Some(element) = file_input.get_untracked() { element.click(); } }>
                                <span class="appearance-icon" inner_html=icons.attach></span>
                            </button>
                        </span>
                        {slash::swarm_mode_pill(chat, swarm_active, input)}
                        {channel.then(|| rooms::addressed_member(chat))}
                        <div class="composer__right">
                            <span class="composer__retry" hidden=move || chat.busy.get() || chat.pending.with(Option::is_none)>"Retry send"</span>
                            {recording_control(chat, recording, uploading, file_names, voice_config)}
                            {live_control}
                            <button class="composer__cta" type="submit" aria-label=send_label title=move || if chat.target().is_some_and(|run| run.capabilities.steer) && !chat.busy.get() && chat.pending.with(Option::is_none) { "Queue message. Ctrl+Enter adds it to the current reply." } else { send_label() }
                                hidden=move || active.with(Option::is_some) && value().trim().is_empty() && attachments.with(Vec::is_empty) && chat.pending.with(Option::is_none)
                                disabled=move || chat.busy.get() || chat.blocked.get() || uploading.get() || recording.get() != "idle" || chat.config.with_value(|c| c.archived)
                                    || chat.pending.with(Option::is_none) && (!chat.can_send() || chat.draft.with(|draft| draft.trim().is_empty()) && attachments.with(Vec::is_empty))>
                                <span class="step__spin" aria-hidden="true" hidden=move || !chat.busy.get()></span>
                                <span class="appearance-icon" inner_html=icons.send hidden=chat.busy></span>
                            </button>
                            {if channel { rooms::stop(chat, rows, icons.stop.clone()).into_any() } else {
                                view! { <For each=move || active.get() key=String::clone children=move |id| queue::cancel_button(chat, id, true) /> }.into_any()
                            }}
                        </div>
                    </div>
                </form>
            </div>
            <dialog node_ref=discard class="conversation-dialog k-stack" aria-label="Discard recovery data?">
                <p>"Check history before discarding recovery data. The message may already have been received."</p>
                <form method="dialog" class="k-row-actions">
                    <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                    <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| {
                        if remove(&chat.key("pending")) { chat.blocked.set(false); }
                        else { chat.error.set("Recovery data could not be cleared.".into()); }
                    }>"Discard message recovery"</button>
                </form>
            </dialog>
            {live_dialog}
            {mode_form(chat, mode_dialog, mode, prompt, interval, mode_pending)}
            <p class="composer__foot" hidden=move || chat.focus.with(String::is_empty) && chat.before().is_none()>
                {move || if chat.focus.with(String::is_empty) { "Older messages · 100 per page" } else if channel { "Task family shown" } else { "Selected message shown" }}
            </p>
        </footer>
    }
}

pub fn mutate(path: String, body: Value, busy: RwSignal<bool>, error: RwSignal<String>) {
    mutate_then(path, body, busy, error, || {});
}

pub(super) fn mutate_then(
    path: String,
    mut body: Value,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    complete: impl FnOnce() + 'static,
) {
    if busy.get_untracked() {
        return;
    }
    let key = format!("minarbot:leptos-action:{path}");
    let raw = if let Some(raw) = saved(&key) {
        let Ok(previous) = serde_json::from_str::<Value>(&raw) else {
            error.set("Saved decision could not be read.".into());
            return;
        };
        let Some(id) = previous["id"].as_str().filter(|id| protocol::id(id)) else {
            return;
        };
        body["id"] = json!(id);
        if body != previous {
            error.set("Retry the original request to resolve its outcome.".into());
            return;
        }
        raw
    } else {
        let Some(id) = uuid() else { return };
        body["id"] = json!(id);
        body.to_string()
    };
    if !save(&key, &raw) {
        error.set("Request recovery could not be saved.".into());
        return;
    }
    busy.set(true);
    error.set(String::new());
    leptos::task::spawn_local(async move {
        let result = post::<Value>(&path, &raw).await;
        if busy.is_disposed() {
            return;
        }
        match result {
            Ok(_) => {
                if remove(&key) {
                    complete();
                } else {
                    error.set("Change saved. Recovery data could not be cleared.".into());
                }
            }
            Err(reason) => {
                if reason.definitive {
                    let _ = remove(&key);
                }
                error.set(reason.message);
            }
        }
        busy.set(false);
    });
}

pub fn turn_controls(chat: Chat, row: RwSignal<Turn>, skip: bool) -> impl IntoView {
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let confirm = NodeRef::<leptos::html::Dialog>::new();
    let cancel = NodeRef::<leptos::html::Dialog>::new();
    let scope = StoredValue::new(format!(
        "{}/turns/{}",
        chat.base(),
        row.with_untracked(|turn| turn.id.clone())
    ));
    let questions = Memo::new(move |_| row.with(|turn| turn.questions.clone()));
    let approvals = Memo::new(move |_| row.with(|turn| turn.approvals.clone()));
    let harness = Memo::new(move |_| row.with(|turn| turn.harness_approvals.clone()));
    let icons = use_context::<Icons>().unwrap_or_default();
    let menu = NodeRef::<leptos::html::Details>::new();
    let active = move || {
        row.with(|turn| {
            turn.active()
                && !turn.waiting_for_answer()
                && turn.computer_wait.is_none()
                && turn.dispatch_mode.as_deref() != Some("steer")
                && turn.paused == 0
                && !turn.approvals.iter().any(|approval| {
                    matches!(approval["state"].as_str(), Some("approval" | "ready"))
                })
        })
    };
    let resumable = move || {
        row.with(|turn| {
            !turn.needs_you()
                && turn.computer_wait.is_none()
                && !matches!(turn.status.as_str(), "done" | "cancelled")
                && turn.dispatch_mode.as_deref() != Some("steer")
                && (turn.paused != 0 || matches!(turn.status.as_str(), "failed" | "interrupted"))
        })
    };
    let available =
        move || !chat.config.with_value(|config| config.archived) && (active() || resumable());
    let finished = move || {
        row.with(|turn| {
            matches!(
                turn.status.as_str(),
                "done" | "cancelled" | "failed" | "interrupted"
            )
        })
    };
    let recover = move || {
        let base = scope.get_value();
        ["pause", "resume", "reassign", "cancel"]
            .into_iter()
            .find_map(|action| {
                let path = format!("{base}/{action}");
                let raw = saved(&format!("minarbot:leptos-action:{path}"))?;
                let body = serde_json::from_str::<Value>(&raw).ok()?;
                body["id"].as_str().filter(|id| protocol::id(id))?;
                Some((path, body))
            })
    };
    let retry = Memo::new(move |_| {
        busy.track();
        recover().is_some()
    });
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let close = move || {
        if let Some(menu) = menu.get_untracked() {
            menu.set_open(false);
        }
    };
    view! {
        <div class="turn-extras k-stack" hidden=move || questions.with(Vec::is_empty) && approvals.with(Vec::is_empty) && harness.with(Vec::is_empty)
            && row.with(|turn| turn.guide.as_ref().is_none_or(guide::Actions::is_empty))>
        {move || {
            let mut interactive_and_pending = Vec::new();
            let mut resolved_harness = Vec::new();
            for card in harness
                .get()
                .into_iter()
                .filter(|card| card["id"].as_str().is_some_and(protocol::id))
            {
                if card["kind"] == "form" || card["kind"] == "surface" {
                    interactive_and_pending.push(
                        cards::input(chat, row, scope.get_value(), card).into_any(),
                    );
                } else if card["state"] == "approval" {
                    interactive_and_pending.push(
                        input::approval(chat, row, scope.get_value(), card, true).into_any(),
                    );
                } else {
                    resolved_harness.push(card);
                }
            }
            if !resolved_harness.is_empty() {
                interactive_and_pending.push(
                    input::resolved_approvals(
                        chat,
                        row,
                        scope.get_value(),
                        resolved_harness,
                        true,
                    )
                    .into_any(),
                );
            }
            interactive_and_pending.collect_view()
        }}
        {move || {
            let mut pending_app = Vec::new();
            let mut resolved_app = Vec::new();
            for card in approvals
                .get()
                .into_iter()
                .filter(|card| card["id"].as_str().is_some_and(|id| !id.is_empty() && id.len() <= 500))
            {
                if card["state"] == "approval" {
                    pending_app.push(
                        input::approval(chat, row, scope.get_value(), card, false).into_any(),
                    );
                } else {
                    resolved_app.push(card);
                }
            }
            if !resolved_app.is_empty() {
                pending_app.push(
                    input::resolved_approvals(chat, row, scope.get_value(), resolved_app, false)
                        .into_any(),
                );
            }
            pending_app.collect_view()
        }}
        {guide::actions(chat, row)}
        {move || questions.get().into_iter().filter(|card| card["id"].as_str().is_some_and(protocol::id)).map(|card| input::question(chat, row, scope.get_value(), card)).collect_view()}
        </div>
        <div class="turn-controls" role="group" aria-label="Message actions" hidden=move || !finished() && !available() && !retry.get() && error.with(String::is_empty)>
            {(!skip).then(|| queue::editor(chat, row))}
            {message_actions::checkpoint(chat, row)}
            {answer_actions(chat, row)}
            {message_actions::listen(row)}
            <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=busy hidden=move || !retry.get()
                on:click=move |_| { if let Some((path, body)) = recover() { mutate_then(path, body, busy, error, move || chat.refresh()); } }>"Retry control"</button>
            <button type="button" class="k-btn k-btn--sm k-btn--ghost" hidden=move || !available() || !resumable() || retry.get() disabled=busy
                on:click=move |_| dialog_open(confirm)>
                {move || if row.with(|turn| turn.status == "failed") { "Retry" } else { "Resume" }}
            </button>
            <details class="chat-pilot-menu turn-task-controls" node_ref=menu hidden=move || !available() || retry.get()
                on:keydown=move |event| {
                    if event.key() == "Escape" {
                        event.prevent_default(); close();
                        if let Some(summary) = menu.get_untracked().and_then(|menu| menu.query_selector("summary").ok().flatten())
                            .and_then(|summary| summary.dyn_into::<web_sys::HtmlElement>().ok()) { let _ = summary.focus(); }
                    }
                }>
                <summary role="button" class=move || if resumable() || skip { "k-icon-btn" } else { "k-btn k-btn--sm k-btn--ghost" }
                    aria-label=move || if resumable() { "Recovery actions" } else if skip { "Work log actions" } else { "Task actions" }>
                    <span hidden=move || skip || resumable()>"Task actions"</span>
                    <span class="appearance-icon" hidden=move || skip || resumable() inner_html=icons.chevron></span>
                    <span class="appearance-icon" hidden=move || !skip && !resumable() inner_html=icons.more></span>
                </summary>
                <div class="k-pop task-actions" role="menu">
                    <button type="button" class="k-menu__item" role="menuitem" disabled=busy
                        hidden=move || !resumable() || chat.config.with_value(|config| config.agent.as_ref().is_none_or(|agent| agent.builtin))
                        on:click=move |_| {
                            close();
                            let agent = chat.config.with_value(|config| config.agent.as_ref().map(|agent| agent.id.clone()));
                            if let (Some(lifecycle), Some(agent)) = (lifecycle, agent) {
                                lifecycle.edit(chat.machine(), agent);
                            }
                        }>"Change model"</button>
                    <button type="button" class="k-menu__item" role="menuitem" disabled=busy hidden=move || !available() || !skip && !resumable()
                        on:click=move |_| {
                            close();
                            mutate_then(format!("{}/cancel", scope.get_value()), json!({ "revision": row.with_untracked(|turn| turn.revision), "acknowledgeUncertain": false }), busy, error, move || chat.refresh());
                        }>
                        {move || if resumable() { "Dismiss" } else { "Skip" }}
                    </button>
                    <button type="button" class="k-menu__item" role="menuitem" disabled=busy hidden=move || !active()
                        on:click=move |_| {
                            close();
                            mutate_then(format!("{}/pause", scope.get_value()), json!({"revision": row.with_untracked(|turn| turn.revision)}), busy, error, move || chat.refresh());
                        }>"Pause"</button>
                    <button type="button" class="k-menu__item" disabled=busy hidden=move || !resumable()
                        on:click=move |_| { close(); dialog_open(confirm); }>"Resume task"</button>
                </div>
            </details>
            {move || (!error.with(String::is_empty)).then(|| view! { <p role="alert" class="message-error">{error}</p> })}
            {resume_dialog(chat, row, scope, confirm, busy, error)}
            <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=busy
                hidden=move || skip || chat.config.with_value(|config| config.archived) || row.with(|turn| turn.status != "queued" || chat.queued(turn))
                on:click=move |_| dialog_open(cancel)>
                {move || row.with(|turn| if turn.waiting_for.is_some() { "Cancel task and delegation" } else if turn.paused != 0 || turn.needs_you() { "Cancel task" } else { "Cancel queued task" })}
            </button>
            <dialog class="conversation-dialog" node_ref=cancel aria-label="Stop this task?">
                <form method="dialog" class="k-stack">
                    <p>"Steps already sent may have taken effect."</p>
                    <div class="k-row-actions">
                        <button type="submit" class="k-btn k-btn--secondary">"Cancel"</button>
                        <button type="submit" class="k-btn k-btn--danger" on:click=move |_| {
                            mutate_then(format!("{}/cancel", scope.get_value()), json!({}), busy, error, move || chat.refresh());
                        }>"Stop task"</button>
                    </div>
                </form>
            </dialog>
        </div>
    }
}
