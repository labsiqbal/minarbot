//! A VNC canvas can't summon a phone keyboard. Focus a local editor during
//! the tap and send the committed text over this viewer's control connection.
use leptos::{html::Textarea, prelude::*};

const BACKSPACE: u32 = 0xff08;
const TAB: u32 = 0xff09;
const ENTER: u32 = 0xff0d;
const ESCAPE: u32 = 0xff1b;
// Keep one character before the caret so keyboards that delete without a
// keydown still deliver an input event on an otherwise empty editor.
const SEED: &str = "\u{200b}";

fn keysym(c: char) -> Option<u32> {
    match c {
        '\n' | '\r' => Some(ENTER),
        '\t' => Some(TAB),
        c if c.is_control() => None,
        '\u{20}'..='\u{ff}' => Some(c as u32),
        _ => Some(0x0100_0000 | c as u32),
    }
}

pub(in crate::conversation) fn keyboard(
    send: Callback<u32>,
    enabled: impl Fn() -> bool + Copy + Send + Sync + 'static,
) -> (impl IntoView, impl IntoView) {
    let field = NodeRef::<Textarea>::new();
    let open = RwSignal::new(false);
    let composing = StoredValue::new(false);
    let press = move |key| {
        if enabled() && open.get_untracked() {
            send.try_run(key);
        }
    };
    let clear = move || {
        if let Some(field) = field.get_untracked() {
            field.set_value(SEED);
            let _ = field.set_selection_range(1, 1);
        }
    };
    let close = move || {
        open.set(false);
        if let Some(field) = field.get_untracked() {
            field.set_value("");
            let _ = field.blur();
        }
    };
    Effect::new(move |_| {
        if !enabled() {
            close();
        }
    });
    let commit = move || {
        if let Some(el) = field.get_untracked() {
            let value = el.value();
            clear();
            if value.is_empty() {
                press(BACKSPACE);
            } else {
                for key in value
                    .strip_prefix(SEED)
                    .unwrap_or(&value)
                    .chars()
                    .filter_map(keysym)
                {
                    press(key);
                }
            }
        }
    };
    // A tap on the toolbar keeps the editor focused. Android can leave the
    // last word in the composing range until we commit it ourselves.
    let finish = move || {
        if composing.get_value() {
            composing.set_value(false);
            commit();
        }
    };
    let dismiss = move || {
        finish();
        close();
    };
    let toggle = view! {
        <span class="computer-keys" hidden=move || !enabled()>
            <button class="k-btn k-btn--sm k-btn--secondary" type="button"
                aria-pressed=move || open.get().to_string()
                on:pointerdown=move |e| { if open.get_untracked() { e.prevent_default(); } }
                on:click=move |_| {
                    if open.get_untracked() {
                        dismiss();
                    } else if enabled() {
                        if let Some(el) = field.get_untracked() {
                            clear();
                            let _ = el.set_attribute("autocorrect", "off");
                            let _ = el.focus();
                        }
                    }
                }>"Keyboard"</button>
            <textarea node_ref=field aria-label="Type on remote computer" rows="1" tabindex="-1"
                spellcheck="false" autocomplete="off" autocapitalize="off" inputmode="text"
                on:focus=move |_| open.set(true)
                on:blur=move |_| { open.set(false); composing.set_value(false); clear(); }
                on:compositionstart=move |_| composing.set_value(true)
                on:input=move |_| { if !composing.get_value() { commit(); } }
                on:compositionend=move |_| finish()
                on:keydown=move |e| {
                    e.stop_propagation();
                    if e.is_composing() || composing.get_value() {
                        return;
                    }
                    let key = match e.key().as_str() {
                        "Enter" => ENTER,
                        "Backspace" => BACKSPACE,
                        "Escape" => { e.prevent_default(); close(); return; },
                        _ => return,
                    };
                    e.prevent_default();
                    press(key);
                }
            ></textarea>
        </span>
    };
    let shortcuts = view! {
        <div class="computer-keys__bar" role="group" aria-label="Remote keyboard"
            hidden=move || !open.get() || !enabled()>
            { [("Esc", ESCAPE), ("Tab", TAB), ("Enter", ENTER)].into_iter().map(move |(label, key)| view! {
                <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                    on:pointerdown=move |e| e.prevent_default()
                    on:click=move |_| { finish(); press(key); }>{label}</button>
            }).collect_view() }
            <button type="button" class="k-btn k-btn--sm k-btn--ghost"
                on:pointerdown=move |e| e.prevent_default()
                on:click=move |_| dismiss()>"Hide keyboard"</button>
        </div>
    };
    (toggle, shortcuts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_text_and_controls_as_x11_keysyms() -> Result<(), String> {
        let keys: Vec<_> = "A7@é\t\n\u{0}中🙂".chars().filter_map(keysym).collect();
        if keys != [65, 55, 64, 233, TAB, ENTER, 0x01004e2d, 0x0101f642] {
            return Err(format!("Unexpected keys {keys:?}"));
        }
        Ok(())
    }
}
