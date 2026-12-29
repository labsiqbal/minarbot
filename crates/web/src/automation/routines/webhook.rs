use super::*;

fn webhook_request(key: &str, body: Value) -> Result<Request, String> {
    let id = key
        .strip_prefix("minarbot:webhook:")
        .filter(|id| valid_id(id))
        .ok_or("Saved webhook request is invalid.")?;
    if body["revision"].as_i64().is_none()
        || !body["rotate"].is_boolean()
        || !body["eventName"].is_string()
        || !body["filters"].is_array()
        || body.get("signingSecret").is_some()
    {
        return Err("Saved webhook request is invalid.".into());
    }
    Request::restore(format!("/api/routines/{id}/webhook"), body.clone(), body)
}

#[component]
pub(super) fn Webhook(row: Value, back: Callback<()>, confirm: kit::Confirm) -> impl IntoView {
    let id = StoredValue::new(text(&row["id"]).to_owned());
    let path = StoredValue::new(id.with_value(|id| format!("/api/routines/{id}/webhook")));
    let url = StoredValue::new(path.with_value(|path| machine_scope::api(path)));
    let hook = fetch(move || path.get_value());
    let events = fetch(move || id.with_value(|id| format!("/api/routines/{id}/webhook-events")));
    let source_name = TEMPLATES
        .iter()
        .find(|(key, _, _)| *key == text(&row["webhook_source"]))
        .map(|(_, name, _)| *name);
    let native = source_name.is_some();
    let back_label = text(&row["name"]).to_owned();
    let title = source_name.map_or_else(
        || format!("Webhook {}", text(&row["name"])),
        |name| format!("{name} webhook"),
    );
    let secret = RwSignal::new(String::new());
    let signing_secret = NodeRef::<leptos::html::Input>::new();
    let native_busy = RwSignal::new(false);
    let journal = Journal::new(
        id.with_value(|id| format!("minarbot:webhook:{id}")),
        webhook_request,
    );
    let error = RwSignal::new(String::new());
    let locked = Signal::derive(move || {
        native_busy.get()
            || journal.locked()
            || journal.error.with(|error| error.contains("changed"))
    });
    let reload = move || {
        secret.set(String::new());
        journal.error.set(String::new());
        error.set(String::new());
        hook.data.set(None);
        hook.reload.run(());
        events.reload.run(());
    };
    let done = Callback::new(move |result: Value| {
        spawn_local(async move {
            let latest = api::read::<Value>(&url.get_value()).await;
            if secret.try_get_untracked().is_none() {
                return;
            }
            match latest {
                Ok(latest)
                    if result["revision"] == latest["revision"]
                        && result["route"] == latest["route"] =>
                {
                    secret.set(if native {
                        String::new()
                    } else {
                        text(&result["secret"]).to_owned()
                    });
                    if native {
                        if let Some(input) = signing_secret.get_untracked() {
                            input.set_value("");
                        }
                    }
                    hook.data.set(Some(latest));
                    events.reload.run(());
                }
                Ok(_) => error.set("Webhook changed. Reload before using the secret.".into()),
                Err(message) => error.set(message),
            }
        });
    });
    view! {
        <div class="k-page bs-root">
            <ui::BackLink label=back_label click=back />
            <PageHead title actions=kit::content(move || view! {
                <button type="button" class="k-icon-btn" aria-label="Reload webhook" disabled=journal.busy
                    on:click=move |_| reload()>{kit::icon(kit::icons().refresh)}</button>
            }) />
            <ReadError query=hook label="Reload webhook" /><ReadError query=events label="Reload events" />
            <Recovery journal done confirm />{kit::error(error)}
            {move || match hook.data.get() {
                Some(config)=>{
                    let revision=number(&config["revision"]);
                    let configured=revision>0;
                    let hook_url=text(&config["url"]).to_owned();
                    let has_hook=!config.is_null();
                    let event_name=text(&config["event_name"]).to_owned();
                    let filters=serde_json::to_string_pretty(rows(&config["filters"])).unwrap_or_else(|_| "[]".into());
                    let save=move |event| {
                        let Some(form)=ui::form(&event) else {return;};
                        if locked.get_untracked(){return;}
                        let filters=serde_json::from_str::<Value>(&ui::field(&form,"filters")).ok().filter(Value::is_array);
                        let Some(filters)=filters else {error.set("Filter must be a valid JSON list.".into());return;};
                        secret.set(String::new());error.set(String::new());
                        if native {
                            // Signing secrets stay in this request and never enter the recovery journal.
                            let signing_secret=ui::field(&form,"signingSecret");
                            let mut body=json!({"revision":revision,"filters":filters});
                            if !signing_secret.is_empty(){body["signingSecret"]=json!(signing_secret);}
                            native_busy.set(true);
                            spawn_local(async move {
                                let result=api::command::<Value>(&url.get_value(),body).await;
                                if native_busy.try_get_untracked().is_none(){return;}
                                native_busy.set(false);
                                match result {Ok(value)=>done.run(value),Err(message)=>error.set(message)}
                            });
                        } else {
                            let body=json!({"revision":revision,"filters":filters,"eventName":ui::field(&form,"eventName"),
                                "rotate":!has_hook || form.has("rotate")});
                            journal.submit(Request::new(path.get_value(),body,Value::clone),done);
                        }
                    };
                    view! {
                        {has_hook.then(|| view! { <kit::Field id="routine-hook-url" label="Webhook URL">
                            <input id="routine-hook-url" class="k-input" readonly value=hook_url />
                        </kit::Field> })}
                        <Show when=move || !secret.with(String::is_empty)>
                            <SecretField id="routine-hook-secret" label="New secret" value=secret />
                        </Show>
                        <form class="k-fieldset" on:submit=save>
                            {if native {
                                view! { <kit::Field id="routine-signed-secret" label="Signing secret"><input id="routine-signed-secret" node_ref=signing_secret name="signingSecret"
                                    class="k-input" type="password" autocomplete="new-password" minlength="16" maxlength="512" required=!configured disabled=locked
                                    placeholder=if configured { "Enter new secret to rotate" } else { "Paste the secret from the source" } /></kit::Field> }.into_any()
                            } else {
                                view! { <kit::Field id="routine-event-name" label="Event name"><input id="routine-event-name" name="eventName"
                                    class="k-input" maxlength="256" value=event_name readonly=locked /></kit::Field> }.into_any()
                            }}
                            <kit::Field id="routine-hook-filters" label="Payload filters"><textarea id="routine-hook-filters" name="filters"
                                class="k-input k-textarea" readonly=locked rows="4">{filters}</textarea></kit::Field>
                            {(has_hook&&!native).then(|| view! { <label class="k-check"><input type="checkbox" name="rotate" disabled=locked />
                                "Rotate secret. The old secret becomes invalid immediately."</label> })}
                            <div><button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=locked>
                                {if configured {"Save webhook"}else if native {"Enable webhook"}else{"Create URL and secret"}}
                            </button></div>
                        </form>
                    }.into_any()
                },
                None if !hook.error.with(String::is_empty)=>().into_any(),
                None=>kit::skeleton(3,"Loading webhook...").into_any(),
            }}
            <kit::Section title="Received events">
                {move || events.data.get().map(|events| {
                    if rows(&events).is_empty(){
                        return view! { <div class="k-empty">
                            <div class="k-empty__title">"No saved events"</div>
                            <div class="k-empty__text">"Reload to see new events."</div>
                        </div> }.into_any();
                    }
                    view! { <kit::Card>{rows(&events).iter().map(|event| {
                        let received=date_text(number(&event["received"]));
                        let state=if event["result"]["outcome"]=="queued" {"Accepted for execution"}else{"Ignored"};
                        let reason=text(&event["result"]["reason"]).to_owned();
                        view! { <ui::Row title=text(&event["delivery"]).to_owned()
                            meta=kit::content(move || view! { <span>{received}</span>{kit::badge("neutral",state)} })>
                            <span class="k-field__hint">{reason}</span>
                        </ui::Row> }
                    }).collect_view()}</kit::Card> }.into_any()
                })}
            </kit::Section>
        </div>
    }
}
