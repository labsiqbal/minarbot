//! The rightmost action in the composer occupies one spot throughout a turn.

use super::*;
use std::time::Duration;

/// How long after Send the Stop that takes its place ignores activation.
const AFTER_SEND_MS: f64 = 1500.0;
/// How long a Stop that has just appeared ignores activation.
const AFTER_SHOWN_MS: f64 = 500.0;

/// Milliseconds the Stop button shown at `shown` waits before it accepts activation, when
/// the owner pressed Send at `sent`. Stop appears where Send was, so the second click of a
/// double click, or a click meant for Send, would otherwise stop the turn just sent.
fn stop_wait(sent: Option<f64>, shown: f64) -> f64 {
    sent.map_or(0.0, |sent| {
        ((sent + AFTER_SEND_MS).max(shown + AFTER_SHOWN_MS) - shown).max(0.0)
    })
}

/// Holds Stop back while it takes Send's place: false from the moment it appears after a
/// send until [`stop_wait`] has passed.
fn stop_ready(chat: Chat, action: Memo<Action>, ready: RwSignal<bool>) {
    let sent = StoredValue::new(None::<f64>);
    let generation = StoredValue::new(0_u32);
    Effect::new(move |was_busy: Option<bool>| {
        let busy = chat.busy.get();
        if busy && was_busy != Some(true) {
            sent.set_value(Some(js_sys::Date::now()));
        }
        busy
    });
    Effect::new(move |was: Option<Action>| {
        let now = action.get();
        if now == Action::Stop && was != Some(Action::Stop) {
            // Only the first Stop after a send waits; the turn may show up a poll later.
            let wait = stop_wait(sent.get_value(), js_sys::Date::now());
            sent.set_value(None);
            if wait > 0.0 {
                generation.update_value(|n| *n = n.wrapping_add(1));
                let current = generation.get_value();
                ready.set(false);
                set_timeout(
                    move || {
                        if generation.try_get_value() == Some(current) {
                            ready.try_set(true);
                        }
                    },
                    Duration::from_millis(wait as u64),
                );
            }
        } else if now != Action::Stop {
            ready.set(true);
        }
        now
    });
}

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
    let ready = RwSignal::new(true);
    let (running, stop) = if chat.config.with_value(|config| config.channel) {
        let (running, stop) = rooms::stop(chat, rows, icons.stop, ready.into());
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
                children=move |id| queue::cancel_button(chat, id, true, ready.into()) />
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
    stop_ready(chat, action, ready);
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

#[cfg(test)]
mod tests {
    use super::stop_wait;

    #[test]
    fn stop_waits_after_a_send_then_accepts_clicks() -> Result<(), String> {
        for (sent, shown, want) in [
            // No send: Stop works at once.
            (None, 5000.0, 0.0),
            // A quick reply: Stop holds until 1.5 s after Send.
            (Some(1000.0), 1250.0, 1250.0),
            (Some(1000.0), 1800.0, 700.0),
            // A slow reply: Stop still holds briefly once it appears.
            (Some(1000.0), 2400.0, 500.0),
            (Some(1000.0), 9000.0, 500.0),
        ] {
            let got = stop_wait(sent, shown);
            if (got - want).abs() > f64::EPSILON {
                return Err(format!(
                    "sent {sent:?}, shown {shown}: waited {got}, want {want}"
                ));
            }
        }
        Ok(())
    }
}
