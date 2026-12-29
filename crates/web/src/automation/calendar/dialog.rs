use super::*;

#[component]
pub(super) fn CalendarDialog(
    selected: Selection,
    fleet: Fleet,
    live: Signal<Value>,
    zone: String,
    default_project: String,
    default_agent: String,
    agents: Vec<(String, String)>,
    projects: Vec<Value>,
    archived: bool,
    close: Callback<()>,
    saved: Callback<bool>,
) -> impl IntoView {
    let item = StoredValue::new(selected.item.unwrap_or_default());
    let existing = item.with_value(|item| !item.is_null());
    let is_workflow = item.with_value(|item| item["kind"] == "workflow");
    let editable = !archived
        && item.with_value(|item| {
            !existing
                || enabled(&item["editable"])
                    && !projects.iter().any(|project| {
                        project["id"] == item["project"] && enabled(&project["archived"])
                    })
        });
    let from = item.with_value(|item| number(&item["at"]));
    let slot = StoredValue::new(
        selected
            .slot
            .clone()
            .unwrap_or_else(|| wall_time(from, &zone)),
    );
    let mode = RwSignal::new(match (existing, selected.slot.is_some()) {
        (true, true) => DialogMode::Move,
        (true, false) => DialogMode::Details,
        _ => DialogMode::Edit,
    });
    let kind = RwSignal::new(if is_workflow { "workflow" } else { "routine" }.to_owned());
    let agents = StoredValue::new(agents);
    let projects = StoredValue::new(projects);
    let here = machine_scope::current();
    let choose_project = !existing
        && default_project.is_empty()
        && projects.with_value(|projects| !projects.is_empty());
    let project = RwSignal::new(default_project);
    let available_agents = Signal::derive(move || {
        project.with(|project| {
            projects.with_value(|projects| {
                agents.with_value(|agents| {
                    let members = projects
                        .iter()
                        .find(|row| row["id"] == *project)
                        .map(|row| rows(&row["members"]));
                    agents
                        .iter()
                        .filter(|(id, _)| {
                            members
                                .is_none_or(|members| members.iter().any(|row| row["agent"] == *id))
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                })
            })
        })
    });
    let selected_agent = RwSignal::new(default_agent);
    let owner = Signal::derive(move || {
        available_agents.with(|agents| {
            selected_agent.with(|selected| {
                agents
                    .iter()
                    .find(|(id, _)| id == selected)
                    .or_else(|| agents.first())
                    .map(|(id, _)| id.clone())
                    .unwrap_or_default()
            })
        })
    });
    let workflow = RwSignal::new(item.with_value(|item| {
        if is_workflow {
            text(&item["sourceId"]).to_owned()
        } else {
            String::new()
        }
    }));
    let routine_id = StoredValue::new(item.with_value(|item| {
        if is_workflow {
            String::new()
        } else {
            text(&item["sourceId"]).to_owned()
        }
    }));
    let choices = RwSignal::new(None::<Vec<(Option<String>, String, String)>>);
    // A new item goes to the machine of the agent or workflow it is for.
    let machine = Signal::derive(move || {
        let chosen = if existing {
            None
        } else if kind.get() == "routine" {
            fleet.home(&owner.get())
        } else {
            let id = workflow.get();
            choices.with(|choices| {
                let mut rows = choices.iter().flatten();
                rows.find(|row| row.1 == id).and_then(|row| row.0.clone())
            })
        };
        chosen.or_else(|| here.clone())
    });
    let on_machine =
        move |path: &str| machine_scope::api_on(machine.get_untracked().as_deref(), path);
    let zone = StoredValue::new(zone);
    let slot_anchor = RwSignal::new(None::<i64>);
    let slot_error = RwSignal::new(String::new());
    if !existing {
        let (day, time) = slot.get_value();
        let zone = zone.get_value();
        spawn_local(async move {
            match resolve(&day, &time, &zone).await {
                Ok(at) => {
                    slot_anchor.try_set(Some(at));
                }
                Err(error) => {
                    slot_error.try_set(error);
                }
            }
        });
    }
    let routine = fetch(move || {
        routine_id.with_value(|id| {
            if id.is_empty() || !editable {
                String::new()
            } else {
                format!("/api/routines/{id}")
            }
        })
    });
    let selected_workflow = ui::query::<Value>(move || {
        let id = workflow.get_untracked();
        if id.is_empty() || !editable {
            String::new()
        } else {
            on_machine(&format!("/api/workflows/{id}"))
        }
    });
    let schedule = ui::query::<Value>(move || {
        let id = workflow.get_untracked();
        if id.is_empty() || !editable {
            String::new()
        } else {
            on_machine(&format!("/api/workflows/{id}/schedule"))
        }
    });
    Effect::watch(
        move || workflow.get(),
        move |_, _, _| {
            selected_workflow.data.set(None);
            schedule.data.set(None);
            selected_workflow.reload.run(());
            schedule.reload.run(());
        },
        false,
    );
    let choices_error = RwSignal::new(String::new());
    let choice_attempt = RwSignal::new(0_u64);
    let retry_choices = RwSignal::new(0_u64);
    if !existing {
        Effect::new(move |_| {
            let requested = kind.get() == "workflow";
            let project = project.get();
            retry_choices.track();
            choice_attempt.update(|attempt| *attempt += 1);
            let attempt = choice_attempt.get_untracked();
            choices.set(None);
            choices_error.set(String::new());
            if !requested {
                return;
            }
            let agents = agents.get_value();
            let member_of = projects.with_value(|projects| {
                let project = projects.iter().find(|row| row["id"] == project);
                project.map(machine_of)
            });
            let mut places = fleet.places.get();
            places.retain(|place| member_of.as_ref().is_none_or(|on| *on == place.machine));
            spawn_local(async move {
                let mut values = Vec::new();
                let mut places = places.into_iter();
                let mut place = places.next();
                let mut cursor = String::new();
                while let Some(from) = place.clone() {
                    let machine = from.machine.as_deref();
                    let mut filters = Vec::new();
                    if !project.is_empty() {
                        filters.push(("project", project.as_str()));
                    }
                    if !cursor.is_empty() {
                        filters.push(("after", cursor.as_str()));
                    }
                    let path = machine_scope::api_on(machine, &url("/api/workflows", &filters));
                    let result = api::read::<Value>(&path).await;
                    if choice_attempt.try_get_untracked() != Some(attempt) {
                        return;
                    }
                    match result {
                        Ok(page) => {
                            values.extend(
                                rows(&page["workflows"])
                                    .iter()
                                    .filter(|row| agents.iter().any(|(id, _)| row["agent"] == *id))
                                    .map(|row| {
                                        let name = fleet.named(text(&row["name"]), machine);
                                        (from.machine.clone(), text(&row["id"]).to_owned(), name)
                                    }),
                            );
                            cursor = text(&page["next_after"]).to_owned();
                        }
                        Err(error) => {
                            choices_error.try_set(fleet.named(&error, machine));
                            cursor.clear();
                        }
                    }
                    if cursor.is_empty() {
                        place = places.next();
                    }
                }
                choices.try_set(Some(values));
            });
        });
    }
    let timing = RwSignal::new(None::<Value>);
    let custom_move = RwSignal::new(false);
    let journal = Journal::new("minarbot:calendar-command".into(), calendar_request);
    let (confirm, confirmation) = kit::confirmation();
    let resolving = RwSignal::new(false);
    let reloaded = RwSignal::new(false);
    let conflict = RwSignal::new(false);
    let replay = Callback::new(move |request: Request| {
        let ran = enabled(&request.record["ran"]);
        journal.submit(request, Callback::new(move |_| saved.run(ran)));
    });
    let send = move |path: String, body: Value, ran: bool| {
        let request = Request::new(
            path.clone(),
            body,
            |body| json!({"path":path,"body":body,"ran":ran}),
        )
        .on(machine.get_untracked());
        journal.submit(request, Callback::new(move |_| saved.run(ran)));
    };
    let locked = Signal::derive(move || {
        resolving.get()
            || journal.locked()
            || conflict.get()
            || journal.conflict.with(Option::is_some)
    });
    let source_ready = move || {
        if kind.get() == "routine" {
            !existing || routine.data.with(Option::is_some)
        } else {
            selected_workflow.data.with(Option::is_some) && schedule.data.with(Option::is_some)
        }
    };
    let reload = move || {
        conflict.set(false);
        journal.conflict.set(None);
        journal.error.set(String::new());
        reloaded.set(true);
        routine.data.set(None);
        schedule.data.set(None);
        selected_workflow.data.set(None);
        routine.reload.run(());
        schedule.reload.run(());
        selected_workflow.reload.run(());
    };
    let submit = move |event| {
        let Some(data) = ui::form(&event) else {
            return;
        };
        if locked.get_untracked() {
            return;
        }
        let field = |name| ui::field(&data, name);
        let routine_row = routine.data.get_untracked().unwrap_or_default();
        let schedule_row = schedule.data.with_untracked(|value| {
            value
                .as_ref()
                .map_or(Value::Null, |value| value["schedule"].clone())
        });
        let workflow_id = workflow.get_untracked();
        let current_mode = mode.get_untracked();
        if current_mode == DialogMode::Edit && kind.get_untracked() == "routine" {
            let Some(timing) = timing.get_untracked() else {
                return;
            };
            if custom_move.get_untracked() && timing["schedule"] == routine_row["schedule"] {
                journal
                    .error
                    .set("Change the cron expression before saving.".into());
                return;
            }
            let mut fields = json!({"name":field("name").trim(),"prompt":field("prompt").trim()});
            let same_instant = existing
                && routine_row["schedule"].is_null()
                && routine_row["interval_ms"].is_null()
                && timing["schedule"]["kind"] == "once"
                && zone.with_value(|zone| {
                    timing["zone"] == routine_row["schedule_zone"].as_str().unwrap_or(zone)
                })
                && wall_time(number(&routine_row["next_at"]), text(&timing["zone"]))
                    == (
                        text(&timing["schedule"]["date"]).to_owned(),
                        text(&timing["schedule"]["time"]).to_owned(),
                    );
            if !same_instant {
                merge(&mut fields, timing);
            }
            if existing {
                let path = routine_id.with_value(|id| format!("/api/routines/{id}/edit"));
                let body = zone.with_value(|zone| routine_schedule(&routine_row, zone, fields));
                send(path, body, false);
            } else {
                fields["project"] =
                    project.with_untracked(|id| if valid_id(id) { json!(id) } else { Value::Null });
                fields["trigger"] = json!("schedule");
                fields["enabled"] = json!(true);
                send(
                    format!("/api/agents/{}/routines", owner.get_untracked()),
                    fields,
                    false,
                );
            }
            return;
        }

        let date = field("date");
        let time = field("time");
        let input = field("input");
        let minutes = field("minutes")
            .parse::<f64>()
            .ok()
            .map(|value| (value * 60.0).round() as i64);
        let home_zone = zone.get_value();
        let unchanged = (current_mode == DialogMode::Edit)
            .then(|| schedule_row["next_at"].as_i64())
            .flatten()
            .filter(|at| wall_time(*at, &home_zone) == (date.clone(), time.clone()));
        resolving.set(true);
        spawn_local(async move {
            let result = match unchanged {
                Some(at) => Ok(at),
                None => resolve(&date, &time, &home_zone).await,
            };
            if resolving.try_get_untracked().is_none() {
                return;
            }
            resolving.set(false);
            let at = match result {
                Ok(at) => at,
                Err(error) => {
                    journal.error.set(error);
                    return;
                }
            };
            if current_mode == DialogMode::Move {
                let changed = !reloaded.get_untracked()
                    && item.with_value(|item| {
                        !item["revision"].is_null()
                            && item["revision"]
                                != *if kind.get_untracked() == "routine" {
                                    &routine_row["revision"]
                                } else {
                                    &schedule_row["revision"]
                                }
                    });
                if changed {
                    journal
                        .error
                        .set("Schedule changed. Reload before moving it.".into());
                    conflict.set(true);
                    return;
                }
                if kind.get_untracked() == "routine" {
                    let fields = match move_routine(&routine_row, from, at, &home_zone) {
                        Ok(fields) => fields,
                        Err(error) => {
                            custom_move.set(true);
                            mode.set(DialogMode::Edit);
                            journal.error.set(error);
                            return;
                        }
                    };
                    send(
                        routine_id.with_value(|id| format!("/api/routines/{id}/edit")),
                        routine_schedule(&routine_row, &home_zone, fields),
                        false,
                    );
                } else {
                    let mut body = workflow_schedule(&schedule_row);
                    body["nextAt"] = json!(if schedule_row["interval_ms"].is_null() {
                        at
                    } else {
                        (number(&schedule_row["next_at"]) + at - from).max(1)
                    });
                    send(
                        format!("/api/workflows/{workflow_id}/schedule"),
                        body,
                        false,
                    );
                }
            } else {
                let mut body = workflow_schedule(&schedule_row);
                body["nextAt"] = json!(at);
                body["intervalSeconds"] = json!(minutes);
                body["input"] = json!(input);
                if !existing && !project.with_untracked(String::is_empty) {
                    body["project"] =
                        project.with_untracked(
                            |id| if valid_id(id) { json!(id) } else { Value::Null },
                        );
                }
                send(
                    format!("/api/workflows/{workflow_id}/schedule"),
                    body,
                    false,
                );
            }
        });
    };
    let toggle = move || {
        if let Some(row) = routine.data.get_untracked() {
            send(
                routine_id.with_value(|id| format!("/api/routines/{id}/edit")),
                zone.with_value(|zone| {
                    routine_schedule(&row, zone, json!({"enabled":!enabled(&row["enabled"])}))
                }),
                false,
            );
        } else if let Some(row) = schedule
            .data
            .get_untracked()
            .filter(|row| !row["schedule"].is_null())
        {
            let mut body = workflow_schedule(&row["schedule"]);
            body["enabled"] = json!(!enabled(&row["schedule"]["enabled"]));
            send(
                format!("/api/workflows/{}/schedule", workflow.get_untracked()),
                body,
                false,
            );
        }
    };
    let run = move || {
        if let Some(row) = routine.data.get_untracked() {
            send(
                routine_id.with_value(|id| format!("/api/routines/{id}/test")),
                json!({"revision":row["revision"]}),
                true,
            );
        } else if let Some(row) = selected_workflow.data.get_untracked() {
            let input = schedule.data.with_untracked(|data| {
                data.as_ref()
                    .and_then(|data| data["schedule"]["input"].as_str().map(str::to_owned))
                    .unwrap_or_default()
            });
            send(
                format!("/api/workflows/{}/run", workflow.get_untracked()),
                json!({"revision":row["revision"],"input":input}),
                true,
            );
        }
    };
    let series = item.with_value(|item| enabled(&item["recurring"]));
    let move_label = if series {
        "Move series"
    } else {
        "Move occurrence"
    };
    let title = Signal::derive(move || match mode.get() {
        DialogMode::Details => item.with_value(|item| text(&item["title"]).to_owned()),
        DialogMode::Run => "Run inspector".into(),
        DialogMode::Move => move_label.into(),
        DialogMode::Edit => {
            if existing {
                "Edit schedule".into()
            } else {
                "Add to calendar".into()
            }
        }
    });
    let enabled_now = move || {
        routine
            .data
            .with(|value| value.as_ref().map(|value| enabled(&value["enabled"])))
            .or_else(|| {
                schedule.data.with(|value| {
                    value
                        .as_ref()
                        .map(|value| enabled(&value["schedule"]["enabled"]))
                })
            })
    };
    let has_workflow_schedule = move || {
        schedule.data.with(|value| {
            value
                .as_ref()
                .is_some_and(|value| !value["schedule"].is_null())
        })
    };
    Effect::watch(
        move || mode.get(),
        move |next, _, _| {
            if matches!(next, DialogMode::Run) {
                journal.error.set(String::new());
                slot_error.set(String::new());
                choices_error.set(String::new());
            }
        },
        false,
    );
    let ready = move || {
        source_ready()
            && (mode.get() == DialogMode::Move
                || kind.get() == "workflow"
                || timing.with(Option::is_some)
                    && (existing
                        || (slot_anchor.with(Option::is_some) && !owner.with(String::is_empty))))
    };
    view! {
        <kit::Dialog id="calendar-action" title open=Signal::stored(true) on_close=move || close.run(())
            locked=Signal::derive(move || resolving.get() || journal.busy.get())
            description=Signal::derive(move || if mode.get()==DialogMode::Move && series { "All future occurrences in this series will move.".into() } else { String::new() })
            footer=kit::content(move || view! {
                <Show when=move || mode.get()==DialogMode::Details && editable && source_ready()>
                    <Show when=move || !is_workflow || has_workflow_schedule()>
                        <kit::Button label=Signal::derive(move || if enabled_now()==Some(true) { "Pause schedule" } else { "Enable schedule" })
                            disabled=locked on_click=toggle />
                    </Show>
                    <kit::Button label=kit::text("Run now") disabled=locked on_click=run />
                    <kit::Button label=Signal::derive(move || if is_workflow && !has_workflow_schedule() { "Set schedule" } else { "Edit schedule" })
                        variant="primary" disabled=locked on_click=move || mode.set(DialogMode::Edit) />
                </Show>
                <Show when=move || mode.get() == DialogMode::Run>
                    <kit::Button label=kit::text("Back to details") on_click=move || mode.set(DialogMode::Details) />
                </Show>
                <Show when=move || matches!(mode.get(),DialogMode::Edit|DialogMode::Move)>
                    <kit::Button label=kit::text(if existing {"Back"} else {"Cancel"}) disabled=journal.busy on_click=move || {
                        if existing { mode.set(DialogMode::Details); } else { close.run(()); }
                    } />
                    <button type="submit" form="calendar-action-form" class="k-btn k-btn--md k-btn--primary"
                        disabled=move || locked.get() || !ready()>{move || if mode.get()==DialogMode::Move { move_label } else { "Save schedule" }}</button>
                </Show>
            })>
            <Recovery journal done=Callback::new(|_| ()) replay confirm />
            <ReadError query=routine label="Reload saved schedule" /><ReadError query=selected_workflow label="Reload saved schedule" />
            <ReadError query=schedule label="Reload saved schedule" />
            <Show when=move || kind.get()=="routine">{kit::error(slot_error)}</Show>
            <Show when=move || !choices_error.with(String::is_empty)>
                <kit::Alert tone="error" actions=kit::content(move || view! {
                    <kit::Button label=kit::text("Retry") size="sm" on_click=move || retry_choices.update(|attempt| *attempt += 1) />
                })>{choices_error}</kit::Alert>
            </Show>
            <Show when=move || conflict.get() || journal.conflict.with(Option::is_some)>
                <kit::Button label=kit::text("Reload saved schedule") on_click=reload />
            </Show>
            {move || match mode.get() {
                DialogMode::Details => {
                    let item = live.get();
                    let mut context = agents.with_value(|agents| agents.iter().find(|(id, _)| item["agent"] == *id)
                        .map_or_else(String::new, |(_, name)| name.clone()));
                    if item["project"].is_string() {
                        projects.with_value(|projects| {
                            let project = projects.iter().find(|row| row["id"] == item["project"]);
                            if !context.is_empty() { context.push_str(" · "); }
                            context.push_str(project.map_or("Project", |row| text(&row["name"])));
                        });
                    }
                    let timing = routine.data.with(|row| row.as_ref().map(routines::trigger_label)).or_else(|| schedule.data.with(|row| {
                        row.as_ref().and_then(|row| {
                            if row["schedule"].is_null() {
                                Some("No schedule configured".into())
                            } else {
                                row["schedule"]["interval_ms"].as_i64().map(|ms| format!("Every {} minutes", ms as f64 / 60_000.0))
                            }
                        })
                    }));
                    calendar_details(item,zone,editable,mode,locked,context,timing).into_any()
                },
                DialogMode::Run => {
                    let run = live.with(|item| text(&item["run"]).to_owned());
                    view! { <div class="calendar-run">
                        {if is_workflow { workflows::run_details(run, None).into_any() }
                        else { calendar_inspect::routine_run_details(run).into_any() }}
                    </div> }.into_any()
                },
                DialogMode::Edit | DialogMode::Move => {
                    let moving = mode.get()==DialogMode::Move;
                    let routine_row = routine.data.get();
                    let flow_schedule = schedule.data.with(|data| data.as_ref().map_or(Value::Null, |data| data["schedule"].clone()));
                    let flow_schedule_input = flow_schedule.clone();
                    let is_routine = kind.get()=="routine";
                    let (day,time) = if moving || flow_schedule.is_null() {
                        slot.get_value()
                    } else { zone.with_value(|zone| wall_time(number(&flow_schedule["next_at"]),zone)) };
                    let routine_row = routine_row.unwrap_or_default();
                    let routine_prompt = routine_row.clone();
                    let routine_interval = routine_row["interval_ms"].as_i64();
                    let mut initial = routine_row["schedule"].clone();
                    if initial.is_null() {
                        initial = if let Some(ms) = routine_interval { json!({"kind":"legacy_interval","intervalMs":ms,"anchorAt":routine_row["next_at"]}) }
                            else if existing { json!({"kind":"instant","at":routine_row["next_at"]}) }
                            else { slot.with_value(|(date,time)| json!({"kind":"once","date":date,"time":time})) };
                    }
                    let at = routine_row["next_at"].as_i64().unwrap_or_else(|| slot.with_value(|(day,_)| parse_day(day)));
                    let routine_zone = routine_row["schedule_zone"].as_str().filter(|_| routine_row["zone_follows"] != 1).map(str::to_owned).unwrap_or_default();
                    view! {
                        <form id="calendar-action-form" class="k-stack" on:submit=submit>
                            {(!existing && agents.with_value(Vec::is_empty)).then(no_agents)}
                            {(!existing).then(|| view! {
                                <kit::Field id="calendar-automation" label="Automation"><Select name="calendar-automation" value=kind.into()
                                    options=Signal::stored(options(&[("routine","New routine"),("workflow","Schedule workflow")]))
                                    disabled=locked change=Callback::new(move |value| { kind.set(value); workflow.set(String::new()); timing.set(None); }) /></kit::Field>
                                {choose_project.then(|| view! {
                                    <kit::Field id="calendar-dialog-project" label="Project"><Select name="calendar-dialog-project" value=project.into()
                                        options=Signal::derive(move || projects.with_value(|projects| {
                                            let mut options=if kind.get()=="routine" {options(&[("","No project")])}
                                                else {options(&[("","Keep workflow project"),("none","No project")])};
                                            options.extend(projects.iter().filter(|row| !enabled(&row["archived"]))
                                                .map(|row| (text(&row["id"]).to_owned(),fleet.named(text(&row["name"]),machine_of(row).as_deref()))));
                                            options
                                        })) disabled=locked change=Callback::new(move |value| { project.set(value); workflow.set(String::new()); }) />
                                    </kit::Field>
                                })}
                                {if is_routine {
                                    view! { <kit::Field id="calendar-owner" label="Agent"><Select name="calendar-owner" value=owner
                                        options=available_agents disabled=Signal::derive(move || locked.get() || available_agents.with(Vec::is_empty))
                                        change=Callback::new(move |value| selected_agent.set(value)) /></kit::Field> }.into_any()
                                } else {
                                    view! { <kit::Field id="calendar-workflow" label="Workflow"><Select name="calendar-workflow" value=workflow.into()
                                        options=Signal::derive(move || {
                                            let mut options = options(&[("","Choose workflow")]);
                                            options.extend(choices.get().unwrap_or_default().into_iter().map(|(_,id,name)| (id,name))); options
                                        }) disabled=locked change=Callback::new(move |value| workflow.set(value)) /></kit::Field> }.into_any()
                                }}
                            })}
                            {if moving || !is_routine {
                                view! {
                                    <div class="k-grid-2"><kit::Field id="calendar-date" label="Date"><input id="calendar-date" name="date" type="date" class="k-input" value=day disabled=locked required /></kit::Field>
                                    <kit::Field id="calendar-time" label="Time"><input id="calendar-time" name="time" type="time" class="k-input" value=time disabled=locked required /></kit::Field></div>
                                    {(!moving).then(|| view! {
                                        <kit::Field id="calendar-repeat" label="Repeat every (minutes)"><input id="calendar-repeat" name="minutes" class="k-input" type="number" min="1" max="525600" step="any"
                                            value=flow_schedule["interval_ms"].as_i64().map(|value| (value as f64 / 60_000.0).to_string()).unwrap_or_default() disabled=locked /></kit::Field>
                                        <kit::Field id="calendar-input" label="Scheduled input"><textarea id="calendar-input" class="k-input k-textarea" name="input" maxlength="16000" disabled=locked>{text(&flow_schedule_input["input"]).to_owned()}</textarea></kit::Field>
                                    })}
                                }.into_any()
                            } else if !existing || !routine_row.is_null() {
                                view! {
                                    <kit::Field id="calendar-name" label="Name"><input id="calendar-name" name="name" class="k-input" maxlength="80" required disabled=locked value=text(&routine_row["name"]).to_owned() /></kit::Field>
                                    <kit::Field id="calendar-prompt" label="Prompt"><textarea id="calendar-prompt" name="prompt" class="k-input k-textarea" maxlength="16000" required disabled=locked>{text(&routine_prompt["prompt"]).to_owned()}</textarea></kit::Field>
                                    <schedule::ScheduleFields initial next_at=at interval_ms=routine_interval zone=routine_zone
                                        interval_anchor=slot_anchor.into() active=Signal::stored(true) locked machine output=timing />
                                }.into_any()
                            } else { kit::skeleton(2,"Loading schedule...").into_any() }}
                        </form>
                    }.into_any()
                }
            }}
        </kit::Dialog>
        {confirmation}
    }
}
