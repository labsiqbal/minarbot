use super::*;

#[component]
pub(super) fn WorkflowSchedule(
    id: StoredValue<String>,
    workflow: RwSignal<Value>,
    journal: Journal,
    confirm: kit::Confirm,
    select_run: Callback<String>,
    version: RwSignal<u64>,
) -> impl IntoView {
    let query =
        ui::query::<Value>(move || id.with_value(|id| format!("/api/workflows/{id}/schedule")));
    let conflict = Signal::derive(move || {
        journal
            .conflict
            .with(|url| url.as_ref().is_some_and(|url| url.ends_with("/schedule")))
    });
    let locked = Signal::derive(move || journal.locked() || conflict.get());
    let pending = StoredValue::new(journal.pending.with_untracked(|pending| {
        pending
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .filter(|request| request.path.ends_with("/schedule"))
            .map(|request| request.body.clone())
    }));
    let done = Callback::new(move |_| query.reload.run(()));
    Effect::watch(
        move || version.get(),
        move |_, _, _| {
            pending.set_value(None);
            query.reload.run(());
        },
        false,
    );
    let reload = move || {
        kit::ask(
            Some(confirm),
            "Reload schedule?",
            "Unsaved changes will be discarded.",
            "Reload",
            true,
            move || {
                query.data.set(None);
                query.reload.run(());
                pending.set_value(None);
                journal.conflict.set(None);
                journal.error.set(String::new());
            },
        )
    };
    view! {
        <kit::Section title="Workflow schedule" actions=kit::content(move || view! {
            <button type="button" class="k-icon-btn" aria-label="Reload schedule" disabled=move || journal.locked() on:click=move |_| reload()>{kit::icon(kit::icons().refresh)}</button>
        })>
            <kit::Alert>"Schedules use this device time. Missed occurrences are combined into one run; if the workflow is still active, the occurrence is skipped."</kit::Alert>
            <ReadError query label="Reload schedule" />
            {move || match query.data.get() {
                Some(state) => {
                    let schedule = &state["schedule"];
                    let revision=number(&schedule["revision"]);
                    let pending = pending.get_value();
                    let at = pending.as_ref().and_then(|row| row["nextAt"].as_i64()).or(schedule["next_at"].as_i64())
                        .unwrap_or_else(|| js_sys::Date::now() as i64+60_000);
                    let initial = local_date(at);
                    let interval=pending.as_ref().map_or_else(|| schedule["interval_ms"].as_i64().map(|ms| ms as f64/60_000.0),
                        |row| row["intervalSeconds"].as_i64().map(|s| s as f64/60.0)).map(|minutes| minutes.to_string()).unwrap_or_default();
                    let input=pending.as_ref().and_then(|row| row["input"].as_str()).unwrap_or_else(|| text(&schedule["input"])).to_owned();
                    let enabled=pending.as_ref().map_or_else(|| enabled(&schedule["enabled"]), |row| enabled(&row["enabled"]));
                    let save=move |event| {
                        let Some(form)=ui::form(&event) else {return;};
                        if locked.get_untracked() {return;}
                        let at=js_sys::Date::parse(&ui::field(&form,"nextAt"));
                        if !at.is_finite() {journal.error.set("Choose a workflow start time.".into());return;}
                        let minutes=ui::field(&form,"interval").parse::<i64>().ok();
                        let body=json!({"revision":revision,"nextAt":at as i64,"intervalSeconds":minutes.map(|value|value*60),
                            "input":ui::field(&form,"input"),"enabled":form.has("enabled")});
                        workflow.with_untracked(|workflow| journal.submit(action(workflow,"schedule",body),done));
                    };
                    let occurrences=rows(&state["occurrences"]).to_vec();
                    view! {
                        <form class="k-fieldset" on:submit=save>
                            {field("Workflow start time",view! { <input class="k-input" name="nextAt" type="datetime-local" step="1" required readonly=locked value=initial /> })}
                            {field("Repeat workflow every (minutes)",view! {
                                <input class="k-input" name="interval" type="number" min="1" max="525600" readonly=locked value=interval aria-describedby="workflow-interval-hint" />
                                <div id="workflow-interval-hint" class="k-field__hint">"Leave empty to run once."</div>
                            })}
                            {field("Scheduled input",view! { <textarea class="k-input k-textarea" name="input" maxlength="16000" readonly=locked>{input}</textarea> })}
                            <label class="k-check" class:is-disabled=locked>
                                <input class="k-check__box" name="enabled" type="checkbox" checked=enabled disabled=locked />
                                <span class="k-check__label">"Workflow schedule active"</span>
                            </label>
                            <Show when=move || conflict.get()><kit::Alert tone="warn">"Schedule has changed. Reload before saving again."</kit::Alert></Show>
                            <div class="k-inline"><button type="submit" class="k-btn k-btn--md k-btn--secondary" disabled=locked>"Save workflow schedule"</button></div>
                        </form>
                        <kit::Section title="Recent schedule occurrences">
                            {if occurrences.is_empty() {kit::empty("No schedule occurrences yet",String::new()).into_any()} else {
                                view! { <kit::Card>{occurrences.into_iter().map(|item| {
                                    let id=text(&item["run"]).to_owned();
                                    let reason=match text(&item["reason"]) {
                                        "hidden"=>"Skipped: agent hidden","busy"=>"Skipped: workflow still active",_=>"Run created",
                                    };
                                    let missed=number(&item["missed"]);
                                    view! { <ui::Row title=date_text(&item["scheduled_at"])
                                        meta=kit::content(move || view! { {kit::badge("neutral",reason)}{(missed>0).then(||format!("{missed} missed intervals"))} })
                                        trailing=kit::content(move || result_button(id,select_run)) /> }
                                }).collect_view()}</kit::Card> }.into_any()
                            }}
                        </kit::Section>
                    }.into_any()
                }
                None if !query.error.with(String::is_empty) => ().into_any(),
                None => kit::skeleton(3,"Loading schedule...").into_any(),
            }}
        </kit::Section>
    }
}

