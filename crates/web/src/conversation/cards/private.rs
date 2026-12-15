//! The owner enters credentials here, never in a component data model, chat
//! draft or retry buffer. Only read the controls when the owner submits.
use super::*;
use crate::shell::Machines;
use leptos::html::Input;

#[derive(Clone, Copy)]
struct Fields {
    username: NodeRef<Input>,
    secret: NodeRef<Input>,
    entry: NodeRef<Input>,
}

impl Fields {
    fn clear(self) {
        for field in [self.username, self.secret] {
            if let Some(input) = field.get_untracked() {
                input.set_value("");
            }
        }
    }
}

fn target(chat: Chat) -> Memo<Result<String, &'static str>> {
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    let remote = chat.machine();
    Memo::new(move |_| {
        let Some(id) = remote.as_deref() else {
            return Ok("this device".to_owned());
        };
        let messages = machines.ok_or("Checking machine access…")?;
        messages.with(|list| {
            let list = list
                .as_ref()
                .ok_or("Checking machine access…")?
                .as_ref()
                .map_err(|_| "Couldn’t check machine access.")?;
            let machine = list
                .machines
                .iter()
                .find(|m| m.id == id && m.same_owner && m.agent_access)
                .ok_or("Answer this private request on the agent’s own machine.")?;
            if machine.status != "online" {
                return Err("This machine is offline. Wait for it to reconnect.");
            }
            Ok(machine.name.clone())
        })
    })
}

