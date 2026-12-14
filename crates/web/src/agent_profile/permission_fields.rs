use super::providers::ProviderInstances;
use super::*;
use crate::connection_ui::{self as ui, Query};

pub(super) fn default_model_options() -> Value {
    json!({ "permissionMode": "bypass" })
}

pub(super) fn reset_provider_options(opts: &mut Value) {
    // Minarbot applies this permission to the agent across providers.
    let mode = opts
        .get("permissionMode")
        .or_else(|| opts.get("permission_mode"));
    *opts = json!({ "permissionMode": mode });
    ensure_default_permission_mode(opts);
}

pub(super) fn effective_ui_permission_mode(opts: &Value) -> &'static str {
    match opts.get("permissionMode").and_then(Value::as_str) {
        Some("ask" | "default" | "supervised") => "ask",
        Some("auto_edits" | "accept-edits") => "auto_edits",
        // "bypass", "turbo", empty, or unset default to "bypass".
        _ => "bypass",
    }
}

pub(super) fn ensure_default_permission_mode(opts: &mut Value) {
    let Some(map) = opts.as_object_mut() else {
        *opts = default_model_options();
        return;
    };
    let missing = map
        .get("permissionMode")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .is_empty();
    if missing {
        map.insert("permissionMode".into(), json!("bypass"));
    }
}

pub(super) fn set_agent_permission_mode(opts: &mut Value, selected: &str) {
    let normalized = match selected {
        "ask" | "default" | "supervised" => "ask",
        "auto_edits" | "accept-edits" => "auto_edits",
        _ => "bypass",
    };
    if !opts.is_object() {
        *opts = json!({});
    }
    opts["permissionMode"] = json!(normalized);
}

fn contains_antigravity_marker(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.contains("antigravity") || lower.contains("agy")
}

pub(super) fn is_antigravity_provider(
    provider_id: &str,
    instances: &Option<ProviderInstances>,
) -> bool {
    let trimmed = provider_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(instances) = instances {
        if let Some(provider) = instances.providers.iter().find(|p| p.id == trimmed) {
            let kind = provider.kind.trim();
            if kind.eq_ignore_ascii_case("antigravity")
                || kind.eq_ignore_ascii_case("agy")
                || contains_antigravity_marker(&provider.id)
                || contains_antigravity_marker(&provider.display_name)
            {
                return true;
            }
            return false;
        }
    }
    contains_antigravity_marker(trimmed)
}

pub(super) fn bypass_option_label(is_antigravity: bool) -> &'static str {
    if is_antigravity {
        "Turbo mode (auto-approve all)"
    } else {
        "Bypass all permissions (Default)"
    }
}

pub(super) fn permission_mode_hint(mode: &str) -> &'static str {
    match mode {
        "auto_edits" => {
            "Approves workspace edits automatically and asks before sensitive commands or network access."
        }
        "ask" => {
            "Shows an approval prompt in chat before sensitive commands, network access, or external tools."
        }
        _ => "The agent can run commands and may change files outside its workspace without asking you.",
    }
}

pub(super) fn effective_swarm_ui_permission_mode(opts: &Value) -> &'static str {
    match opts.get("permissionMode").and_then(Value::as_str) {
        None | Some("" | "inherit") => "",
        Some("bypass" | "turbo") => "bypass",
        Some("auto_edits" | "accept-edits") => "auto_edits",
        Some("ask" | "default" | "supervised") => "ask",
        Some(_) => "",
    }
}

pub(super) fn set_swarm_permission_mode(opts: &mut Value, selected: &str) {
    if !opts.is_object() {
        *opts = json!({});
    }
    match selected {
        "" | "inherit" => {
            if let Some(map) = opts.as_object_mut() {
                map.remove("permissionMode");
            }
        }
        "auto_edits" | "accept-edits" => {
            opts["permissionMode"] = json!("auto_edits");
        }
        "ask" | "default" | "supervised" => {
            opts["permissionMode"] = json!("ask");
        }
        "bypass" | "turbo" => {
            opts["permissionMode"] = json!("bypass");
        }
        _ => {
            if let Some(map) = opts.as_object_mut() {
                map.remove("permissionMode");
            }
        }
    }
}

pub(super) fn normalize_swarm_model_options(mut opts: Value) -> Value {
    let Some(map) = opts.as_object_mut() else {
        return json!({});
    };
    let should_inherit = matches!(
        map.get("permissionMode").and_then(Value::as_str),
        Some("" | "inherit")
    );
    if should_inherit {
        map.remove("permissionMode");
    }
    opts
}

