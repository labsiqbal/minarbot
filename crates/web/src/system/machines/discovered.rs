//! Discovered Tailscale and SSH devices in Settings > Linked devices.

use super::Machines;
use crate::{api, system::kit::*};
use leptos::prelude::*;
use serde::Deserialize;

const DISCOVER: &str = "/api/machines/discover";

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct DiscoverResponse {
    tailscale_available: bool,
    ssh_available: bool,
    devices: Vec<DiscoveredDevice>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct DiscoveredDevice {
    name: String,
    host: String,
    os: Option<String>,
    online: bool,
    paired: bool,
    sources: Vec<String>,
    origin: Option<String>,
    ssh_target: Option<String>,
    minarbot_detected: bool,
    minarbot_version: Option<String>,
    ssh_ready: bool,
}

fn source_label(sources: &[String]) -> String {
    sources
        .iter()
        .map(|source| match source.as_str() {
            "tailscale" => "Tailscale",
            "ssh" => "SSH",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn status_badge(device: &DiscoveredDevice) -> impl IntoView {
    if device.minarbot_detected {
        let label = device
            .minarbot_version
            .as_deref()
            .filter(|version| !version.is_empty())
            .map_or_else(
                || "Minarbot".to_owned(),
                |version| format!("Minarbot v{}", version.trim_start_matches('v')),
            );
        badge("success", label)
    } else if device.ssh_ready {
        badge("success", "SSH ready".to_owned())
    } else if device.online {
        badge("neutral", "Online".to_owned())
    } else {
        badge("warn", "Offline".to_owned())
    }
}

fn is_paired(device: &DiscoveredDevice, machines: &Option<Machines>) -> bool {
    if device.paired {
        return true;
    }
    let Some(machines) = machines else {
        return false;
    };
    machines.machines.iter().any(|machine| {
        device
            .origin
            .as_deref()
            .is_some_and(|origin| origin.eq_ignore_ascii_case(&machine.origin))
            || device
                .ssh_target
                .as_deref()
                .is_some_and(|target| target.eq_ignore_ascii_case(&machine.origin))
    })
}

#[component]
pub(super) fn Section(
    busy: RwSignal<bool>,
    can_manage_routes: bool,
    machines: RwSignal<Option<Machines>>,
    on_pair: Callback<String>,
    on_ssh: Callback<String>,
) -> impl IntoView {
    let response = RwSignal::new(None::<DiscoverResponse>);
    let loading = RwSignal::new(false);
    let err = RwSignal::new(String::new());

    let scan = move || {
        if loading.get_untracked() {
            return;
        }
        loading.set(true);
        err.set(String::new());
        leptos::task::spawn_local(async move {
            match api::read::<DiscoverResponse>(DISCOVER).await {
                Ok(next) => {
                    let _ = response.try_set(Some(next));
                }
                Err(message) => {
                    let _ = err.try_set(message);
                }
            }
            let _ = loading.try_set(false);
        });
    };
    scan();

    view! {
      <crate::system::kit::Section title="Discovered devices" actions=content(move || view! {
        <Button
          label=Signal::derive(move || if loading.get() { "Scanning...".to_owned() } else { "Scan network".to_owned() })
          size="sm"
          busy=loading
          disabled=busy
          on_click=scan
        />
      })>
        {error(err)}
        {move || match response.get() {
          None if loading.get() => skeleton(2, "Scanning network...").into_any(),
          None => empty("No devices discovered", icons().monitor_empty).into_any(),
          Some(data) if data.devices.is_empty() => {
            let title = if !data.tailscale_available && !data.ssh_available {
              "No Tailscale or SSH hosts found"
            } else {
              "No devices found on your network"
            };
            empty(title, icons().monitor_empty).into_any()
          }
          Some(data) => view! {
            <Card>
              {data.devices.into_iter().map(|device| {
                let row_device = device.clone();
                let meta_device = device.clone();
                let sources = source_label(&device.sources);
                let host = device.host.clone();
                let os = device.os.clone().filter(|value| !value.is_empty());
                let origin = device.origin.clone();
                let ssh_target = device.ssh_target.clone();
                let has_origin = origin.is_some();
                view! {
                  <Row title=text(device.name) leading=icons().monitor
                    meta=content(move || view! {
                      {status_badge(&meta_device)}
                      {(!sources.is_empty()).then(|| view! { <span>{sources}</span> })}
                      {os.map(|value| view! { <span>{value}</span> })}
                      <span class="machines-origin">{host}</span>
                    })
                    trailing=content(move || {
                      let origin = origin.clone();
                      let ssh_target = ssh_target.clone();
                      let row_device = row_device.clone();
                      view! {
                        <Show
                          when=move || machines.with(|list| is_paired(&row_device, list))
                          fallback=move || {
                            let origin = origin.clone();
                            let ssh_target = ssh_target.clone();
                            view! {
                              <div class="k-row-actions">
                                {origin.map(|origin| view! {
                                  <Button
                                    label=text("Pair")
                                    variant="primary"
                                    size="sm"
                                    disabled=busy
                                    on_click=move || on_pair.run(origin.clone())
                                  />
                                })}
                                {can_manage_routes.then_some(ssh_target).flatten().map(|target| view! {
                                  <Button
                                    label=text("Connect SSH")
                                    variant=if has_origin { "secondary" } else { "primary" }
                                    size="sm"
                                    disabled=busy
                                    on_click=move || on_ssh.run(target.clone())
                                  />
                                })}
                              </div>
                            }
                          }>
                          {badge("success", "Paired")}
                        </Show>
                      }
                    }) />
                }
              }).collect_view()}
            </Card>
          }.into_any(),
        }}
      </crate::system::kit::Section>
    }
}
