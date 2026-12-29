use super::*;
use fleet::{machine_of, no_agents, Fleet, Missing, Pager};
use schedule::{format, merge, routine_timing, ScheduleFields};

mod detail;
mod editor;
mod webhook;
use detail::RoutineDetail;
use editor::RoutineEditor;
use webhook::Webhook;

const HUB_KEY: &str = "minarbot:routine-hub-command";
const TEMPLATES: &[(&str, &str, &str)] = &[
    (
        "linear",
        "Linear issue",
        "Summarize the Linear issue and identify its next step.",
    ),
    (
        "sentry",
        "Sentry alert",
        "Summarize the Sentry alert and suggest a first diagnostic step.",
    ),
    (
        "github",
        "GitHub issue",
        "Summarize the GitHub issue and identify its next step.",
    ),
    ("schedule", "Schedule", ""),
];

fn hub_request(_: &str, value: Value) -> Result<Request, String> {
    let id = text(&value["routine"]);
    let action = text(&value["action"]);
    if !valid_id(id)
        || !matches!(action, "test" | "edit" | "delete")
        || value["data"]["revision"].as_i64().is_none()
    {
        return Err("Saved routine request could not be read.".into());
    }
    Request::restore(
        format!("/api/routines/{id}/{action}"),
        value["data"].clone(),
        value,
    )
}

fn hub_command(id: &str, action: &str, body: Value) -> Request {
    Request::new(
        format!("/api/routines/{id}/{action}"),
        body,
        |body| json!({"routine":id,"action":action,"data":body}),
    )
}

fn edit_payload(routine: &Value, active: bool) -> Value {
    let mut body = json!({"revision":routine["revision"],"name":routine["name"],"prompt":routine["prompt"],
        "project":routine["project"],"reportTo":routine["report_to"],"enabled":active,"trigger":routine["trigger"]});
    merge(&mut body, routine_timing(routine, "UTC"));
    body
}

fn routine_status(row: &Value, list: bool) -> &str {
    let (state, paused, quiet) = if list {
        ("last_status", "last_paused", "last_no_update")
    } else {
        ("status", "paused", "no_update")
    };
    if enabled(&row[paused]) {
        "Paused"
    } else if enabled(&row[quiet]) {
        "No updates"
    } else {
        row[state].as_str().map(status).unwrap_or("Never run")
    }
}

fn report(routine: &Value) -> String {
    match text(&routine["report_to"]) {
        "direct" => "Owner agent's direct chat".into(),
        "run" | "" => "Run conversation".into(),
        _ => routine["report_section"]
            .as_str()
            .unwrap_or("Section")
            .to_owned(),
    }
}

fn date_text(at: i64) -> String {
    format(at, "en-US", &[])
}

pub(crate) fn relative(at: i64) -> String {
    use js_sys::{Array, Intl, Object, Reflect};
    let delta = (at as f64 - js_sys::Date::now()) / 1000.0;
    let absolute = delta.abs();
    let (amount, unit) = if absolute < 60.0 {
        (delta, "second")
    } else if absolute < 3600.0 {
        (delta / 60.0, "minute")
    } else if absolute < 86400.0 {
        (delta / 3600.0, "hour")
    } else {
        (delta / 86400.0, "day")
    };
    let opts = Object::new();
    let _ = Reflect::set(&opts, &"numeric".into(), &"auto".into());
    Intl::RelativeTimeFormat::new(&Array::of1(&"en".into()), &opts)
        .format(amount.round(), unit)
        .as_string()
        .unwrap_or_default()
}

pub(super) use crate::routine_label::trigger as trigger_label;