pub(super) fn agent_permission_field(
    model_options: RwSignal<Value>,
    provider_instance: RwSignal<String>,
    instances: Query<ProviderInstances>,
    instance_options: Signal<Vec<(String, String, bool, String)>>,
    locked: Signal<bool>,
    clear_error: Callback<()>,
) -> impl IntoView {
    let is_agy = Signal::derive(move || {
        let pid = provider_instance.get();
        instances.data.with(|data| {
            if is_antigravity_provider(&pid, data) {
                return true;
            }
            instance_options.with(|opts| {
                opts.iter()
                    .find(|(id, _, _, _)| *id == pid)
                    .is_some_and(|(_, label, _, _)| contains_antigravity_marker(label))
            })
        })
    });
    view! {
        <ui::Field label="Permission access" name="permission-mode">
            <span class="connection-select">
                <select
                    id="permission-mode"
                    name="permissionMode"
                    class="k-input k-select"
                    aria-label="Permission access"
                    disabled=locked
                    prop:value=move || model_options.with(effective_ui_permission_mode).to_owned()
                    on:change=move |event| {
                        let value = event_target_value(&event);
                        model_options.update(|opts| set_agent_permission_mode(opts, &value));
                        clear_error.run(());
                    }
                >
                    <option
                        value="bypass"
                        prop:selected=move || model_options.with(effective_ui_permission_mode) == "bypass"
                    >
                        {move || bypass_option_label(is_agy.get())}
                    </option>
                    <option
                        value="auto_edits"
                        prop:selected=move || model_options.with(effective_ui_permission_mode) == "auto_edits"
                    >
                        "Auto-approve workspace edits"
                    </option>
                    <option
                        value="ask"
                        prop:selected=move || model_options.with(effective_ui_permission_mode) == "ask"
                    >
                        "Ask before sensitive actions"
                    </option>
                </select>
                <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
            </span>
            <span class="k-field__hint">
                {move || model_options.with(|opts| permission_mode_hint(effective_ui_permission_mode(opts)))}
            </span>
        </ui::Field>
    }
}

pub(super) fn swarm_permission_field(
    swarm_model_options: RwSignal<Value>,
    locked: Signal<bool>,
    clear_error: Callback<()>,
) -> impl IntoView {
    view! {
        <ui::Field label="Subagent permissions" name="swarm-permission-mode">
            <span class="connection-select">
                <select
                    id="swarm-permission-mode"
                    name="swarmPermissionMode"
                    class="k-input k-select"
                    aria-label="Subagent permissions"
                    disabled=locked
                    prop:value=move || swarm_model_options.with(effective_swarm_ui_permission_mode).to_owned()
                    on:change=move |event| {
                        let value = event_target_value(&event);
                        swarm_model_options.update(|opts| set_swarm_permission_mode(opts, &value));
                        clear_error.run(());
                    }
                >
                    <option
                        value=""
                        prop:selected=move || swarm_model_options.with(effective_swarm_ui_permission_mode).is_empty()
                    >
                        "Follow orchestrator agent (Default)"
                    </option>
                    <option
                        value="bypass"
                        prop:selected=move || swarm_model_options.with(effective_swarm_ui_permission_mode) == "bypass"
                    >
                        "Bypass all permissions / Turbo mode"
                    </option>
                    <option
                        value="auto_edits"
                        prop:selected=move || swarm_model_options.with(effective_swarm_ui_permission_mode) == "auto_edits"
                    >
                        "Auto-approve workspace edits"
                    </option>
                    <option
                        value="ask"
                        prop:selected=move || swarm_model_options.with(effective_swarm_ui_permission_mode) == "ask"
                    >
                        "Strict (block actions requiring approval)"
                    </option>
                </select>
                <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
            </span>
            <span class="k-field__hint">
                "Subagents inherit the orchestrator's permission level (or per-task setup) so parallel runs don't trigger approval popups."
            </span>
        </ui::Field>
    }
}

#[cfg(test)]
mod tests {
    use super::super::providers::ProviderInstance;
    use super::*;

    fn sample_instance(id: &str, display_name: &str, kind: &str) -> ProviderInstance {
        ProviderInstance {
            id: id.into(),
            display_name: display_name.into(),
            kind: kind.into(),
            models: Vec::new(),
            model_ids: Vec::new(),
            enabled: true,
            installed: true,
            auth: None,
            status: "ready".into(),
        }
    }

    #[test]
    fn changing_provider_keeps_only_the_agents_permission() -> Result<(), String> {
        for mode in [
            "ask",
            "auto_edits",
            "bypass",
            "supervised",
            "accept-edits",
            "turbo",
        ] {
            let mut opts =
                json!({"permissionMode": mode, "reasoningEffort": "high", "fastMode": true});
            reset_provider_options(&mut opts);
            if opts != json!({"permissionMode": mode}) {
                return Err(format!("provider change with {mode} left {opts}"));
            }
        }
        let mut legacy = json!({"permission_mode": "ask"});
        reset_provider_options(&mut legacy);
        if legacy != json!({"permissionMode": "ask"}) {
            return Err(format!("lost legacy permission: {legacy}"));
        }
        let mut unset = json!({"reasoningEffort": "medium"});
        reset_provider_options(&mut unset);
        if unset != default_model_options() {
            return Err(format!("unexpected default: {unset}"));
        }
        Ok(())
    }

