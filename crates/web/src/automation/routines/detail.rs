use super::*;

#[component]
pub(super) fn RoutineDetail(
    open: RwSignal<Option<Value>>,
    hub: Journal,
    done: Callback<Value>,
    notice: RwSignal<String>,
    back: Callback<()>,
    confirm: kit::Confirm,
    edit: Callback<()>,
    webhook: Callback<()>,
) -> impl IntoView {
    let routine = Signal::derive(move || open.get().unwrap_or_default());
    let id = StoredValue::new(text(&routine.get_untracked()["id"]).to_owned());
    let agent = StoredValue::new(text(&routine.get_untracked()["agent"]).to_owned());
    let runs = fetch(move || id.with_value(|id| format!("/api/routines/{id}/runs")));
    runs.poll(1200, || true);
    let tab = RwSignal::new(false);
    let active_run = RwSignal::new(None::<(String, String, String)>);
    let open_run =
        Callback::new(move |entry: (String, String, String)| active_run.set(Some(entry)));
    let locked = Signal::derive(move || hub.locked());
    let loop_done = move || routine.with(|routine| routine["loop"]["reason"].is_string());
    let machine = StoredValue::new(machine_scope::current());
    let command = move |id: &str, action: &str, body: Value| {
        hub_command(id, action, body).on(machine.get_value())
    };
    let toggle = move || {
        routine.with_untracked(|routine| {
            hub.submit(
                command(
                    text(&routine["id"]),
                    "edit",
                    edit_payload(routine, !enabled(&routine["enabled"])),
                ),
                done,
            );
        })
    };
    let run = move || {
        routine.with_untracked(|routine| {
            let id = text(&routine["id"]);
            let key = format!("minarbot:routine-test:{id}");
            let request = storage().and_then(|storage| {
                let pending = storage
                    .get_item(&key)
                    .map_err(|_| "Previous run request could not be read.")?;
                if let Some(raw) = pending {
                    let body = serde_json::from_str::<Value>(&raw)
                        .map_err(|_| "Previous run request could not be read.")?;
                    if body["revision"].as_i64().is_none() {
                        return Err("Previous run request could not be read.".into());
                    }
                    Request::restore(
                        format!("/api/routines/{id}/test"),
                        body.clone(),
                        json!({"routine":id,"action":"test","data":body}),
                    )
                    .map(|request| request.on(machine.get_value()))
                } else {
                    Ok(command(id, "test", json!({"revision":routine["revision"]})))
                }
            });
            match request {
                Ok(request) => hub.submit(
                    request,
                    Callback::new(move |value| {
                        if let Ok(storage) = storage() {
                            let _ = storage.remove_item(&key);
                        }
                        done.run(value);
                        runs.reload.run(());
                    }),
                ),
                Err(error) => hub.error.set(error),
            }
        })
    };
    let remove = Callback::new(move |_| {
        routine.with_untracked(|routine| {
            let req = command(
                text(&routine["id"]),
                "delete",
                json!({"revision":routine["revision"]}),
            );
            kit::ask(
                Some(confirm),
                format!("Delete {}?", text(&routine["name"])),
                "Future triggers stop. Existing conversations and run records are retained.",
                "Delete routine",
                true,
                move || hub.submit(req.clone(), done),
            );
        })
    });
    let heading = NodeRef::<leptos::html::H1>::new();
    heading.on_load(|heading| {
        let _ = heading.focus();
    });
    let meta = move |key: &'static str, fallback: &'static str| {
        routine.with(|routine| routine[key].as_str().unwrap_or(fallback).to_owned())
    };
    view! {
        <div class="k-page bs-root routine-detail" hidden=move || active_run.with(Option::is_some)>
            <ui::BackLink label="Routines" click=back />
            <header class="k-page-head"><div class="k-page-head__text">
                <h1 tabindex="-1" node_ref=heading>{move || meta("name","")}</h1><p>{move || format!("Owned by {}",meta("owner_name","local agent"))}</p>
            </div><div class="k-page-head__actions">
                <button type="button" class="k-btn k-btn--secondary k-btn--md" disabled=locked on:click=move |_| edit.run(())>
                    <ui::Icon name="edit" />"Edit routine"
                </button>
                <button type="button" class="k-btn k-btn--secondary k-btn--md" disabled=move || locked.get() || loop_done() on:click=move |_| toggle()>
                    {move || if routine.with(|row| enabled(&row["enabled"])) {
                        view! { <ui::Icon name="pause" />"Pause" }.into_any()
                    } else {
                        view! { <ui::Icon name="play" />"Resume" }.into_any()
                    }}
                </button>
                <button type="button" class="k-btn k-btn--primary k-btn--md" disabled=move || locked.get() || loop_done() on:click=move |_| run()>
                    <ui::Icon name="play" />"Run now"
                </button>
                <kit::Menu name="Routine actions".into() disabled=locked
                    items=vec![kit::MenuItem{label:"Delete routine".into(),danger:true,action:remove}]>{kit::icon(kit::icons().more)}</kit::Menu>
            </div></header>
            <p role="status" class="k-field__hint" hidden=move || notice.with(String::is_empty)>{notice}</p>
            <div class="k-tabs">
                <div class="k-tabs__list" role="tablist" aria-label="Routine sections"
                    on:keydown=move |event| crate::settings::move_focus(&event,"[role=tablist]",true)>
                    {[(false,"Overview","routine-overview"),(true,"Flow","routine-flow")].into_iter().map(|(flow,label,id)| view! {
                        <button type="button" role="tab" class="k-tabs__tab" id=format!("{id}-tab") aria-controls=id
                            aria-selected=move || (tab.get()==flow).to_string() tabindex=move || if tab.get()==flow {0}else{-1}
                            data-state=move || if tab.get()==flow {"active"}else{"inactive"} on:click=move |_| tab.set(flow)>{label}</button>
                    }).collect_view()}
                </div>
                <div id="routine-overview" class="k-tabs__panel" role="tabpanel" aria-labelledby="routine-overview-tab" hidden=tab>
                    <div class="k-stack">
                        <kit::Card>
                            <kit::Row title=kit::text("Trigger") meta=kit::content(move || move || routine.with(trigger_label))
                                trailing=kit::content(move || kit::badge("neutral",move || if routine.with(|row| enabled(&row["enabled"])) {"Enabled"}else{"Paused"})) />
                            <kit::Row title=kit::text("Project") meta=kit::content(move || move || meta("project_name","No project")) />
                            <kit::Row title=kit::text("Report to") meta=kit::content(move || move || routine.with(report)) />
                            <kit::Row title=kit::text("Next run") meta=kit::content(move || move || routine.with(|row| {
                                if !enabled(&row["enabled"]) {"Paused".into()} else if row["trigger"]=="schedule" {date_text(number(&row["next_at"]))} else {"On demand".into()}
                            })) />
                            <kit::Row title=kit::text("Last run") meta=kit::content(move || move || routine.with(|row| {
                                row["last_created"].as_str().map_or_else(|| "Never run".into(), |created| {
                                    format!("{} · {}", routine_status(row, true), relative(js_sys::Date::parse(created) as i64))
                                })
                            })) trailing=kit::content(move || move || routine.with(|row| {
                                row["last_thread"].as_str().filter(|thread| valid_id(thread)).map(|thread| {
                                    let run_agent = text(&row["agent"]).to_owned();
                                    let run_thread = thread.to_owned();
                                    let desc = format!("Last run · {}", text(&row["name"]));
                                    view! { <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                                        on:click=move |_| open_run.run((run_agent.clone(), run_thread.clone(), desc.clone()))>"Open last run"</button> }
                                })
                            })) />
                            <kit::Row title=kit::text("Flow") meta=kit::content(move || move || routine.with(|row| {
                                let count=number(&row["flow_agents"]);
                                if count>1 {format!("{count} agents")}else{"Single agent".into()}
                            })) />
                        </kit::Card>
                        <Show when=move || routine.with(|row| row["loop"].is_object())>
                            <kit::Section title="Loop"><kit::Card>
                                <kit::Row title=kit::text("Runs") meta=kit::content(move || move || routine.with(|row| format!("{}/{}",row["loop"]["runs"],row["loop"]["max_runs"]))) />
                                <Show when=move || routine.with(|row| row["loop"]["until_condition"].is_string())>
                                    <kit::Row title=kit::text("Until") meta=kit::content(move || move || routine.with(|row| text(&row["loop"]["until_condition"]).to_owned())) />
                                </Show>
                                <Show when=loop_done><kit::Row title=kit::text("Finished")
                                    meta=kit::content(move || move || routine.with(|row| text(&row["loop"]["reason"]).to_owned())) /></Show>
                            </kit::Card></kit::Section>
                        </Show>
                        <kit::Section title="Instructions"><p class="routine-instructions">{move || meta("prompt","")}</p></kit::Section>
                        <div class="k-row-actions">
                            <Show when=move || routine.with(|row| row["trigger"]=="webhook")>
                                <kit::Button label=kit::text("Webhook settings") on_click=move || webhook.run(()) />
                            </Show>
                            <a class="k-link" href=agent.with_value(|agent| machine_scope::api(&format!("/api/agents/{agent}/routines/calendar.ics")))
                                download="minarbot-routines.ics">"Download agent calendar"</a>
                        </div>
                        <kit::Section title="Run history">
                            <ReadError query=runs label="Reload runs" />
                            {move || match runs.data.get() {
                                Some(data) if rows(&data).is_empty()=>kit::empty("No runs yet",String::new()).into_any(),
                                Some(data)=>view! { <kit::Card>{rows(&data).iter().map(|row| run_row(row,agent.get_value(),open_run)).collect_view()}</kit::Card> }.into_any(),
                                None if !runs.error.with(String::is_empty)=>().into_any(),
                                None=>kit::skeleton(3,"Loading run history...").into_any(),
                            }}
                        </kit::Section>
                        <kit::Disclosure title="Local script access"><ScriptAccess agent confirm /></kit::Disclosure>
                    </div>
                </div>
                <Show when=move || tab.get()>
                    <div id="routine-flow" class="k-tabs__panel" role="tabpanel" aria-labelledby="routine-flow-tab">
                        <routine_flow::FlowEditor id agent confirm open_run />
                    </div>
                </Show>
            </div>
        </div>
        {move || active_run.get().map(|(run_agent, run_thread, run_desc)| {
            let routine_title = routine.with_untracked(|row| text(&row["name"]).to_owned());
            view! {
                <div class="workflow-step-conversation">
                    <div class="k-page bs-root workflow-page">
                        <ui::BackLink label=routine_title.clone() click=Callback::new(move |()| active_run.set(None)) />
                        <PageHead title=routine_title description=run_desc />
                    </div>
                    <div class="workflow-step-chat">
                        {crate::app::workflow_step(machine.get_value(), run_agent, run_thread)}
                    </div>
                </div>
            }
        })}
    }
}

