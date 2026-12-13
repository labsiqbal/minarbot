//! Pick the installation that owns a Settings page. Keep the target in the
//! URL so reloading an open form never silently switches it to this device.
use super::{target_url, Scope, SettingsRoute};
use crate::{router, shell::Machines};
use leptos::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Picker {
    selected: Memo<String>,
    options: Memo<Vec<(String, String)>>,
    allowed: Memo<Result<(), &'static str>>,
}

pub(super) fn supported(section: SettingsRoute) -> bool {
    matches!(
        section,
        SettingsRoute::Index
            | SettingsRoute::General
            | SettingsRoute::Providers
            | SettingsRoute::Machines
            | SettingsRoute::Usage
    )
}

impl Picker {
    pub fn new() -> Self {
        let router = router::get();
        let selected = Memo::new(move |_| {
            let location = router.map_or_else(router::current, router::Router::url);
            super::target(&location)
        });
        let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
        let options = Memo::new(move |_| {
            machines
                .map(|machines| {
                    machines.with(|list| {
                        list.as_ref()
                            .and_then(|list| list.as_ref().ok())
                            .into_iter()
                            .flat_map(|list| &list.machines)
                            .filter(|machine| machine.same_owner)
                            .map(|machine| (machine.id.clone(), machine.name.clone()))
                            .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default()
        });
        let allowed = Memo::new(move |_| {
            let id = selected.get();
            if id.is_empty() {
                return Ok(());
            }
            let Some(machines) = machines else {
                return Err("Paired machines are unavailable.");
            };
            machines.with(|list| {
                let list = list.as_ref().ok_or("Checking machine access…")?.as_ref().map_err(|_| "Could not check machine access.")?;
                let machine = list.machines.iter().find(|machine| machine.id == id && machine.same_owner)
                    .ok_or("This machine is no longer paired under My machines.")?;
                if machine.status != "online" {
                    Err("This machine is offline. Settings will return when it reconnects.")
                } else if !machine.agent_access {
                    Err("Agent access is off on this machine. Turn it on there under Settings → Machines.")
                } else {
                    Ok(())
                }
            })
        });
        Self {
            selected,
            options,
            allowed,
        }
    }

    pub fn remote(self) -> bool {
        self.selected.with(|id| !id.is_empty())
    }

    pub fn name(self) -> Option<String> {
        let id = self.selected.get();
        self.options.with(|rows| {
            rows.iter()
                .find(|(key, _)| key == &id)
                .map(|(_, name)| name.clone())
        })
    }

    pub fn link(self, path: &str, from: &str) -> String {
        target_url(path, from, &self.selected.get_untracked())
    }

    pub fn scope(self, section: SettingsRoute) -> Result<Scope, &'static str> {
        if !self.remote() {
            return Ok(Scope(None));
        }
        self.allowed.get()?;
        if !supported(section) {
            return Err("This section is only available on this device.");
        }
        Ok(Scope(Some(self.selected.get())))
    }

    pub fn view(
        self,
        route: RwSignal<SettingsRoute>,
        change: impl Fn() + Copy + Send + Sync + 'static,
    ) -> impl IntoView {
        let router = router::get();
        view! {
            <Show when=move || self.remote() || self.options.with(|rows| !rows.is_empty())>
                <label class="app-settings__target">
                    <span>"Settings for"</span>
                    <span class="connection-select"><select class="k-input" aria-label="Settings for"
                        on:change=move |event| {
                            let id = event_target_value(&event);
                            let location = router::current();
                            let path = if !id.is_empty() && !supported(route.get_untracked()) {
                                "/settings/general"
                            } else { location.split('?').next().unwrap_or("/settings/general") };
                            change();
                            let next = target_url(path, &router::settings_return(&location), &id);
                            if let Some(router) = router { router.replace(&next); } else { router::open(&next); }
                        }>
                        <option value="" selected=move || !self.remote()>"This device"</option>
                        {move || {
                            let id = self.selected.get();
                            let mut options = self.options.get();
                            if !id.is_empty() && !options.iter().any(|(key,_)| key == &id) {
                                options.push((id.clone(),"Unavailable machine".into()));
                            }
                            options.into_iter().map(|(key,name)| view! {
                                <option selected=key == id value=key>{name}</option>
                            }).collect_view()
                        }}
                    </select>
                    <span class="k-select__chev" aria-hidden="true"><crate::connection_ui::Icon name="chevron-down" /></span>
                    </span>
                </label>
            </Show>
        }
    }
}