pub(in crate::conversation) fn private_input(
    chat: Chat,
    row: RwSignal<Turn>,
    card: Value,
) -> AnyView {
    let turn = row.with_untracked(|turn| turn.id.clone());
    let id = card["id"].as_str().unwrap_or_default();
    let card_id = format!("harness:{turn}:{id}");
    let input = &card["input"];
    let login = input["kind"] == "login";
    let title = if login {
        "Sign-in details"
    } else {
        "Private value"
    };
    let icon = use_context::<Icons>().unwrap_or_default().shield;
    if card["state"] != "approval" {
        let status = match card["decision"].as_str() {
            Some("once") => "Provided for this task",
            Some("save") => "Saved to Vault",
            Some("deny") => "Declined",
            _ => "Expired",
        };
        return view! {
            <div class="turn-request private-answer" id=card_id tabindex="-1">
                <span class="appearance-icon" aria-hidden="true" inner_html=icon></span>
                <span>{title}" · "{status}</span>
            </div>
        }
        .into_any();
    }
    let machine = target(chat);
    let busy = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let fields = Fields {
        username: NodeRef::new(),
        secret: NodeRef::new(),
        entry: NodeRef::new(),
    };
    let agent = input["agentName"]
        .as_str()
        .unwrap_or("This agent")
        .to_string();
    let reason = input["reason"].as_str().unwrap_or_default().to_owned();
    let site = input["origin"].as_str().map(str::to_owned);
    let can_save = site.is_some() && input["kind"] != "code";
    let command = input["command"].as_str().map(str::to_owned);
    let entry = input["entry"].as_str().unwrap_or_default().to_owned();
    let suggested = input["suggestSave"] == true;
    let blocked = move || {
        busy.get() || machine.with(Result::is_err) || chat.config.with_value(|c| c.archived)
    };
    let address = StoredValue::new(chat.api("/api/secret-requests/respond"));
    let request = StoredValue::new(json!({"turn":turn,"approval":id,"revision":card["revision"]}));
    Effect::new(move |_| {
        if machine.with(Result::is_err) {
            fields.clear();
            saving.set(false);
        }
    });
    let submit = move |decline: bool| {
        if blocked() {
            return;
        }
        let Some(request_id) = uuid() else {
            error.set("Couldn’t start a private reply. Reload and try again.".into());
            return;
        };
        let mut body = request.get_value();
        body["id"] = json!(request_id);
        body["decision"] = json!(if decline {
            "deny"
        } else if saving.get_untracked() {
            "save"
        } else {
            "once"
        });
        if !decline {
            if login {
                let Some(username) = fields.username.get_untracked() else {
                    return;
                };
                body["username"] = json!(username.value());
            }
            let Some(secret) = fields.secret.get_untracked() else {
                return;
            };
            body[if login { "password" } else { "value" }] = json!(secret.value());
            if saving.get_untracked() {
                let Some(name) = fields.entry.get_untracked() else {
                    return;
                };
                body["entry"] = json!(name.value());
            }
        }
        let path = address.get_value();
        let raw = body.to_string();
        busy.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            let reply = post::<Value>(&path, &raw).await;
            if busy.is_disposed() {
                return;
            }
            match reply {
                Ok(_) => {
                    fields.clear();
                    chat.refresh();
                }
                Err(failure) => {
                    busy.set(false);
                    if failure.definitive
                        && failure.message.starts_with("That name is already in Vault")
                    {
                        error.set("That name is already in Vault. Choose another name.".into());
                        // The disabled attribute is removed on the next render.
                        request_animation_frame(move || {
                            if busy.try_get_untracked() == Some(false)
                                && saving.try_get_untracked() == Some(true)
                            {
                                if let Some(name) = fields.entry.get_untracked() {
                                    if name.is_connected() && !name.disabled() {
                                        let _ = name.focus();
                                        name.select();
                                    }
                                }
                            }
                        });
                    } else {
                        fields.clear();
                        error.set(if failure.definitive {
                            failure.message
                        } else {
                            "Couldn’t confirm delivery. Check the request before trying again."
                                .into()
                        });
                        chat.refresh();
                    }
                }
            }
        });
    };
    let owner = agent.clone();
    let label = if login {
        "Password"
    } else if input["kind"] == "code" {
        "One-time code"
    } else {
        "Secret"
    };
    view!{
        <div class="turn-request" id=card_id tabindex="-1">
            <section class="k-card private-request" aria-label="Private request">
                <header>
                    <span class="appearance-icon" aria-hidden="true" inner_html=icon></span>
                    <h3 class="k-section__title">{title}</h3>
                </header>
                <div class="private-request__context">
                    <p class="component-detail">{move || machine.get().map(|name|format!("{agent} on {name}")).unwrap_or_default()}</p>
                    {site.map(|url|view!{<strong dir="ltr">{url}</strong>})}
                    <p>{reason}</p>
                </div>
                {command.map(|cmd| {
                    let note = if cmd.contains("/tmp/private/") {
                        "This command can read and copy the details from temporary files. Only approve a command you trust."
                    } else {
                        "This fixed install command will use your password once and never save it. Only approve a command you trust."
                    };
                    view!{
                        <p>{note}</p>
                        <pre dir="ltr"><code>{cmd}</code></pre>
                    }
                })}
                <p role="status" class="component-detail" hidden=move || machine.with(Result::is_ok)>
                    {move || machine.get().err()}
                </p>
                <form autocomplete="off" hidden=move || machine.with(Result::is_err)
                    on:submit=move |e| {e.prevent_default();submit(false);}>
                    {login.then(|| view!{
                        <label class="k-field">
                            <span class="k-field__label">"Username"</span>
                            <input type="text" class="k-input" autocomplete="off" spellcheck="false" autocapitalize="off"
                                required maxlength="4000" disabled=blocked node_ref=fields.username />
                        </label>
                    })}
                    <label class="k-field">
                        <span class="k-field__label">{label}</span>
                        <input type="password" class="k-input" autocomplete="off" spellcheck="false" autocapitalize="off"
                            required maxlength="4000" disabled=blocked node_ref=fields.secret />
                    </label>
                    <p class="component-detail">"Minarbot keeps these details out of chat history and model messages."</p>
                    {can_save.then(||view!{
                        <label class="private-request__save">
                            <input type="checkbox" prop:checked=saving disabled=blocked on:change=move |event| {
                                error.set(String::new());
                                saving.set(event_target_checked(&event));
                            }/>
                            <span>"Save to Vault"</span>
                        </label>
                        <p class="component-detail" hidden=move || !suggested || saving.get()>"Your agent suggests saving these details for next time."</p>
                        <div class="private-request__vault" hidden=move || !saving.get()>
                            <label class="k-field">
                                <span class="k-field__label">"Vault name"</span>
                                <input type="text" class="k-input" autocomplete="off" spellcheck="false" autocapitalize="off" dir="ltr"
                                    maxlength="64" pattern=r"[a-z0-9\-]+" title="Use lowercase letters, numbers and hyphens."
                                    prop:value=entry node_ref=fields.entry on:input=move |_| error.set(String::new()) disabled=move || !saving.get() || blocked() required=saving/>
                            </label>
                            <p class="component-detail">{move || format!("Allow {owner} to reuse this entry on {}. The agent can see its name.",machine.get().unwrap_or_default())}</p>
                        </div>
                    })}
                    <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
                    <div class="k-row-actions">
                        <button type="button" class="k-btn k-btn--md k-btn--ghost" disabled=blocked on:click=move |_|submit(true)>"Decline"</button>
                        <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=blocked>
                            {move || if busy.get() {"Sending…"} else if saving.get() {"Save and use"} else {"Use once"}}
                        </button>
                    </div>
                </form>
            </section>
        </div>
    }.into_any()
}