fn run_row(
    row: &Value,
    agent: String,
    open_run: Callback<(String, String, String)>,
) -> impl IntoView {
    let run_state = routine_status(row, false).to_owned();
    let source = match text(&row["source"]) {
        "webhook" => "Webhook",
        "script" => "Local script",
        _ if row["scheduled_at"].is_null() => "Manual",
        _ => "Schedule",
    };
    let at = row["scheduled_at"]
        .as_i64()
        .unwrap_or_else(|| js_sys::Date::parse(text(&row["created"])) as i64);
    let when = date_text(at);
    let relative = relative(js_sys::Date::parse(text(&row["created"])) as i64);
    let target = row["thread"]
        .as_str()
        .filter(|id| valid_id(id))
        .map(|thread| (agent, thread.to_owned(), format!("{source} · {when}")));
    let missed = number(&row["missed"]);
    let error = row["error"].as_str().map(str::to_owned);
    view! {
        <ui::Row title=when meta=kit::content(move || view! { {kit::badge("neutral",run_state)}<span>{format!("{source} · {relative}")}</span> })
            trailing=kit::content(move || target.map(|entry| view! {
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| open_run.run(entry.clone())>"Open run"</button>
            }))>
            {(missed>0).then(|| view! { <p class="k-field__hint">{format!("{missed} missed schedules were combined into this run.")}</p> })}
            {error.map(|error| view! { <kit::Alert tone="error">{error}</kit::Alert> })}
        </ui::Row>
    }
}

