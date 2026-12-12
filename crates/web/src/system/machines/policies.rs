//! Distinguish the access this device receives from the permissions it grants.

use super::{Environment, Machine};
use crate::{general::Switch, system::kit::*};
use leptos::prelude::*;

pub(super) fn access(
    peer: impl Fn() -> Option<Machine> + Copy + Send + Sync + 'static,
    environment: RwSignal<Option<Environment>>,
) -> impl IntoView {
    move || {
        let machine = peer().filter(|machine| machine.agent_setup.paired())?;
        let local = environment.with(|value| {
            value
                .as_ref()
                .map_or_else(|| "this device".to_owned(), |env| env.name.clone())
        });
        let name = machine.name;
        let (label, detail) = if machine.status != "online" {
            ("Unavailable", format!("Reconnect {name} to check access."))
        } else if machine.agent_access && machine.same_owner {
            ("My machines", format!("Open chats, projects and agents on {name}. Choose {name} in Settings to manage its providers and preferences."))
        } else if machine.agent_access {
            ("Full access", format!("{local} can open chats, the Chief of Staff, projects and rooms, and manage agents on {name}."))
        } else {
            let label = if machine.remote_agent_messaging == Some(false) {
                "Messaging off"
            } else {
                "Messages only"
            };
            (label, format!("For full chat and projects, open Settings → Machines on {name}, select {local} and turn on Agent access."))
        };
        Some(view! {
            <Card>
                <Row title=text(format!("Your access on {name}"))
                    meta=content(move || detail)
                    trailing=content(move || badge(if machine.agent_access && machine.status == "online" { "success" } else { "neutral" }, label)) />
            </Card>
        })
    }
}

pub(super) fn card(
    peer: impl Fn() -> Option<Machine> + Copy + Send + Sync + 'static,
    busy: RwSignal<bool>,
    update_policy: impl Fn(&'static str, bool) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let allowed = move |policy: fn(&Machine) -> bool| {
        Signal::derive(move || peer().is_some_and(|machine| policy(&machine)))
    };
    view! {
        <section class="k-section">
          <div class="k-section__head">
            <h2 class="k-section__title">{move || peer().map(|machine| format!("What {} can do here", machine.name))}</h2>
          </div>
          <Card>
            <Row title=text("Agent access")
              meta=content(move || view! { {move || peer().map(|machine| if machine.same_owner {
                  format!("Lets {} manage settings, open projects and chats, and use, edit or delete agents here.", machine.name)
              } else {
                  format!("Lets {} use, edit and delete agents on this device and open its projects and rooms.", machine.name)
              })} })
              trailing=content(move || view! {
                <Switch label="Agent access" checked=allowed(|machine| machine.allow_agent_access) disabled=busy
                  on_change=move |allowed| update_policy("/api/machines/agent-access", allowed) />
              }) />
            <Show when=move || peer().is_some_and(|machine| !machine.same_owner || !machine.allow_agent_access || !machine.agent_access)>
            <Row title=text("Agent setup")
              meta=content(|| view! { "Turn on Agent setup on both machines to create agents on either one." })
              trailing=content(move || view! {
                <Switch label="Agent setup" checked=allowed(|machine| machine.agent_setup.allow_agent_setup) disabled=busy
                  on_change=move |allowed| update_policy("/api/machines/agent-setup", allowed) />
              }) />
            </Show>
            <Row title=text("Incoming messages") trailing=content(move || view! {
              <Switch label="Incoming messages" checked=allowed(|machine| machine.allow_agent_messaging) disabled=busy
                on_change=move |allowed| update_policy("/api/machines/agent-messaging", allowed) />
            }) />
            <Row title=text("Remote updates") trailing=content(move || view! {
              <Switch label="Remote updates" checked=allowed(|machine| machine.allow_updates) disabled=busy
                on_change=move |allowed| update_policy("/api/machines/updates", allowed) />
            }) />
          </Card>
        </section>
    }
}
