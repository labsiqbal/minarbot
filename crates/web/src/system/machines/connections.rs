//! Local controls for connecting over SSH and sharing access through Tailscale.
use crate::{
    api,
    general::Switch,
    system::{kit::*, poll},
};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

const SSH: &str = "/api/machines/ssh";
const TAILSCALE: &str = "/api/machines/tailscale";

#[component]
pub(super) fn SshDialog(
    busy: RwSignal<bool>,
    initial_address: RwSignal<String>,
    on_close: impl Fn() + Copy + Send + 'static,
    on_done: impl Fn(Option<String>) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let address = RwSignal::new(initial_address.get_untracked());
    let job = RwSignal::new(None::<String>);
    let fingerprint = RwSignal::new(None::<String>);
    let progress = RwSignal::new(String::new());
    let message = RwSignal::new(String::new());
    let reading = RwSignal::new(false);
    poll(400, move || {
        let Some(id) = job.get_untracked() else {
            return;
        };
        if reading.get_untracked() {
            return;
        }
        reading.set(true);
        leptos::task::spawn_local(async move {
            match api::read::<Value>(&format!("{SSH}/{id}")).await {
                Ok(value) if value["status"] == "working" => {
                    if let Some(step) = value["step"].as_str() {
                        progress.try_set(step.into());
                    }
                }
                result => {
                    job.try_set(None);
                    busy.try_set(false);
                    progress.try_set(String::new());
                    match result {
                        Ok(value) if value["status"] == "done" => {
                            on_done(value["warning"].as_str().map(str::to_owned))
                        }
                        Ok(value) if value["status"] == "confirm" => {
                            fingerprint.try_set(value["fingerprint"].as_str().map(str::to_owned));
                        }
                        Ok(value) => {
                            message.try_set(
                                value["error"]
                                    .as_str()
                                    .unwrap_or("SSH install failed.")
                                    .into(),
                            );
                        }
                        Err(error) => {
                            message.try_set(error);
                        }
                    }
                }
            }
            reading.try_set(false);
        });
    });
    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let body = json!({"target":address.get_untracked().trim(),"fingerprint":fingerprint.get_untracked()});
        busy.set(true);
        message.set(String::new());
        progress.set("Checking SSH connection".into());
        leptos::task::spawn_local(async move {
            match api::post::<Value>(SSH, &body).await.and_then(|result| {
                result["id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "SSH install could not start.".to_owned())
            }) {
                Ok(id) => {
                    job.try_set(Some(id));
                }
                Err(error) => {
                    message.try_set(error);
                    busy.try_set(false);
                    progress.try_set(String::new());
                }
            }
        });
    };
    view! {
      <Dialog id="machines-ssh" title=text("Add over SSH") open=Signal::derive(|| true) on_close=on_close locked=busy
        footer=content(move || view! {
          <Button label=text("Cancel") disabled=busy on_click=on_close />
          <button type="submit" form="machine-ssh-form" class="k-btn k-btn--primary k-btn--md" disabled=busy>
            {move || if fingerprint.with(Option::is_some) { "Trust and install" } else { "Connect" }}
          </button>
        })>
        <form id="machine-ssh-form" class="k-stack set4-detail" on:submit=move |event| { event.prevent_default(); submit(); }>
          <Field id="machine-ssh-address" label="SSH address">
            <input id="machine-ssh-address" class="k-input" required maxlength="253" placeholder="user@host or SSH alias"
              autocomplete="off" spellcheck="false" autocapitalize="none" autofocus prop:value=address
              readonly=move || busy.get() || fingerprint.with(Option::is_some) on:input=move |event| address.set(event_target_value(&event)) />
          </Field>
          <div aria-live="polite">{move || fingerprint.get().map(|value| view! {
            <Alert tone="warn"><div>"Verify the SSH host fingerprint"</div><code class="machines-origin">{value}</code></Alert>
          })}</div>
          <span role="status">{progress}</span>
          {error(message)}
        </form>
      </Dialog>
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct TailnetAccess {
    enabled: bool,
    available: bool,
    origin: Option<String>,
    pairing: Option<TailnetPairing>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct TailnetPairing {
    code: String,
    url: String,
    qr: String,
}

pub(super) async fn enable_for_machines(
    state: RwSignal<Option<TailnetAccess>>,
) -> Result<String, String> {
    let access =
        api::post::<TailnetAccess>(TAILSCALE, &json!({"enabled":true,"browserCode":false})).await?;
    let origin = access
        .origin
        .clone()
        .ok_or("Tailscale did not return an HTTPS address.")?;
    state.try_set(Some(access));
    Ok(origin)
}

// Only offer to copy the local Serve command, never arbitrary text from a peer.
pub(super) fn access_error(message: RwSignal<String>) -> impl IntoView {
    let command = Signal::derive(move || {
        let local = window().location();
        let origin = local.origin().ok()?;
        if !origin.starts_with("http://127.0.0.1:") {
            return None;
        }
        let port = local.port().ok()?;
        ["443".to_owned(), port]
            .into_iter()
            .map(|port| format!("sudo tailscale serve --bg --https={port} {origin}"))
            .find(|candidate| message.with(|text| text.lines().last() == Some(candidate.as_str())))
    });
    let copy_label = RwSignal::new("Copy command".to_owned());
    view! {
        {error(message)}
        {move || command.get().map(|command| view! {
          <div class="machines-form-actions">
            <Button size="sm" label=copy_label
              on_click=move || {
                let command = command.clone();
                leptos::task::spawn_local(async move {
                    let label = match crate::system::copy(&command).await {
                        Ok(()) => "Copied",
                        Err(_) => "Select and copy the command above",
                    };
                    copy_label.try_set(label.to_owned());
                    set_timeout(move || { copy_label.try_set("Copy command".to_owned()); }, std::time::Duration::from_secs(3));
                });
              } />
          </div>
        })}
    }
}

#[component]
pub(super) fn TailscaleAccess(
    busy: RwSignal<bool>,
    state: RwSignal<Option<TailnetAccess>>,
) -> impl IntoView {
    let message = RwSignal::new(String::new());
    let expires = RwSignal::new(0.0);
    poll(1000, move || {
        if state.with_untracked(|state| state.as_ref().is_some_and(|value| value.pairing.is_some()))
            && js_sys::Date::now() >= expires.get_untracked()
        {
            state.update(|state| {
                if let Some(state) = state {
                    state.pairing = None;
                }
            });
        }
    });
    leptos::task::spawn_local(async move {
        match api::read::<TailnetAccess>(TAILSCALE).await {
            Ok(result) => {
                state.try_update(|current| {
                    current.get_or_insert(result);
                });
            }
            Err(error) => {
                message.try_set(error);
            }
        }
    });
    let set = move |enabled, browser_code| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        message.set(String::new());
        let started = js_sys::Date::now();
        leptos::task::spawn_local(async move {
            match api::post::<TailnetAccess>(
                TAILSCALE,
                &json!({"enabled":enabled,"browserCode":browser_code}),
            )
            .await
            {
                Ok(result) => {
                    expires.try_set(started + 120_000.0);
                    state.try_set(Some(result));
                }
                Err(error) => {
                    message.try_set(error);
                }
            }
            busy.try_set(false);
        });
    };
    let enabled = move || state.with(|state| state.as_ref().is_some_and(|state| state.enabled));
    view! {
      <Card><Row title=text("Tailscale HTTPS")
        meta=content(move || view! { <span class="machines-origin">{move || state.with(|status|
          status.as_ref().filter(|access| !access.available).map(|_| "Sign in to Tailscale and enable HTTPS to connect over your private network."))}</span> })
        trailing=content(move || view! {
          <Switch label="Tailscale HTTPS" checked=Signal::derive(enabled)
            disabled=Signal::derive(move || busy.get() || !state.with(|state| state.as_ref().is_some_and(|state| state.available))) on_change=move |enabled| set(enabled, false) />
        }) /></Card>
      {access_error(message)}
      <Show when=move || enabled() && state.with(|state| state.as_ref().is_some_and(|state| state.pairing.is_none()))>
        <div class="machines-form-actions"><Button label=text("Pair browser") disabled=busy on_click=move || set(true, true) /></div>
      </Show>
      {move || state.with(|state| state.as_ref().and_then(|state| state.pairing.clone())).map(|pairing| {
        let url = crate::system::https_url(&pairing.url);
        let qr = pairing.qr.starts_with("data:image/svg+xml;base64,").then_some(pairing.qr);
        view! { <Card><div class="machines-tailnet-pair" role="region" aria-label="Tailscale pairing">
          {qr.map(|src| view! { <img src=src alt="QR code for the Tailscale pairing page" width="112" height="112" /> })}
          <div class="k-stack">
            <span class="k-field__hint">"For browser access only. To connect machines, use Show pairing code."</span>
            <Field id="tailscale-pair-code" label="Browser pairing code">
              <output id="tailscale-pair-code" class="machines-code__value">{pairing.code}</output>
            </Field>
            {url.map(|url| view! { <a class="k-link" href=url>"Open pairing link"</a> })}
          </div>
        </div></Card> }
      })}
    }
}
