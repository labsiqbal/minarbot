//! What a paired machine may do here, set from its detail dialog.

use super::Machine;
use crate::{general::Switch, system::kit::*};
use leptos::prelude::*;

pub(super) fn card(
    peer: impl Fn() -> Option<Machine> + Copy + Send + Sync + 'static,
    busy: RwSignal<bool>,
    update_policy: impl Fn(&'static str, bool) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let allowed = move |policy: fn(&Machine) -> bool| {
        Signal::derive(move || peer().is_some_and(|machine| policy(&machine)))
    };
    view! {
        <Card>
          <Row title=text("Incoming messages") trailing=content(move || view! {
            <Switch label="Incoming messages" checked=allowed(|machine| machine.allow_agent_messaging) disabled=busy
              on_change=move |allowed| update_policy("/api/machines/agent-messaging", allowed) />
          }) />
          <Row title=text("Remote updates") trailing=content(move || view! {
            <Switch label="Remote updates" checked=allowed(|machine| machine.allow_updates) disabled=busy
              on_change=move |allowed| update_policy("/api/machines/updates", allowed) />
          }) />
          <Show when=move || peer().is_some_and(|machine| machine.agent_setup.paired())>
            <Row title=text("Agent setup") trailing=content(move || view! {
              <Switch label="Agent setup" checked=allowed(|machine| machine.agent_setup.allow_agent_setup) disabled=busy
                on_change=move |allowed| update_policy("/api/machines/agent-setup", allowed) />
            }) />
            // The full agent API, forwarded over the pairing.
            <Row title=text("Agent access")
              meta=content(move || peer().map(|machine| format!("Lets {} use, edit and delete agents here", machine.name)).into_view())
              trailing=content(move || view! {
              <Switch label="Agent access" checked=allowed(|machine| machine.allow_agent_access) disabled=busy
                on_change=move |allowed| update_policy("/api/machines/agent-access", allowed) />
            }) />
          </Show>
        </Card>
    }
}
