//! Pair two running installations from Settings > Machines.
use super::{connections, countdown, Environment, Machine, Machines, Query};
use crate::{
    api,
    system::{copy, kit::*, poll, uuid},
};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Copy)]
pub(super) struct Context {
    pub busy: RwSignal<bool>,
    pub can_manage_routes: bool,
    pub tailnet: RwSignal<Option<connections::TailnetAccess>>,
    pub environment: Query<Environment>,
    pub machines: Query<Machines>,
    pub close: Callback<()>,
    pub connected: Callback<Machine>,
}

impl Context {
    fn address(self) -> String {
        self.environment.value.with(|value| {
            value
                .as_ref()
                .and_then(|env| env.origin.clone())
                .unwrap_or_default()
        })
    }

    fn local_only(self) -> bool {
        self.address().starts_with("http://")
    }

    pub fn address_label(self) -> String {
        if self.local_only() {
            "Local access only".into()
        } else {
            self.address()
        }
    }

    fn enable(self, message: RwSignal<String>, done: impl FnOnce() + 'static) {
        if self.busy.get_untracked() || !self.can_manage_routes {
            return;
        }
        self.busy.set(true);
        message.set(String::new());
        leptos::task::spawn_local(async move {
            let result = connections::enable_for_machines(self.tailnet).await;
            if self.busy.is_disposed() {
                return;
            }
            self.busy.set(false);
            match result {
                Ok(origin) => {
                    self.environment.value.update(|value| {
                        if let Some(env) = value {
                            env.origin = Some(origin);
                        }
                    });
                    done();
                }
                Err(reason) => message.set(reason),
            }
        });
    }
}

