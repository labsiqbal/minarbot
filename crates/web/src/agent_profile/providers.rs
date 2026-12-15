use super::validation::Model;
use super::*;
use crate::connection_ui as ui;

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Models {
    pub models: Vec<String>,
    #[serde(default)]
    pub catalog: Vec<Model>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderInstance {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    #[serde(default)]
    pub models: Vec<Model>,
    #[serde(default)]
    pub model_ids: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub auth: Option<AuthStatus>,
    #[serde(default)]
    pub status: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct AuthStatus {
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
pub(super) struct ProviderInstances {
    pub providers: Vec<ProviderInstance>,
    /// Why this machine cannot run Sandboxed agents, if it cannot.
    #[serde(default, rename = "sandboxUnavailable")]
    pub sandbox_unavailable: Option<String>,
}

pub(super) fn provider_options(data: &ProviderInstances) -> Vec<(String, String, bool, String)> {
    data.providers
        .iter()
        .map(|provider| {
            let ready = provider.enabled
                && provider.installed
                && match provider.kind.as_str() {
                    "pi" | "opencode" | "qwen" | "antigravity" => provider
                        .auth
                        .as_ref()
                        .is_none_or(|auth| auth.status != "unauthenticated"),
                    _ => provider
                        .auth
                        .as_ref()
                        .is_some_and(|auth| auth.status == "authenticated"),
                };
            let reason = if !provider.enabled {
                "Disabled".into()
            } else if !provider.installed {
                "Not installed".into()
            } else if !ready {
                provider
                    .auth
                    .as_ref()
                    .and_then(|auth| auth.reason.clone())
                    .unwrap_or_else(|| "Not authenticated".into())
            } else {
                String::new()
            };
            (
                provider.id.clone(),
                provider.display_name.clone(),
                ready,
                reason,
            )
        })
        .collect()
}

pub(super) fn catalog_options(data: &Models) -> Vec<(String, String)> {
    data.models
        .iter()
        .map(|id| {
            let label = data
                .catalog
                .iter()
                .find(|item| item.id == *id)
                .map_or(id, |item| &item.label)
                .clone();
            (id.clone(), label)
        })
        .collect()
}

pub(super) fn recommended_model(data: &Models) -> Option<String> {
    data.catalog
        .iter()
        .find(|model| model.default)
        .map(|model| model.id.clone())
        .or_else(|| data.models.first().cloned())
}

/// Polls `/api/agents` after `Draft with AI` creates an agent until `edit_profile`
/// bumps its revision and the setup turn settles, then refreshes the sidebar and
/// active conversation view.
pub(super) fn watch_draft_updates(lifecycle: Lifecycle) {
    Effect::new(move |_| {
        let Some((id, initial_revision)) = lifecycle.drafting.get() else {
            return;
        };
        let poll = std::rc::Rc::new(std::cell::RefCell::new(None::<Box<dyn Fn(u32)>>));
        let poll_ref = poll.clone();
        *poll.borrow_mut() = Some(Box::new(move |attempt: u32| {
            if attempt >= 80
                || lifecycle.drafting.try_get_untracked().flatten().as_ref()
                    != Some(&(id.clone(), initial_revision))
            {
                return;
            }
            let id = id.clone();
            let poll_next = poll_ref.clone();
            spawn_local(async move {
                let updated = match api::read::<Directory>(&lifecycle.api("/api/agents")).await {
                    Ok(data) => {
                        let changed = data
                            .agents
                            .iter()
                            .find(|agent| agent.id == id)
                            .is_some_and(|agent| agent.revision > initial_revision);
                        if changed {
                            lifecycle.directory.try_set(Some(Ok(data)));
                            lifecycle.refresh_machines();
                        }
                        changed
                    }
                    Err(_) => false,
                };
                if updated {
                    let active =
                        api::read::<Value>(&lifecycle.api(&format!("/api/turns/{id}/inspect")))
                            .await
                            .ok()
                            .is_some_and(|turn| {
                                matches!(turn["status"].as_str(), Some("queued" | "running"))
                            });
                    if !active {
                        lifecycle.drafting.try_set(None);
                        if lifecycle.current(&id) {
                            lifecycle.refresh(&id, true);
                        }
                        return;
                    }
                }
                set_timeout(
                    move || {
                        if let Some(next) = poll_next.borrow().as_ref() {
                            next(attempt + 1);
                        }
                    },
                    std::time::Duration::from_millis(1500),
                );
            });
        }));
        set_timeout(
            move || {
                if let Some(start) = poll.borrow().as_ref() {
                    start(0);
                }
            },
            std::time::Duration::from_millis(1500),
        );
    });
}

#[component]
pub(super) fn Text(
    id: &'static str,
    #[prop(into)] label: Signal<String>,
    value: RwSignal<String>,
    #[prop(into)] locked: Signal<bool>,
    #[prop(default = 160)] max: u32,
    #[prop(optional, into)] optional: Signal<bool>,
    #[prop(optional, into)] required: Signal<bool>,
    #[prop(optional, into)] placeholder: Signal<String>,
    #[prop(optional)] changed: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <div class="k-field">
            <label class="k-field__label" for=id>{label}
              <span class="k-field__optional" hidden=move || !optional.get()>"Optional"</span></label>
            <input id=id name=id type="text" class="k-input" autofocus=id == "name" prop:value=value readonly=locked maxlength=max
              required=move || required.get() placeholder=move || placeholder.get() autocomplete="off"
              on:input=move |event| {
                  value.set(event_target_value(&event));
                  if let Some(changed) = changed { changed.run(()); }
              } />
        </div>
    }
}

/// A provider's models as a dropdown, or a text field while the provider
/// lists none. A saved model missing from the list stays selectable.
#[component]
pub(super) fn ModelSelect(
    id: &'static str,
    #[prop(into)] label: Signal<String>,
    value: RwSignal<String>,
    #[prop(into)] locked: Signal<bool>,
    #[prop(into)] catalog: Signal<Vec<(String, String)>>,
    #[prop(optional, into)] required: Signal<bool>,
    #[prop(optional, into)] optional: Signal<bool>,
    #[prop(into)] placeholder: Signal<String>,
    #[prop(optional)] changed: Option<Callback<()>>,
) -> impl IntoView {
    let changed = Callback::new(move |()| {
        if let Some(changed) = changed {
            changed.run(());
        }
    });
    view! {
        <Show when=move || !catalog.with(Vec::is_empty)
            fallback=move || view! { <Text id label value locked required optional placeholder changed=changed /> }>
            <div class="k-field">
                <label class="k-field__label" for=id>{label}
                  <span class="k-field__optional" hidden=move || !optional.get()>"Optional"</span></label>
                <span class="connection-select">
                    <select id=id name=id class="k-input" required=move || required.get() disabled=locked prop:value=move || value.get()
                      on:change=move |event| { value.set(event_target_value(&event)); changed.run(()); }>
                        <option value="">{move || placeholder.get()}</option>
                        {move || {
                            let current = value.get();
                            (!current.is_empty() && !catalog.with(|catalog| catalog.iter().any(|(id, _)| *id == current)))
                                .then(|| view! { <option value=current.clone() selected>{current.clone()}</option> })
                        }}
                        {move || catalog.get().into_iter().map(|(id, label)| {
                            let selected = id.clone();
                            view! { <option value=id prop:selected=move || value.with(|value| *value == selected)>{label}</option> }
                        }).collect_view()}
                    </select>
                    <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                </span>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(
        kind: &str,
        status: &str,
    ) -> Result<Vec<(String, String, bool, String)>, serde_json::Error> {
        let data: ProviderInstances = serde_json::from_value(serde_json::json!({
            "providers": [{
                "id": kind, "displayName": kind, "kind": kind,
                "enabled": true, "installed": true,
                "auth": { "status": status },
            }],
        }))?;
        Ok(provider_options(&data))
    }

    fn ready(kind: &str, status: &str) -> Result<bool, serde_json::Error> {
        Ok(options(kind, status)?.iter().all(|(_, _, ready, _)| *ready))
    }

    #[test]
    fn antigravity_stays_selectable_when_its_sign_in_check_is_inconclusive(
    ) -> Result<(), serde_json::Error> {
        assert!(ready("antigravity", "authenticated")?);
        assert!(ready("antigravity", "unknown")?);
        assert!(!ready("antigravity", "unauthenticated")?);
        assert!(!ready("codex", "unknown")?);
        assert!(ready("codex", "authenticated")?);
        Ok(())
    }
}
