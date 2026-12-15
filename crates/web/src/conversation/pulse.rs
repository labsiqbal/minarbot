//! When the side panel reads its data again. Panel data changes when a turn
//! runs, so the panel follows the conversation instead of a short timer: it
//! reads again when the conversation's turns change, when the window comes
//! back, every few seconds while a turn works and about once a minute
//! otherwise, for changes made outside a turn. A closed panel reads nothing,
//! because its readers have no address to read.

use super::*;

/// How often the fallback checks whether a read is due.
const CHECK_MS: u64 = 5_000;
/// The fallback while a turn works: what it changes shows promptly.
const WORKING_MS: f64 = 5_000.0;
/// The fallback while the conversation is idle.
const IDLE_MS: f64 = 60_000.0;

/// Counts the moments the panel's data may have changed. Readers read again
/// when it moves.
#[derive(Clone, Copy)]
pub(super) struct Pulse(ReadSignal<u64>);

/// Whether the fallback read is due `since` milliseconds after the last beat.
fn due(since: f64, working: bool) -> bool {
    since >= if working { WORKING_MS } else { IDLE_MS }
}

/// Starts the conversation's pulse and shares it with the panels below.
pub(super) fn provide(chat: Chat) {
    let count = RwSignal::new(0_u64);
    let last = StoredValue::new(js_sys::Date::now());
    let beat = move || {
        last.set_value(js_sys::Date::now());
        count.update(|n| *n = n.wrapping_add(1));
    };
    Effect::watch(move || chat.changed.get(), move |_, _, _| beat(), false);
    crate::connection_ui::on_visibility(move || {
        if !document().hidden() {
            beat();
        }
    });
    let focus = window_event_listener(leptos::ev::focus, move |_| beat());
    let timer = set_interval_with_handle(
        move || {
            if document().hidden() {
                return;
            }
            let working = chat.turns.try_with_untracked(|rows| {
                rows.as_ref().is_some_and(|r| r.iter().any(Turn::active))
            }) == Some(true)
                || chat.pending.try_with_untracked(Option::is_some) == Some(true);
            if let Some(since) = last.try_get_value() {
                if due(js_sys::Date::now() - since, working) {
                    beat();
                }
            }
        },
        Duration::from_millis(CHECK_MS),
    )
    .ok();
    on_cleanup(move || {
        focus.remove();
        if let Some(timer) = timer {
            timer.clear();
        }
    });
    provide_context(Pulse(count.read_only()));
}

/// Runs `read` on each beat of the conversation's pulse. Boxed, so the
/// generic panel readers share one copy.
pub(super) fn follow(read: Box<dyn Fn()>) {
    if let Some(Pulse(count)) = use_context::<Pulse>() {
        Effect::watch(move || count.get(), move |_, _, _| read(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::{due, CHECK_MS};

    /// Beats in `minutes` of checks with no turn change and no focus.
    fn beats(minutes: u64, working: bool) -> u64 {
        let mut last = 0.0;
        let mut count = 0;
        for tick in 1..=minutes * 60_000 / CHECK_MS {
            let now = (tick * CHECK_MS) as f64;
            if due(now - last, working) {
                last = now;
                count += 1;
            }
        }
        count
    }

    #[test]
    fn an_idle_conversation_reads_about_once_a_minute() -> Result<(), String> {
        // Each beat reads every open panel endpoint once; the 5 second
        // timer it replaces read them 12 times a minute.
        match beats(10, false) {
            10 => Ok(()),
            other => Err(format!("{other} beats in ten idle minutes")),
        }
    }

    #[test]
    fn a_working_turn_reads_every_few_seconds() -> Result<(), String> {
        match beats(1, true) {
            12 => Ok(()),
            other => Err(format!("{other} beats in a working minute")),
        }
    }

    #[test]
    fn a_recent_beat_postpones_the_fallback() -> Result<(), String> {
        if due(59_000.0, false) || !due(60_000.0, false) || due(4_999.0, true) {
            return Err("the fallback ignores the last beat".into());
        }
        Ok(())
    }
}