fn script_request(key: &str, body: Value) -> Result<Request, String> {
    let agent = key
        .strip_prefix("minarbot:script-access:")
        .filter(|id| valid_id(id))
        .ok_or("Saved script permission is invalid.")?;
    if body["revision"].as_i64().is_none() || !body["enabled"].is_boolean() {
        return Err("Saved script permission is invalid.".into());
    }
    Request::restore(format!("/api/agents/{agent}/scripts"), body.clone(), body)
}

#[component]
fn ScriptAccess(agent: StoredValue<String>, confirm: kit::Confirm) -> impl IntoView {
    let path = StoredValue::new(agent.with_value(|agent| format!("/api/agents/{agent}/scripts")));
    let query = fetch(move || path.get_value());
    let journal = Journal::new(
        agent.with_value(|agent| format!("minarbot:script-access:{agent}")),
        script_request,
    );
    let done = Callback::new(move |_| query.reload.run(()));
    let state = move || {
        query
            .data
            .with(|row| row.as_ref().is_some_and(|row| enabled(&row["enabled"])))
    };
    let disabled = Signal::derive(move || {
        journal.locked()
            || query.data.with(|row| {
                row.as_ref()
                    .is_none_or(|row| !enabled(&row["configured"]) && !enabled(&row["enabled"]))
            })
    });
    view! {
        <kit::Section title="Local script">
            <p class="k-field__hint">"Scripts with a server token can run routines and workflows and access this agent's conversations."</p>
            {move || query.data.get().map(|row| view! {
                <kit::Alert>{if enabled(&row["enabled"]) {"Script access is active."}else{"Script access is inactive."}}
                    {(!enabled(&row["configured"])).then_some(" Script token is not configured on the server.")}</kit::Alert>
            })}
            <ReadError query label="Reload permission" />
            <Recovery journal done confirm />
            <div class="k-row-actions">
                <kit::Button label=Signal::derive(move || if state() {"Disable script access"}else{"Allow script access"})
                    disabled on_click=move || if let Some(row)=query.data.get_untracked() {
                        let command=Request::new(path.get_value(),json!({"revision":row["revision"],"enabled":!enabled(&row["enabled"])}),Value::clone);
                        journal.submit(command,done);
                    } />
                <button type="button" class="k-icon-btn" aria-label="Reload permission" on:click=move |_| query.reload.run(())>{kit::icon(kit::icons().refresh)}</button>
            </div>
        </kit::Section>
    }
}
