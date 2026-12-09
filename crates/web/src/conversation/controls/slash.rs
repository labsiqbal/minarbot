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

pub(super) fn is_swarm_mode(draft: &str) -> bool {
    let trimmed = draft.trim_start();
    trimmed.len() >= 6
        && trimmed[..6].eq_ignore_ascii_case("/swarm")
        && trimmed[6..].chars().next().is_none_or(char::is_whitespace)
}

pub(super) fn strip_swarm_prefix(draft: &str) -> String {
    let trimmed = draft.trim_start();
    if !is_swarm_mode(trimmed) {
        return draft.to_owned();
    }
    let rest = &trimmed[6..];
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
