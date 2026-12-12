//! The rightmost action in the composer occupies one spot throughout a turn.

use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Voice,
    Send,
    Steer,
    Stop,
    Dictating,
}

pub(super) fn control(
    chat: Chat,
    rows: Memo<Vec<Turn>>,
    recording: RwSignal<&'static str>,
    uploading: RwSignal<bool>,
    config: RwSignal<voice::Config>,
    steer: impl Fn() + 'static,
) -> (impl IntoView, impl IntoView, impl IntoView) {
    let icons = use_context::<Icons>().unwrap_or_default();
    let (voice, dialog, captions) = live_voice::control(chat, rows, recording, uploading, config);
    let (running, stop) = if chat.config.with_value(|config| config.channel) {
        let (running, stop) = rooms::stop(chat, rows, icons.stop);
        (running, stop.into_any())
    } else {
        let target = Memo::new(move |_| {
            chat.target().map(|run| run.id).or_else(|| {
                // The submitted turn can appear before the next dispatch poll.
                rows.with(|rows| {
                    rows.iter()
                        .rev()
                        .find(|row| row.status == "running")
                        .map(|row| row.id.clone())
                })
            })
        });
        let stop = view! {
            <For each=move || target.get() key=String::clone
                children=move |id| queue::cancel_button(chat, id, true) />
        };
        (
            Memo::new(move |_| target.with(Option::is_some)),
            stop.into_any(),
        )
    };
    let action = Memo::new(move |_| {
        match recording.get() {
            "idle" => {}
            state if state.starts_with("live-") => return Action::Voice,
            _ => return Action::Dictating,
        }
        if chat.pending.with(Option::is_some) || chat.busy.get() {
            return Action::Send;
        }
        let draft = chat.draft.with(|text| !text.trim().is_empty())
            || chat.files.with(|files| !files.is_empty());
        match (running.get(), draft) {
            (true, true) if chat.can_steer() => Action::Steer,
            (true, _) => Action::Stop,
            (false, true) => Action::Send,
            (false, false) => Action::Voice,
        }
    });
    let label = move || {
        if chat.busy.get() {
            "Sending..."
        } else if chat.pending.with(Option::is_some) {
            "Retry send"
        } else {
            "Send message"
        }
    };
    let toolbar = view! {
        <span class="composer__primary" hidden=move || action.get() != Action::Voice>{voice}</span>
        <button class="composer__cta composer__cta--send" type="submit"
            aria-label=label title=label hidden=move || action.get() != Action::Send
            disabled=move || action.get() != Action::Send || chat.busy.get() || chat.blocked.get()
                || uploading.get() || chat.config.with_value(|c| c.archived)
                || chat.pending.with(Option::is_none) && !chat.can_send()>
            <span class="step__spin" aria-hidden="true" hidden=move || !chat.busy.get()></span>
            <span class="appearance-icon" aria-hidden="true" inner_html=icons.send hidden=chat.busy></span>
        </button>
        <button class="composer__cta composer__cta--steer" type="button" aria-label="Steer"
            title="Add this message to the current reply (Ctrl/Cmd+Enter)"
            hidden=move || action.get() != Action::Steer
            disabled=move || chat.locked() || uploading.get() || !chat.can_send()
            on:click=move |_| { if action.get_untracked() == Action::Steer { steer(); } }>
            {queue::steer_icon()}
        </button>
        <span class="composer__primary" hidden=move || action.get() != Action::Stop>{stop}</span>
    };
    (toolbar, dialog, captions)
}