#[derive(Clone)]
enum Editor {
    New(Option<&'static str>),
    Edit(Value),
}

pub(crate) fn routines_page() -> impl IntoView {
    let fleet = Fleet::shown();
    let agents = fleet.agents();
    let projects = fleet
        .list("projects", "next_after", |_, _| {
            Some("/api/projects".into())
        })
        .query;
    let editing = RwSignal::new(None::<Editor>);
    let template = RwSignal::new(false);
    let open = RwSignal::new(None::<Value>);
    let webhook = RwSignal::new(false);
    let search = RwSignal::new(String::new());
    let opened = window().location().search().unwrap_or_default();
    let agent = RwSignal::new(id_param(&opened, "agent").unwrap_or_default());
    let state = RwSignal::new(String::new());
    let trigger = RwSignal::new(String::new());
    let project = RwSignal::new(id_param(&opened, "project").unwrap_or_default());
    let filter = Memo::new(move |_| {
        (
            search.get(),
            agent.get(),
            state.get(),
            trigger.get(),
            project.get(),
        )
    });
    let list = fleet.list("routines", "next_after", move |_, after| {
        filter.with_untracked(|(search, agent, state, trigger, project)| {
            Some(url(
                "/api/routines",
                &[
                    ("search", search),
                    ("agent", agent),
                    ("enabled", state),
                    ("trigger", trigger),
                    ("project", project),
                    ("after", after.unwrap_or_default()),
                ],
            ))
        })
    });
    let query = list.query;
    Effect::watch(move || filter.get(), move |_, _, _| list.reset(), false);
    query.poll(1200, || true);
    let hub = Journal::new(HUB_KEY.to_owned(), hub_request);
    let (confirm, confirmation) = kit::confirmation();
    let notice = RwSignal::new(String::new());
    let done = Callback::new(move |value: Value| {
        if enabled(&value["deleted"]) {
            open.set(None);
            if let Some(router) = crate::router::get() {
                router.replace(&routine_url(None));
            }
            notice.set("Routine deleted. Existing run conversations are retained.".into());
        } else if value["thread"].as_str().is_some_and(valid_id) {
            notice.set("Run accepted. Open Overview to follow its progress.".into());
        } else {
            notice.set("Routine updated.".into());
            open.update(|open| {
                if let Some(row) = open.as_mut().filter(|row| row["id"] == value["id"]) {
                    merge(row, value.clone());
                }
            });
        }
        query.reload.run(());
    });
    // The open routine follows `?routine=`, so Back and reload keep it.
    Effect::new(move |_| {
        let Some(router) = crate::router::get() else {
            return;
        };
        let (path, wanted) = router.with_url(|url| {
            (
                url.split('?').next() == Some("/routines"),
                routine_param(url),
            )
        });
        if !path {
            return;
        }
        match wanted {
            None => {
                if open.with_untracked(Option::is_some) {
                    open.set(None);
                    webhook.set(false);
                    query.reload.run(());
                }
            }
            Some(id) => {
                if open.with_untracked(|open| {
                    open.as_ref().is_some_and(|row| row["id"] == id.as_str())
                }) {
                    return;
                }
                if let Some(row) = query.data.with(|data| {
                    data.as_ref().and_then(|data| {
                        rows(&data["routines"])
                            .iter()
                            .find(|row| row["id"] == id.as_str())
                            .cloned()
                    })
                }) {
                    notice.set(String::new());
                    webhook.set(false);
                    open.set(Some(row));
                }
            }
        }
    });
    Effect::new(move |_| {
        if let Some(data) = query.data.get() {
            if let Some(current) = open.get_untracked() {
                if let Some(row) = rows(&data["routines"]).iter().find(|row| {
                    row["id"] == current["id"]
                        && number(&row["revision"]) >= number(&current["revision"])
                }) {
                    if row != &current {
                        open.set(Some(row.clone()));
                    }
                }
            }
        }
    });
    let edit_saved = Callback::new(move |value: Value| {
        let value = fleet::on(fleet.home(text(&value["agent"])).as_deref(), value);
        let native_webhook =
            open.with_untracked(Option::is_none) && value["webhook_source"].is_string();
        let updated =
            open.with_untracked(|open| open.as_ref().is_some_and(|row| row["id"] == value["id"]));
        if native_webhook {
            if let Some(id) = value["id"].as_str().filter(|id| valid_id(id)) {
                crate::router::push(&routine_url(Some(id)));
            }
            open.set(Some(value));
            webhook.set(true);
        } else if updated {
            open.update(|row| {
                if let Some(row) = row {
                    merge(row, value);
                }
            });
        }
        editing.set(None);
        query.reload.run(());
    });
    let locked = Signal::derive(move || hub.locked());
    let blocked = Signal::derive(move || hub.locked() || fleet.places.with(Vec::is_empty));
    let back = Callback::new(move |_| {
        if webhook.get_untracked() {
            webhook.set(false);
        } else if let Some(router) = crate::router::get() {
            router.up(&routine_url(None));
        } else {
            open.set(None);
            query.reload.run(());
        }
    });
    let active_filters = move || {
        filter.with(|parts| {
            !parts.0.is_empty()
                || !parts.1.is_empty()
                || !parts.2.is_empty()
                || !parts.3.is_empty()
                || !parts.4.is_empty()
        })
    };
    let show_filters = move || {
        active_filters()
            || query.data.with(|value| {
                value
                    .as_ref()
                    .is_some_and(|value| !rows(&value["routines"]).is_empty())
            })
    };
    let member_of = move |project: &str, agent: &str| {
        projects.data.with(|data| {
            let mut projects = data.iter().flat_map(|data| rows(&data["projects"]));
            projects.any(|row| {
                row["id"] == project
                    && rows(&row["members"])
                        .iter()
                        .any(|row| row["agent"] == agent)
            })
        })
    };
    let selected_owner = Signal::derive(move || {
        let agents = agents.get();
        if let Some((id, _)) = agents.iter().find(|(id, _)| {
            storage()
                .ok()
                .and_then(|storage| {
                    storage
                        .get_item(&format!("minarbot:routine-command:{id}"))
                        .ok()
                        .flatten()
                })
                .is_some()
        }) {
            return id.clone();
        }
        let selected = agent.get();
        if !selected.is_empty() {
            return selected;
        }
        // In a project, its first agent.
        let project = project.get();
        let member = agents.iter().find(|(id, _)| member_of(&project, id));
        let first = member.or(agents.first());
        first.map(|(id, _)| id.clone()).unwrap_or_default()
    });
    // `new` opens the form for the agent or project in the URL.
    if opened.contains("new=1") {
        let waiting = RwSignal::new(true);
        Effect::new(move |_| {
            let loading = projects.busy.get();
            if !loading && waiting.get_untracked() {
                waiting.set(false);
                if let Some(router) = crate::router::get() {
                    router.replace(&routine_url(None));
                }
                editing.set(Some(Editor::New(None)));
            }
        });
    }
    let new_routine = move || {
        view! {
            <button type="button" class="k-btn k-btn--md k-btn--primary" disabled=blocked
                on:click=move |_| editing.set(Some(Editor::New(None)))>{kit::icon(kit::icons().plus)}"New routine"</button>
        }
    };
    route_page(view! {
        <Show when=move || open.with(Option::is_none)>
            <div class="k-page bs-root routines-hub">
                <PageHead title="Routines" description="Single recurring or manual task for one agent." actions=kit::content(move || view! {
                    <kit::Button label=kit::text("New from template") disabled=blocked on_click=move || template.set(true) />
                    {new_routine()}
                }) />
                <Show when=show_filters>
                    <div class="routine-filters">
                        <kit::Field id="routine-search" label="Search routines"><input id="routine-search" class="k-input" type="search" maxlength="80"
                            placeholder="Search by name" prop:value=search on:input=move |event| search.set(event_target_value(&event)) /></kit::Field>
                        <kit::Field id="routine-agent" label="Agent"><Select name="routine-agent" value=agent.into()
                            options=Signal::derive(move || {let mut list=options(&[("","All agents")]);list.extend(agents.get());list})
                            change=Callback::new(move |value| agent.set(value)) /></kit::Field>
                        <kit::Field id="routine-status" label="Status"><Select name="routine-status" value=state.into()
                            options=Signal::stored(options(&[("","All statuses"),("1","Enabled"),("0","Disabled")]))
                            change=Callback::new(move |value| state.set(value)) /></kit::Field>
                        <kit::Field id="routine-project" label="Project"><Select name="routine-project" value=project.into()
                            options=Signal::derive(move || {
                                let mut list=options(&[("","All projects"),("none","No project")]);
                                if let Some(value)=projects.data.get(){list.extend(project_options(fleet,&value));} list
                            }) change=Callback::new(move |value| project.set(value)) /></kit::Field>
                        <kit::Field id="routine-trigger" label="Trigger"><Select name="routine-trigger" value=trigger.into()
                            options=Signal::stored(options(&[("","All triggers"),("once","Once"),("recurring","Recurring schedule"),("webhook","Webhook"),("manual","Manual"),("script","Local script")]))
                            change=Callback::new(move |value| trigger.set(value)) /></kit::Field>
                    </div>
                </Show>
                <ReadError query label="Reload routines" />
                <Missing fleet list />
                <p role="status" class="k-field__hint" hidden=move || notice.with(String::is_empty)>{notice}</p>
                {move || match query.data.get() {
                    Some(data) if rows(&data["routines"]).is_empty()=>view! {
                        <div class="k-empty">
                            <div class="k-empty__title">{if active_filters() {"No matching routines"} else {"No routines yet"}}</div>
                            {if active_filters() {
                                view! { <kit::Button label=kit::text("Clear filters") on_click=move || {
                                    search.set(String::new());agent.set(String::new());state.set(String::new());trigger.set(String::new());project.set(String::new());
                                } /> }.into_any()
                            } else {
                                ().into_any()
                            }}
                        </div>
                    }.into_any(),
                    Some(data)=>view! {
                        <div class="k-table-wrap" role="region" aria-label="Routines table" tabindex="0"><table class="k-table routine-table"><thead><tr>
                            <th>"Routine"</th><th>"Owner"</th><th>"Project"</th><th>"Report to"</th><th>"Trigger"</th><th>"Last run"</th><th>"Next run"</th><th>"Enabled"</th>
                        </tr></thead><tbody>
                            {rows(&data["routines"]).iter().map(|row| {
                                let value=row.clone();
                                let switch_value=row.clone();
                                let machine=machine_of(row);
                                let device=fleet.label(machine.as_deref());
                                let name=text(&row["name"]).to_owned();
                                let id=text(&row["id"]).to_owned();
                                let owner=text(&row["owner_name"]).to_owned();
                                let active=enabled(&row["enabled"]);
                                let done_loop=row["loop"]["reason"].is_string();
                                let at=number(&row["next_at"]);
                                let avatar=ui::local_agents().into_iter().find(|agent| machine.is_none() && row["agent"]==agent.id)
                                    .filter(|agent| agent.avatar_revision>0)
                                    .map(|agent| format!("/api/agents/{}/avatar/image?v={}",agent.id,agent.avatar_revision));
                                let flow_agents=number(&row["flow_agents"]);
                                let last=last_run_link(row);
                                view! { <tr>
                                    <td><button type="button" class="routine-name k-link" on:click=move |_| {
                                        notice.set(String::new());
                                        if let Some(id) = value["id"].as_str() { crate::router::push(&routine_url(Some(id))); }
                                        open.set(Some(value.clone()));
                                    }>{name.clone()}</button>{(flow_agents>1).then(|| kit::badge("neutral",format!("{flow_agents} agents")))}</td>
                                    <td><span class="routine-owner"><span class="avatar bs-avatar routine-avatar" aria-hidden="true">
                                        {avatar.map_or_else(||crate::mascot::face(&owner),|src|view!{<img src=src alt="" />}.into_any())}
                                    </span><span>{owner.clone()}{device.map(|device| view! { <span class="k-field__hint routine-device">{device}</span> })}</span></span></td>
                                    <td>{row["project_name"].as_str().map_or_else(
                                        || view! { <span class="k-field__hint">"No project"</span> }.into_any(),
                                        |project| project.to_owned().into_any(),
                                    )}</td>
                                    <td>{report(row)}</td><td>{trigger_label(row)}</td><td>{last}</td>
                                    <td>{if active && row["trigger"]=="schedule" {view! { <time datetime=iso(at) title=date_text(at)>{relative(at)}</time> }.into_any()}
                                        else {view! { <span class="k-field__hint">{if active {"On demand"} else if done_loop {"Finished"} else {"Paused"}}</span> }.into_any()}}</td>
                                    <td><ui::Switch label=format!("Enable {name}") checked=Signal::stored(active)
                                        disabled=Signal::derive(move || done_loop || locked.get()) change=Callback::new(move |active| {
                                            hub.submit(hub_command(&id,"edit",edit_payload(&switch_value,active)).on(machine.clone()),done);
                                        }) /></td>
                                </tr> }
                            }).collect_view()}
                        </tbody></table></div>
                    }.into_any(),
                    None if !query.error.with(String::is_empty) || fleet.places.with(Vec::is_empty)=>().into_any(),
                    None=>kit::skeleton(4,"Loading routines...").into_any(),
                }}
                <Pager list previous="Previous routines" next="Next routines" />
            </div>
        </Show>
        <Recovery journal=hub done confirm />
        <Show when=move || open.with(Option::is_some) && !webhook.get()>
            <fleet::On machine=open.with_untracked(|row| row.as_ref().and_then(machine_of))>
                <RoutineDetail open hub done notice back confirm edit=Callback::new(move |_| {
                    if let Some(row)=open.get_untracked(){editing.set(Some(Editor::Edit(row)));}
                }) webhook=Callback::new(move |_| webhook.set(true)) />
            </fleet::On>
        </Show>
        {move || webhook.get().then(|| open.get_untracked().map(|row| view! {
            <fleet::On machine=machine_of(&row)><Webhook row=row.clone() back confirm /></fleet::On>
        })).flatten()}
        <kit::Dialog id="routine-template-picker" title=kit::text("New from template") open=template on_close=move || template.set(false)>
            <kit::Card>{TEMPLATES.iter().map(|(id,name,_)| {
                let id=*id;
                view! { <ui::Row title=*name icon=id click=Callback::new(move |_| {
                    template.set(false);editing.set(Some(Editor::New(Some(id))));
                }) /> }
            }).collect_view()}</kit::Card>
        </kit::Dialog>
        {move || editing.get().map(|editor| {
            let owner=match &editor { Editor::Edit(row)=>text(&row["agent"]).to_owned(), Editor::New(_)=>selected_owner.get_untracked() };
            let within=project.with_untracked(|id| untrack(|| member_of(id,&owner)).then(|| id.clone())).unwrap_or_default();
            view! { <RoutineEditor owner editor within fleet projects confirm saved=edit_saved close=Callback::new(move |_| editing.set(None)) /> }
        })}
        {confirmation}
    })
}

fn id_param(query: &str, name: &str) -> Option<String> {
    let params = web_sys::UrlSearchParams::new_with_str(query).ok()?;
    let id = params.get(name).filter(|id| valid_id(id))?;
    Some(id.to_ascii_lowercase())
}

/// The routine `?routine=` opens, when it names one.
fn routine_param(url: &str) -> Option<String> {
    id_param(url.split_once('?')?.1, "routine")
}

/// The current Routines URL with `routine` set to `id`, or removed.
fn routine_url(id: Option<&str>) -> String {
    let current = crate::router::current();
    let query = current.split_once('?').map_or("", |(_, query)| query);
    let Ok(params) = web_sys::UrlSearchParams::new_with_str(query) else {
        return "/routines".into();
    };
    params.delete("new");
    match id {
        Some(id) => params.set("routine", id),
        None => params.delete("routine"),
    }
    let query = String::from(params.to_string());
    if query.is_empty() {
        "/routines".into()
    } else {
        format!("/routines?{query}")
    }
}

pub(super) fn project_options(fleet: Fleet, value: &Value) -> Vec<(String, String)> {
    rows(&value["projects"])
        .iter()
        .map(|value| {
            let name = fleet.named(text(&value["name"]), machine_of(value).as_deref());
            (text(&value["id"]).to_owned(), name)
        })
        .collect()
}

fn last_run_link(row: &Value) -> impl IntoView {
    let label = routine_status(row, true).to_owned();
    let created = text(&row["last_created"]).to_owned();
    let at = js_sys::Date::parse(&created);
    let agent = text(&row["agent"]);
    if let Some(thread) = row["last_thread"]
        .as_str()
        .filter(|thread| valid_id(thread))
    {
        view! { <a class="routine-run k-link" href=conversation(machine_of(row).as_deref(),agent,thread)><span>{label}</span>
            <time datetime=created>{if at.is_finite(){relative(at as i64)}else{String::new()}}</time></a> }.into_any()
    } else {
        view! { <span class="k-field__hint">"Never run"</span> }.into_any()
    }
}