fn result_button(id: String, open: Callback<String>) -> impl IntoView {
    valid_id(&id).then(|| view! {
        <kit::Button label=kit::text("Open result") size="sm" on_click=move || open.run(id.clone()) />
    })
}

#[component]
pub(super) fn WorkflowWebhook(
    id: StoredValue<String>,
    workflow: RwSignal<Value>,
    journal: Journal,
    confirm: kit::Confirm,
    select_run: Callback<String>,
    version: RwSignal<u64>,
) -> impl IntoView {
    let hook =
        ui::query::<Value>(move || id.with_value(|id| format!("/api/workflows/{id}/webhook")));
    let events = ui::query::<Value>(move || {
        id.with_value(|id| format!("/api/workflows/{id}/webhook-events"))
    });
    let secret = RwSignal::new(String::new());
    Effect::watch(
        move || version.get(),
        move |_, _, _| {
            hook.reload.run(());
            events.reload.run(());
        },
        false,
    );
    let conflict = Signal::derive(move || {
        journal
            .conflict
            .with(|url| url.as_ref().is_some_and(|url| url.ends_with("/webhook")))
    });
    let locked = Signal::derive(move || journal.locked() || conflict.get());
    let done = Callback::new(move |value: Value| {
        secret.set(text(&value["secret"]).to_owned());
        hook.reload.run(());
        events.reload.run(());
    });
    let reload = move || {
        kit::ask(
            Some(confirm),
            "Reload webhook?",
            "Unsaved changes will be discarded.",
            "Reload",
            true,
            move || {
                secret.set(String::new());
                hook.data.set(None);
                hook.reload.run(());
                events.reload.run(());
                journal.conflict.set(None);
                journal.error.set(String::new());
            },
        )
    };
    view! {
        <kit::Section title="Workflow webhook" actions=kit::content(move || view! {
            <button type="button" class="k-icon-btn" aria-label="Reload webhook" disabled=move || journal.locked() on:click=move |_| reload()>{kit::icon(kit::icons().refresh)}</button>
        })>
            <kit::Alert>"Send signed events to run the workflow. Events received while the workflow is still active are skipped and will not run again."</kit::Alert>
            <Show when=move || conflict.get()><kit::Alert tone="warn">"Webhook has changed. Reload settings before saving again."</kit::Alert></Show>
            <ReadError query=hook label="Reload webhook" />
            {move || match hook.data.get() {
                Some(hook) => {
                    let revision=number(&hook["revision"]);
                    let saved=hook["route"].as_str().is_some_and(valid_id);
                    let url=text(&hook["url"]).to_owned();
                    let enabled=enabled(&hook["enabled"]);
                    let route=hook["route"].clone();
                    let save=move |event| {
                        let Some(form)=ui::form(&event) else {return;};
                        if locked.get_untracked() {return;}
                        secret.set(String::new());
                        workflow.with_untracked(|workflow| journal.submit(action(workflow,"webhook",
                            json!({"revision":revision,"enabled":form.has("enabled"),"rotate":!saved || form.has("rotate")})),done));
                    };
                    let remove=Callback::new(move |_| workflow.with_untracked(|workflow| {
                        let request=action(workflow,"webhook",json!({"revision":revision,"remove":true,"route":route}));
                        kit::ask(Some(confirm),"Delete webhook trigger?","The old URL and secret will no longer work.",
                            "Delete trigger",true,move || journal.submit(request.clone(),done));
                    }));
                    view! {
                        <form class="k-fieldset" on:submit=save>
                            {saved.then(|| field("Workflow webhook URL",view! { <input class="k-input" readonly value=url /> }))}
                            <Show when=move || !secret.with(String::is_empty)>
                                {field("Workflow webhook secret",view! { <input class="k-input" readonly type="password" autocomplete="off" prop:value=secret /> })}
                                <p class="k-field__hint">"Save this secret before leaving."</p>
                            </Show>
                            <label class="k-check" class:is-disabled=locked>
                                <input class="k-check__box" name="enabled" type="checkbox" checked=enabled disabled=locked />
                                <span class="k-check__label">"Workflow webhook active"</span>
                            </label>
                            {saved.then(|| view! {
                                <label class="k-check"><input name="rotate" type="checkbox" disabled=locked />"Replace secret. Senders must use the new secret."</label>
                            })}
                            <div class="k-inline">
                                <button type="submit" class="k-btn k-btn--md k-btn--secondary" disabled=locked>"Save workflow webhook"</button>
                                {saved.then(|| view! {
                                    <kit::Menu name="Webhook actions".into() disabled=locked items=vec![kit::MenuItem{label:"Delete webhook trigger".into(),danger:true,action:remove}]>
                                        {kit::icon(kit::icons().more)}
                                    </kit::Menu>
                                })}
                            </div>
                        </form>
                    }.into_any()
                }
                None if !hook.error.with(String::is_empty) => ().into_any(),
                None => kit::skeleton(3,"Loading webhook...").into_any(),
            }}
            <kit::Section title="Recent webhook events">
                <ReadError query=events />
                {move || events.data.get().map(|events| {
                    if rows(&events).is_empty() { return kit::empty("No webhook events yet",String::new()).into_any(); }
                    view! { <kit::Card>{rows(&events).iter().map(|event| {
                        let id=text(&event["result"]["id"]).to_owned();
                        let state=if event["result"]["outcome"]=="queued" { "Run created" } else if event["result"]["reason"]=="busy" { "Skipped: workflow still active" } else { "Skipped: webhook inactive" };
                        let time=date_text(&event["received"]);
                        view! { <ui::Row title=text(&event["delivery"]).to_owned()
                            meta=kit::content(move || view! { <span>{time}</span>{kit::badge("neutral",state)} })
                            trailing=kit::content(move || result_button(id,select_run)) /> }
                    }).collect_view()}</kit::Card> }.into_any()
                })}
            </kit::Section>
        </kit::Section>
    }
}
