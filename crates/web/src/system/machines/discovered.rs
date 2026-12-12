//! Discovered Tailscale and SSH devices in Settings > Machines.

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
                |version| {
                    let version = version.trim_start_matches('v');
                    match version.split_once("-nightly.") {
                        Some((release, _)) => format!("Nightly {release}"),
                        None => format!("Minarbot {version}"),
                    }
                },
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

fn pairing_badge(
    device: &DiscoveredDevice,
    machines: &Option<Machines>,
) -> Option<(&'static str, &'static str)> {
    if let Some(list) = machines {
        if let Some(machine) = list.machines.iter().find(|machine| {
            device
                .origin
                .as_deref()
                .or(device.ssh_target.as_deref())
                .is_some_and(|target| target.eq_ignore_ascii_case(&machine.origin))
        }) {
            return Some(if machine.agent_setup.paired() {
                ("success", "Paired")
            } else {
                ("warn", "Pairing incomplete")
            });
        }
        if device.origin.is_some() {
            return None;
        }
    }
    device.paired.then_some(("success", "Paired"))
}

#[component]
pub(super) fn Section(
    busy: RwSignal<bool>,
    can_manage_routes: bool,
    machines: RwSignal<Option<Machines>>,
    on_pair: Callback<(String, String)>,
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
        <Show when=move || response.with(|value| value.as_ref().is_some_and(|data| !data.devices.iter().any(|device| device.origin.is_some() && !device.paired)))>
          <span class="k-field__hint">"On the other machine, open Settings → Machines → Show pairing code, then scan again here."</span>
        </Show>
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
                let host = device.origin.as_deref().unwrap_or(&device.host).trim_start_matches("https://").to_owned();
                let os = device.os.as_deref().and_then(|os| match os {
                    "linux" => Some("Linux"), "windows" => Some("Windows"), "macos" => Some("macOS"),
                    "" => None, other => Some(other),
                }).map(str::to_owned);
                let origin = device.origin.clone().map(|url| (device.name.clone(), url));
                let ssh_target = device.ssh_target.filter(|_| !device.minarbot_detected && origin.is_none());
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
                        {move || match machines.with(|list| pairing_badge(&row_device, list)) {
                          Some((tone, label)) => badge(tone, label).into_any(),
                          None => {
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
                                    label=text("Add over SSH")
                                    variant="secondary"
                                    size="sm"
                                    disabled=busy
                                    on_click=move || on_ssh.run(target.clone())
                                  />
                                })}
                              </div>
                            }.into_any()
                          }
                        }}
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
