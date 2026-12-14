use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SlashCommand {
    pub name: &'static str,
    pub description: &'static str,
    pub open_ui_only: bool,
}

const COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/swarm",
        description: "Coordinate specialist agents in parallel with live Swarm UI",
        open_ui_only: false,
    },
    SlashCommand {
        name: "/swarm-ui",
        description: "Open the Swarm Orchestrator sidepanel",
        open_ui_only: true,
    },
];

pub(super) fn matching_commands(draft: &str) -> Vec<SlashCommand> {
    if draft.contains('\n') || draft.contains('\r') {
        return Vec::new();
    }
    let trimmed = draft.trim_start_matches(' ');
    if !trimmed.starts_with('/') || trimmed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let query = trimmed.to_ascii_lowercase();
    COMMANDS
        .iter()
        .copied()
        .filter(|cmd| cmd.name.starts_with(&query))
        .collect()
}

/// The draft after a leading `/swarm` command, or `None` when it does not start with one.
fn swarm_rest(draft: &str) -> Option<&str> {
    crate::text::strip_prefix_ignore_ascii_case(draft.trim_start(), "/swarm")
        .filter(|rest| rest.chars().next().is_none_or(char::is_whitespace))
}

pub(super) fn is_swarm_mode(draft: &str) -> bool {
    swarm_rest(draft).is_some()
}

pub(super) fn strip_swarm_prefix(draft: &str) -> String {
    let Some(rest) = swarm_rest(draft) else {
        return draft.to_owned();
    };
    rest.strip_prefix([' ', '\t', '\n'])
        .unwrap_or(rest)
        .to_owned()
}

pub(super) fn dispatch_open_swarm() {
    if let Ok(event) = web_sys::CustomEvent::new("minarbot:open-swarm") {
        let _ = window().dispatch_event(&event);
    }
}

pub(super) fn slash_menu(
    commands: Memo<Vec<SlashCommand>>,
    active_index: RwSignal<usize>,
    apply: Callback<SlashCommand>,
) -> impl IntoView {
    view! {
        <div
            id="composer-slash-menu"
            class="composer__slash-menu"
            role="listbox"
            aria-label="Slash commands"
            hidden=move || commands.with(Vec::is_empty)
        >
            {move || {
                let list = commands.get();
                let len = list.len();
                list.into_iter()
                    .enumerate()
                    .map(move |(idx, cmd)| {
                        let selected = move || len > 0 && active_index.get().min(len - 1) == idx;
                        view! {
                            <button
                                type="button"
                                role="option"
                                id=format!("slash-opt-{idx}")
                                class="composer__slash-item"
                                class:is-active=selected
                                aria-selected=move || selected().to_string()
                                on:mouseenter=move |_| active_index.set(idx)
                                on:mousedown=move |event: web_sys::MouseEvent| event.prevent_default()
                                on:click=move |_| apply.run(cmd)
                            >
                                <span class="composer__slash-name">{cmd.name}</span>
                                <span class="composer__slash-desc">{cmd.description}</span>
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </div>
    }
}

pub(super) fn swarm_mode_pill(
    chat: Chat,
    active: Signal<bool>,
    input: NodeRef<leptos::html::Textarea>,
) -> impl IntoView {
    view! {
        <div
            class="composer__swarm-pill"
            role="status"
            aria-label="Swarm mode active"
            hidden=move || !active.get()
        >
            <span class="composer__swarm-dot" aria-hidden="true"></span>
            <span class="composer__swarm-label">"Swarm mode"</span>
            <button
                type="button"
                class="composer__swarm-ui"
                title="Open Swarm Orchestrator sidepanel"
                on:click=move |_| dispatch_open_swarm()
            >
                "Swarm UI"
            </button>
            <button
                type="button"
                class="composer__swarm-clear"
                aria-label="Exit Swarm mode"
                title="Exit Swarm mode"
                disabled=move || chat.locked()
                on:click=move |_| {
                    let next = strip_swarm_prefix(&chat.draft.get_untracked());
                    chat.draft(next);
                    if let Some(el) = input.get_untracked() {
                        let _ = el.focus();
                    }
                }
            >
                "×"
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    /// Whether `text` starts with `/swarm` in any case, followed by its end or whitespace,
    /// worked out character by character.
    fn starts_swarm(text: &str) -> bool {
        let mut chars = text.trim_start().chars();
        "/swarm".chars().all(|want| {
            chars
                .next()
                .is_some_and(|got| got.eq_ignore_ascii_case(&want))
        }) && chars.next().is_none_or(char::is_whitespace)
    }

    #[test]
    fn swarm_mode_survives_any_text() -> Result<(), Box<dyn Error>> {
        for base in [
            "/swarm",
            "/swarm go",
            "/SWARM\tgo",
            "ok there",
            "/swarmy",
            "  /swarm x",
        ] {
            for draft in crate::text::tests::variants(base) {
                let swarm = is_swarm_mode(&draft);
                if swarm != starts_swarm(&draft) {
                    return Err(format!("{draft:?}: swarm mode {swarm}").into());
                }
                let rest = strip_swarm_prefix(&draft);
                if !draft.ends_with(&rest) || (swarm && rest.len() > draft.len() - 6) {
                    return Err(format!("{draft:?} stripped to {rest:?}").into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn matches_swarm_slash_commands_only_before_whitespace() -> Result<(), Box<dyn Error>> {
        let all = matching_commands("/");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "/swarm");
        assert_eq!(all[1].name, "/swarm-ui");

        let sw = matching_commands("/sw");
        assert_eq!(sw.len(), 2);

        let ui = matching_commands("/swarm-");
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0].name, "/swarm-ui");
        assert!(ui[0].open_ui_only);

        assert!(matching_commands("/swarm build landing page").is_empty());
        assert!(matching_commands("hello /swarm").is_empty());
        assert!(matching_commands("/goal ship").is_empty());
        assert!(matching_commands("/swarm\nnext").is_empty());
        Ok(())
    }

    #[test]
    fn detects_and_strips_swarm_mode_prefix() -> Result<(), Box<dyn Error>> {
        assert!(is_swarm_mode("/swarm"));
        assert!(is_swarm_mode("/swarm Build landing page"));
        assert!(is_swarm_mode("  /swarm\nBuild page"));
        assert!(!is_swarm_mode("/swarm-ui"));
        assert!(!is_swarm_mode("Run /swarm later"));

        assert_eq!(
            strip_swarm_prefix("/swarm Build landing page"),
            "Build landing page"
        );
        assert_eq!(strip_swarm_prefix("  /swarm"), "");
        assert_eq!(strip_swarm_prefix("normal message"), "normal message");
        Ok(())
    }
}