    #[test]
    fn default_permission_mode_is_bypass_and_persists_explicitly() -> Result<(), String> {
        for raw in [
            json!({}),
            Value::Null,
            json!({"permissionMode": ""}),
            json!({"permissionMode": "bypass"}),
            json!({"permissionMode": "turbo"}),
            json!({"permissionMode": "unknown-mode"}),
        ] {
            if effective_ui_permission_mode(&raw) != "bypass" {
                return Err(format!("expected bypass for {raw}"));
            }
        }
        for ask in [
            json!({"permissionMode": "ask"}),
            json!({"permissionMode": "default"}),
            json!({"permissionMode": "supervised"}),
        ] {
            if effective_ui_permission_mode(&ask) != "ask" {
                return Err(format!("expected ask for {ask}"));
            }
        }
        for auto_edits in [
            json!({"permissionMode": "auto_edits"}),
            json!({"permissionMode": "accept-edits"}),
        ] {
            if effective_ui_permission_mode(&auto_edits) != "auto_edits" {
                return Err(format!("expected auto_edits for {auto_edits}"));
            }
        }

        let mut opts = json!({"effort": "high"});
        ensure_default_permission_mode(&mut opts);
        if opts["permissionMode"].as_str() != Some("bypass")
            || opts["effort"].as_str() != Some("high")
        {
            return Err(format!("expected explicit bypass injected into {opts}"));
        }

        let mut explicit_ask = json!({"permissionMode": "ask"});
        ensure_default_permission_mode(&mut explicit_ask);
        if explicit_ask["permissionMode"].as_str() != Some("ask") {
            return Err("ensure_default_permission_mode overwrote ask".into());
        }
        Ok(())
    }

    #[test]
    fn antigravity_turbo_label_detection() -> Result<(), String> {
        let instances = Some(ProviderInstances {
            providers: vec![
                sample_instance("claude-main", "Claude Code", "claude"),
                sample_instance("codex-main", "Codex CLI", "codex"),
                sample_instance("primary-ide", "Google Antigravity", "antigravity"),
                sample_instance("agy-work", "Work IDE", "custom"),
            ],
            sandbox_unavailable: None,
        });

        if is_antigravity_provider("claude-main", &instances) {
            return Err("claude-main should not be detected as Antigravity".into());
        }
        if is_antigravity_provider("codex-main", &instances) {
            return Err("codex-main should not be detected as Antigravity".into());
        }
        if !is_antigravity_provider("primary-ide", &instances) {
            return Err("antigravity kind should be detected as Antigravity".into());
        }
        if !is_antigravity_provider("agy-work", &instances) {
            return Err("agy id should be detected as Antigravity".into());
        }
        if !is_antigravity_provider("antigravity-local", &None) {
            return Err("fallback id check should detect antigravity-local".into());
        }
        if bypass_option_label(true) != "Turbo mode (auto-approve all)" {
            return Err("expected Turbo mode label for Antigravity".into());
        }
        if bypass_option_label(false) != "Bypass all permissions (Default)" {
            return Err("expected Bypass all permissions label for non-Antigravity".into());
        }
        Ok(())
    }

    #[test]
    fn swarm_inherit_permission_serialization() -> Result<(), String> {
        let mut opts = json!({"effort": "high"});
        if !effective_swarm_ui_permission_mode(&opts).is_empty() {
            return Err("missing permissionMode should map to inherit empty value".into());
        }

        set_swarm_permission_mode(&mut opts, "bypass");
        if opts["permissionMode"].as_str() != Some("bypass")
            || effective_swarm_ui_permission_mode(&opts) != "bypass"
        {
            return Err(format!("expected bypass in swarm opts, got {opts}"));
        }

        set_swarm_permission_mode(&mut opts, "inherit");
        if opts.get("permissionMode").is_some() || opts["effort"].as_str() != Some("high") {
            return Err(format!(
                "inherit should remove permissionMode while keeping effort: {opts}"
            ));
        }

        let normalized =
            normalize_swarm_model_options(json!({"effort": "medium", "permissionMode": "inherit"}));
        if normalized.get("permissionMode").is_some()
            || normalized["effort"].as_str() != Some("medium")
        {
            return Err(format!(
                "normalize_swarm_model_options did not strip inherit: {normalized}"
            ));
        }
        Ok(())
    }
}