#[component]
pub(super) fn Pair(
    context: Context,
    target: Option<(String, String)>,
    existing: Option<String>,
) -> impl IntoView {
    let Context {
        busy,
        close,
        connected,
        ..
    } = context;
    let message = RwSignal::new(String::new());
    let selected = target.is_some();
    let upgrading = existing.is_some();
    let existing = StoredValue::new(existing);
    let action = if upgrading {
        "Use My machines"
    } else {
        "Pair machine"
    };
    let (name, address) = target.unwrap_or_else(|| ("the other machine".into(), String::new()));
    let origin = RwSignal::new(address.clone());
    let code = RwSignal::new(String::new());
    let request = RwSignal::new(None::<Value>);
    let needs_https = move || {
        !upgrading
            && context.local_only()
            && origin.with(|url| url.trim().to_ascii_lowercase().starts_with("https://"))
    };
    let owned = move || code.with(|value| value.len() == 16);
    let invalid_code = move || {
        code.with(|code| {
            code.len() > 16
                || !code
                    .bytes()
                    .all(|c| b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(&c))
        })
    };
    let incomplete = move || {
        origin.with(|url| url.trim().is_empty())
            || (upgrading && !owned())
            || code.with(|code| !matches!(code.len(), 12 | 16))
            || invalid_code()
    };
    let reset = move || {
        request.set(None);
        message.set(String::new());
    };
    let pair = move || {
        if busy.get_untracked() || untrack(needs_https) || untrack(incomplete) {
            return;
        }
        // Keep the request ID on retry so a lost reply cannot consume another code.
        let body = if let Some(body) = request.get_untracked() {
            body
        } else {
            let id = match uuid() {
                Ok(id) => id,
                Err(error) => {
                    message.set(error);
                    return;
                }
            };
            let mut request = json!({"id": id, "code": code.get_untracked()});
            if let Some(machine) = existing.get_value() {
                request["environmentId"] = machine.into();
            } else {
                request["origin"] = origin.get_untracked().trim().into();
            }
            if untrack(owned) {
                request["sameOwner"] = true.into();
            }
            request
        };
        request.set(Some(body.clone()));
        message.set(String::new());
        busy.set(true);
        leptos::task::spawn_local(async move {
            let result = api::post_status::<Machine>(super::PATH, &body).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match result {
                Ok(machine) => connected.run(machine),
                Err((status, reason)) => {
                    if matches!(status, 400 | 429) {
                        request.set(None);
                    }
                    message.set(reason);
                }
            }
        });
    };
    view! {
      <Dialog id="machines-pair" title=text(action) open=Signal::derive(|| true) on_close=move || close.run(()) locked=busy
        footer=content(move || view! {
          <Button label=text("Cancel") disabled=busy on_click=move || close.run(()) />
          <button form="set4-pair" type="submit" class="k-btn k-btn--primary k-btn--md"
            disabled=move || busy.get() || needs_https() || incomplete() || context.environment.value.with(Option::is_none)>
            {move || if busy.get() && !needs_https() { "Pairing…" } else { action }}
          </button>
        })>
        <form id="set4-pair" class="k-stack set4-detail" on:submit=move |event| { event.prevent_default(); pair(); }>
          <span class="k-field__hint">"On "<strong>{name}</strong>{if upgrading {
            ", open Settings → Machines → Show pairing code. Choose My machines and enter the new code here."
          } else { ", choose Show pairing code in Settings → Machines." }}</span>
          {if selected {
            view! { <span class="machines-origin k-field__hint">{address}</span> }.into_any()
          } else {
            view! {
              <Field id="machine-origin" label="Address"><input id="machine-origin" class="k-input" required type="url" maxlength="2048"
                autocomplete="off" spellcheck="false" autocapitalize="none" placeholder="https://machine.example.ts.net" prop:value=origin disabled=busy
                on:input=move |event| { origin.set(event_target_value(&event)); reset(); } /></Field>
            }.into_any()
          }}
          <Show when=needs_https>
            <Alert actions=content(move || view! {
              {context.can_manage_routes.then(|| view! {
                <Button label=text("Enable HTTPS") size="sm" busy=busy on_click=move || context.enable(message, || {}) />
              })}
            })>
              "Turn on Tailscale HTTPS on this machine so the other machine can connect back."
              {(!context.can_manage_routes).then_some(" Open Minarbot locally on this computer to enable it.")}
            </Alert>
          </Show>
          <Field id="machine-code" label="Pairing code"><input id="machine-code" class="k-input" required
            placeholder=if upgrading { "16 characters" } else { "12 or 16 characters" } autocomplete="one-time-code" autocapitalize="characters" spellcheck="false"
            prop:value=code disabled=busy on:input=move |event| {
                let value = event_target_value(&event).replace(|c: char| c.is_whitespace() || c == '-', "").to_ascii_uppercase();
                code.set(value);
                reset();
            } /></Field>
          <Show when=invalid_code>
            <span class="k-field__hint" role="status">"Enter all 12 or 16 characters from the other machine. Codes never include 0, 1, I or O."</span>
          </Show>
          <Show when=move || !invalid_code() && owned()>
            <span class="k-field__hint" role="status">"Only use this code for machines you own. Both can open chats and projects, change settings, and edit or delete agents."</span>
          </Show>
          <Show when=move || !invalid_code() && code.with(|value| value.len() == 12)>
            <span class="k-field__hint" role="status">{if upgrading { "This code is for messages only. Choose My machines to get a 16-character code." } else { "Messages only. Each machine keeps its own settings and chat history private." }}</span>
          </Show>
          {connections::access_error(message)}
        </form>
      </Dialog>
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pairing {
    code: String,
    expires_at: f64,
}

#[component]
pub(super) fn Share(context: Context) -> impl IntoView {
    let Context {
        busy,
        close,
        machines,
        connected,
        ..
    } = context;
    let message = RwSignal::new(String::new());
    let pairing = RwSignal::new(None::<Pairing>);
    let owned = RwSignal::new(true);
    let now = RwSignal::new(js_sys::Date::now());
    let copied = RwSignal::new("");
    let known = machines.value.with_untracked(|list| {
        list.iter()
            .flat_map(|list| &list.machines)
            .filter(|machine| machine.agent_setup.paired())
            .map(|machine| (machine.id.clone(), machine.same_owner))
            .collect::<std::collections::BTreeMap<_, _>>()
    });
    Effect::new(move |_| {
        if pairing.with(Option::is_none) || busy.get() {
            return;
        }
        let new_peer = machines.value.with(|list| {
            list.as_ref()?
                .machines
                .iter()
                .find(|machine| {
                    machine.agent_setup.paired()
                        && match known.get(&machine.id) {
                            None => machine.same_owner == owned.get(),
                            Some(false) => {
                                owned.get() && machine.same_owner && machine.agent_access
                            }
                            Some(true) => false,
                        }
                })
                .cloned()
        });
        if let Some(machine) = new_peer {
            connected.run(machine);
        }
    });
    poll(1000, move || {
        let time = js_sys::Date::now();
        now.set(time);
        if pairing.with_untracked(|code| code.as_ref().is_some_and(|code| code.expires_at <= time))
        {
            pairing.set(None);
            message.set("This code expired. Create a new one to continue.".into());
        }
    });
    let create = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        message.set(String::new());
        copied.set("");
        let request = if owned.get_untracked() {
            json!({"sameOwner": true})
        } else {
            json!({})
        };
        leptos::task::spawn_local(async move {
            match api::command::<Pairing>("/api/pairing-codes", request).await {
                Ok(value) => {
                    now.try_set(js_sys::Date::now());
                    pairing.try_set(Some(value));
                }
                Err(error) => {
                    message.try_set(error);
                }
            }
            busy.try_set(false);
        });
    };
    let copy_value = move |kind, value: String| {
        leptos::task::spawn_local(async move {
            match copy(&value).await {
                Ok(()) => {
                    copied.try_set(kind);
                }
                Err(reason) => {
                    message.try_set(reason);
                }
            }
        });
    };
    view! {
      <Dialog id="machines-code" title=text("Show pairing code") open=Signal::derive(|| true) on_close=move || close.run(()) locked=busy>
        <div class="k-stack set4-detail">
          <Show when=move || pairing.with(Option::is_none)>
            <Field id="pairing-access" label="Pairing access">
              <span class="connection-select"><select class="k-input" id="pairing-access" disabled=busy
                prop:value=move || if owned.get() { "owner" } else { "messages" }
                on:change=move |event| owned.set(event_target_value(&event) == "owner")>
                <option value="owner">"My machines"</option>
                <option value="messages">"Messages only"</option>
              </select>
                    <span class="k-select__chev" aria-hidden="true"><crate::connection_ui::Icon name="chevron-down" /></span>
                    </span>
            </Field>
            <span class="k-field__hint" role="status">{move || if owned.get() {
              "Only for machines you own. Both can open chats and projects, change settings, and edit or delete agents."
            } else {
              "Exchange messages with agents on either machine. Settings, projects and previous chats stay private."
            }}</span>
          </Show>
          <Show when=move || pairing.with(Option::is_none) && context.local_only()>
            <span class="k-field__hint">"Enable Tailscale HTTPS so another machine on your private network can reach this one."</span>
            {if context.can_manage_routes {
              view! { <Button label=text("Enable HTTPS and show code") variant="primary" busy=busy on_click=move || context.enable(message, create) /> }.into_any()
            } else {
              view! { <span class="k-field__hint">"Open Minarbot locally on this machine to enable HTTPS."</span> }.into_any()
            }}
            <Button label=text("Pair on this computer only") variant="ghost" disabled=busy on_click=create />
          </Show>
          <Show when=move || pairing.with(Option::is_none) && !context.local_only()>
            <Button label=text("Create pairing code") variant="primary" busy=busy on_click=create />
          </Show>
          {move || pairing.get().map(|value| {
            let code = value.code.clone();
            view! {
              <strong>{if value.code.len() == 16 { "My machines · Keep this code private" } else { "Messages only" }}</strong>
              <span class="k-field__hint">{move || if context.local_only() {
                "In the other installation, choose Add machine → Pair machine and enter this address and code."
              } else { "On the other machine, open Settings → Machines, choose Pair and enter this code." }}</span>
              <div class="machines-code" role="region" aria-label="One-time pairing code">
                <span class="machines-code__value">{value.code}</span>
                <button type="button" class="k-icon-btn" aria-label=move || if copied.get() == "code" { "Copied" } else { "Copy pairing code" }
                  on:click=move |_| copy_value("code",code.clone())>{move || icon(if copied.get() == "code" { icons().check } else { icons().copy })}</button>
                <span class="k-field__hint">"Single use · Expires in "<span class="machines-countdown">{move || countdown(value.expires_at, now.get())}</span></span>
              </div>
              <Field id="pairing-address" label="Address">
                <div class="machines-copy-address">
                  <input id="pairing-address" class="k-input" readonly prop:value=move || context.address() />
                  <button type="button" class="k-icon-btn" aria-label=move || if copied.get() == "address" { "Copied" } else { "Copy address" }
                    on:click=move |_| copy_value("address", untrack(|| context.address()))>{move || icon(if copied.get() == "address" { icons().check } else { icons().copy })}</button>
                </div>
              </Field>
              <span class="k-field__hint">{move || if context.local_only() {
                  "This address only works for another installation on this computer."
              } else { "If this machine isn’t listed, choose Add machine → Pair machine and paste the address." }}</span>
            }
          })}
          {connections::access_error(message)}
        </div>
      </Dialog>
    }
}
