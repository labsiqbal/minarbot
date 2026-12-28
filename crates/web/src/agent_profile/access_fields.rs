//! What an agent's commands can reach: the Sandboxed environment, and whether
//! its shell uses this machine.

use super::permission_fields::effective_ui_permission_mode;
use super::providers::ProviderInstances;
use super::swarm_fields::blocked_switch_row;
use super::*;
use crate::connection_ui::Query;

/// What the switch means for commands, in either position.
fn shell_hint(host: bool, bypass: bool, engine: &str) -> String {
    let own_shell = match engine {
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "qwen" => "Qwen Code",
        _ => "",
    };
    let mut hint = if host {
        "Commands run as you: they can change or delete your files, use your sign-ins (git, gh, SSH) and reach the network.".to_owned()
    } else {
        "Commands run in a sandbox without your sign-ins or network. A command outside it asks you first, in every permission mode.".to_owned()
    };
    if host && bypass {
        hint.push_str(" With Bypass, none of them asks first.");
    }
    match (host, engine) {
        (true, _) if !own_shell.is_empty() => hint.push_str(&format!(
            " {own_shell}'s own shell keeps a separate home; your sign-ins work in Minarbot's run_shell."
        )),
        (false, "antigravity" | "qwen") => hint.push_str(&format!(
            " {own_shell} decides which of its own shell commands to ask about, so some can run on this machine without a card."
        )),
        (false, "codex") => {
            hint.push_str(" Codex's own sandbox can still read files on this machine.");
        }
        _ => {}
    }
    hint
}

#[allow(clippy::too_many_arguments)]
pub(super) fn access_fields(
    sandboxed: RwSignal<bool>,
    host_shell: RwSignal<bool>,
    model_options: RwSignal<Value>,
    provider_instance: RwSignal<String>,
    instances: Query<ProviderInstances>,
    locked: Signal<bool>,
    clear_error: Callback<()>,
) -> impl IntoView {
    let sandbox_unavailable = Signal::derive(move || {
        instances.data.with(|data| {
            data.as_ref()
                .and_then(|data| data.sandbox_unavailable.clone())
        })
    });
    let shell_blocked = Signal::derive(move || {
        sandboxed
            .get()
            .then(|| "Not available in a Sandboxed environment.".to_owned())
    });
    let shell_on = Signal::derive(move || host_shell.get() && !sandboxed.get());
    let hint = move || {
        let id = provider_instance.get();
        let engine = instances.data.with(|data| {
            data.as_ref()
                .and_then(|data| data.providers.iter().find(|provider| provider.id == id))
                .map(|provider| provider.kind.clone())
                .unwrap_or_default()
        });
        let bypass = model_options.with(effective_ui_permission_mode) == "bypass";
        shell_hint(shell_on.get(), bypass, &engine)
    };
    view! {
        <div class="k-stack">
            <Card>{blocked_switch_row("Sandboxed environment", sandboxed.into(), locked, sandbox_unavailable, Callback::new(move |value| { sandboxed.set(value); clear_error.run(()); }))}</Card>
            <Show when=move || sandbox_unavailable.with(Option::is_none)>
                <p class="k-field__hint">"Runs in a private home and OS sandbox, hiding personal files and confining network traffic. On macOS it is enforced with Seatbelt: file names and sizes outside the sandbox stay visible (contents do not), and local dev servers are not supported in Sandboxed mode."</p>
            </Show>
        </div>
        <div class="k-stack">
            <Card>{blocked_switch_row("Shell uses this machine", shell_on, locked, shell_blocked, Callback::new(move |value| { host_shell.set(value); clear_error.run(()); }))}</Card>
            <Show when=move || !sandboxed.get()>
                {move || if shell_on.get() {
                    view! { <Alert tone="warn">{hint}</Alert> }.into_any()
                } else {
                    view! { <p class="k-field__hint">{hint}</p> }.into_any()
                }}
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::shell_hint;

    #[test]
    fn the_shell_hint_names_the_risk_and_what_an_engine_cannot_follow() -> Result<(), String> {
        for (host, bypass, engine, expected) in [
            (
                false,
                true,
                "claude",
                "asks you first, in every permission mode.",
            ),
            (false, true, "qwen", "without a card."),
            (false, true, "antigravity", "without a card."),
            (false, true, "codex", "can still read files"),
            (true, true, "claude", "none of them asks first."),
            (true, false, "claude", "reach the network."),
            (true, false, "opencode", "Minarbot's run_shell."),
        ] {
            let hint = shell_hint(host, bypass, engine);
            if !hint.contains(expected) {
                return Err(format!("{engine} host={host} bypass={bypass}: {hint}"));
            }
        }
        if shell_hint(true, false, "claude").contains("Bypass") {
            return Err("Ask mode warned about Bypass".into());
        }
        Ok(())
    }
}
