use super::*;
use fleet::{machine_of, no_agents, Fleet, Missing};
use schedule::{date_label, device_zone, formatter, merge, resolve, routine_timing, wall_time};
use std::collections::BTreeMap;
use wasm_bindgen::{closure::Closure, JsCast};

mod dialog;
use dialog::CalendarDialog;

const DAY: i64 = 86_400_000;
const STATUSES: &[(&str, &str)] = &[
    ("scheduled", "Scheduled"),
    ("running", "Running"),
    ("done", "Done"),
    ("failed", "Failed"),
    ("paused", "Paused"),
    ("no_update", "No update"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Period {
    Month,
    Week,
    Day,
}

impl Period {
    fn name(self) -> &'static str {
        match self {
            Self::Month => "Month",
            Self::Week => "Week",
            Self::Day => "Day",
        }
    }
    fn count(self) -> i64 {
        match self {
            Self::Month => 42,
            Self::Week => 7,
            Self::Day => 1,
        }
    }
}

fn day_key(at: i64) -> String {
    iso(at).chars().take(10).collect()
}
fn parse_day(day: &str) -> i64 {
    js_sys::Date::parse(day) as i64
}

fn first_day(at: i64, period: Period) -> i64 {
    if period == Period::Day {
        return at;
    }
    let start = if period == Period::Month {
        at - (i64::from(date_at(at).get_utc_date()) - 1) * DAY
    } else {
        at
    };
    start - i64::from((date_at(start).get_utc_day() + 6) % 7) * DAY
}

fn step(at: i64, period: Period, direction: i64) -> i64 {
    if period != Period::Month {
        return at + direction * period.count() * DAY;
    }
    let date = date_at(at);
    let _ = date.set_utc_date(1);
    let month = i64::from(date.get_utc_month()) + direction;
    if month == -1 {
        let _ = date.set_utc_full_year(date.get_utc_full_year().saturating_sub(1));
        let _ = date.set_utc_month(11);
    } else {
        let _ = date.set_utc_month(month as u32);
    }
    date.get_time() as i64
}

#[derive(Clone)]
struct Selection {
    item: Option<Value>,
    slot: Option<(String, String)>,
}

pub fn calendar_page(active: Signal<bool>) -> impl IntoView {
    let page = NodeRef::<leptos::html::Main>::new();
    Effect::watch(
        move || active.get(),
        move |is_active, _, _| {
            if *is_active {
                request_animation_frame(move || {
                    if !active.get_untracked() {
                        return;
                    }
                    if let Some(heading) = page
                        .get_untracked()
                        .and_then(|page| page.query_selector("h1").ok().flatten())
                        .and_then(|heading| heading.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        let _ = heading.focus();
                    }
                });
            }
        },
        false,
    );
    view! {
        <main node_ref=page class="chat page-view bs-root automation-calendar-route"
            hidden=move || !active.get() inert=move || !active.get()>
            <div class="page-scroll"><div class="page legacy is-wide">
                <div class="k-page bs-root calendar-page"><Calendar project=None active /></div>
            </div></div>
        </main>
    }
}

#[component]
pub(crate) fn Calendar(
    project: Option<Value>,
    #[prop(default = Signal::stored(true))] active: Signal<bool>,
) -> impl IntoView {
    let fixed = StoredValue::new(project);
    let fleet = if fixed.with_value(Option::is_some) {
        Fleet::here()
    } else {
        Fleet::shown()
    };
    let projects = fleet
        .list("projects", "next_after", |_, _| {
            Some("/api/projects".into())
        })
        .query;
    let zone = RwSignal::new(device_zone());
    let today = move || parse_day(&wall_time(js_sys::Date::now() as i64, &zone.get()).0);
    let date = RwSignal::new(None::<i64>);
    let period = RwSignal::new(Period::Month);
    let focused = move || date.get().unwrap_or_else(today);
    let project = RwSignal::new(fixed.with_value(|project| {
        project
            .as_ref()
            .map(|project| text(&project["id"]).to_owned())
            .unwrap_or_default()
    }));
    let agent = RwSignal::new(String::new());
    let kind = RwSignal::new(String::new());
    let state = RwSignal::new(String::new());
    let selection = RwSignal::new(None::<Selection>);
    let dragging = RwSignal::new(None::<Value>);
    let drop_day = RwSignal::new(String::new());
    let notice = RwSignal::new("");
    let path = Memo::new(move |_| {
        let start = first_day(focused(), period.get());
        let start_key = day_key(start);
        let end = day_key(start + period.get().count() * DAY);
        let values = [
            ("project", project.get()),
            ("agent", agent.get()),
            ("kind", kind.get()),
            ("status", state.get()),
        ];
        let mut pairs = vec![("start", start_key.as_str()), ("end", end.as_str())];
        pairs.extend(
            values
                .iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(key, value)| (*key, value.as_str())),
        );
        url("/api/automation-calendar", &pairs)
    });
    let list = fleet.list("items", "next_after", move |place, _| {
        // A chosen agent narrows the calendar to its machine.
        let agent = agent.get_untracked();
        let elsewhere = !agent.is_empty() && untrack(move || fleet.home(&agent)) != place.machine;
        (!elsewhere).then(|| path.get_untracked())
    });
    let query = list.query;
    Effect::watch(
        move || active.get(),
        move |is_active, _, _| {
            if *is_active {
                query.reload.run(());
            } else {
                selection.set(None);
                dragging.set(None);
                drop_day.set(String::new());
            }
        },
        false,
    );
    let events = Memo::new(move |_| {
        query.data.with(|value| {
            value
                .as_ref()
                .map(|value| (value["items"].clone(), enabled(&value["truncated"])))
        })
    });
    Effect::watch(
        move || path.get(),
        move |_, _, _| {
            query.data.set(None);
            query.reload.run(());
        },
        false,
    );
    Effect::new(move |_| {
        if let Some(new_zone) = query.data.with(|data| {
            data.as_ref()
                .and_then(|value| value["zone"].as_str().map(str::to_owned))
        }) {
            if zone.get_untracked() != new_zone {
                zone.set(new_zone);
            }
        }
    });
    query.poll(5000, move || active.get_untracked());
    Effect::new(move |_| {
        if !active.get() {
            return;
        }
        for place in fleet.places.get() {
            let stream = "/api/automation-calendar/stream";
            let stream = machine_scope::api_on(place.machine.as_deref(), stream);
            let Ok(source) = web_sys::EventSource::new(&stream) else {
                continue;
            };
            let changed = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| query.reload.run(()));
            source.set_onmessage(Some(changed.as_ref().unchecked_ref()));
            let source = StoredValue::new_local(source);
            let changed = StoredValue::new_local(changed);
            on_cleanup(move || {
                source.with_value(|source| {
                    source.set_onmessage(None);
                    source.close();
                });
                changed.dispose();
            });
        }
    });
    let archived = fixed.with_value(|project| {
        project
            .as_ref()
            .is_some_and(|project| enabled(&project["archived"]))
    });
    let agents = Signal::derive(move || {
        let agents = fleet.agents().get();
        fixed.with_value(|project| match project {
            Some(project) => agents
                .into_iter()
                .filter(|(id, _)| {
                    rows(&project["members"])
                        .iter()
                        .any(|member| member["agent"] == *id)
                })
                .collect(),
            None => agents,
        })
    });
    let ready = move || !archived && query.data.with(Option::is_some);
    let add = Callback::new(move |(date, time)| {
        selection.set(Some(Selection {
            item: None,
            slot: Some((date, time)),
        }))
    });
    let filters = [
        ("calendar-project", "Filter by project", project, Signal::derive(move || {
            let mut options = options(&[("","All projects"),("none","No project")]);
            if let Some(value) = projects.data.get() {
                options.extend(routines::project_options(fleet, &value));
            }
            options
        })),
        ("calendar-agent", "Filter by agent", agent, Signal::derive(move || {
            let mut options = options(&[("","All agents")]); options.extend(agents.get()); options
        })),
        ("calendar-kind", "Filter by kind", kind, Signal::stored(options(&[("","All kinds"),("routine","Routines"),("workflow","Workflows")]))),
        ("calendar-status", "Filter by status", state, Signal::derive(|| {
            let mut options = options(&[("","All statuses")]); options.extend(super::options(STATUSES)); options
        })),
    ].into_iter().filter(|(id,_,_,_)| *id != "calendar-project" || fixed.with_value(Option::is_none))
        .map(|(id,label,value,options)| view! {
            <Select name=id label=label value=value.into() options small=true change=Callback::new(move |next| value.set(next)) />
        }).collect_view();
    let add_slot = move |date: String, time: String, day_label: &str, hourly: bool| {
        let label = if hourly {
            format!("Add automation on {day_label} at {time}")
        } else {
            format!("Add automation on {day_label}")
        };
        view! { <button type="button" class="k-icon-btn calendar-add" aria-label=label disabled=move || !ready()
        on:click=move |_| add.run((date.clone(),time.clone()))>{kit::icon(kit::icons().plus)}</button> }
    };
    let event = move |item: Value, compact: bool, time: String| {
        let kind = if item["kind"] == "routine" {
            "Routine"
        } else {
            "Workflow"
        };
        let name = text(&item["title"]).to_owned();
        let status_value = text(&item["status"]).to_owned();
        let label = status(&status_value).to_owned();
        let count = number(&item["count"]);
        let spoken = format!(
            "{name}, {kind}, {label}, {time}{}",
            if count > 1 {
                format!(", {count} occurrences")
            } else {
                String::new()
            }
        );
        let mut context = label;
        if !compact {
            if let Some((_, name)) = agents
                .get()
                .into_iter()
                .find(|(id, _)| item["agent"] == *id)
            {
                context.push_str(&format!(" · {name}"));
            }
            if fixed.with_value(Option::is_none) {
                projects.data.with(|projects| {
                    let project = projects.as_ref().and_then(|data| {
                        rows(&data["projects"])
                            .iter()
                            .find(|row| row["id"] == item["project"])
                    });
                    if let Some(project) = project {
                        context.push_str(&format!(" · {}", text(&project["name"])));
                    }
                });
            }
        }
        let can_drag = item["status"] == "scheduled" && enabled(&item["editable"]) && !archived;
        let dragged = item.clone();
        let drag_name = name.clone();
        let tooltip = format!("{name} · {kind} · {context}");
        view! {
            <button type="button" class="calendar-event" aria-label=spoken title=tooltip data-status=status_value
                draggable=can_drag.to_string()
                on:dragstart=move |event: web_sys::DragEvent| {
                    if !can_drag { return; }
                    if let Some(data) = event.data_transfer() {
                        let _ = data.set_data("text/plain", &drag_name);
                        data.set_effect_allowed("move");
                    }
                    dragging.set(Some(dragged.clone()));
                }
                on:dragend=move |_| { dragging.set(None); drop_day.set(String::new()); }
                on:click=move |_| selection.set(Some(Selection {item:Some(item.clone()),slot:None}))>
                <span class="calendar-event__main"><ui::Icon name=if kind=="Routine" {"calendar"} else {"workflow"} />
                    <span class="calendar-event__name">{name}</span></span>
                <span class="calendar-event__meta"><span>{if count > 1 { format!("{count} runs") } else { time }}</span>
                    <span class="calendar-event__status">{context}</span></span>
            </button>
        }
    };
    let drop_at = Callback::new(move |(day, time): (String, Option<String>)| {
        drop_day.set(String::new());
        if let Some(item) = dragging.get_untracked() {
            let (old_day, old_time) = wall_time(number(&item["at"]), &zone.get_untracked());
            let time = time.unwrap_or_else(|| old_time.clone());
            if day != old_day || time != old_time {
                selection.set(Some(Selection {
                    item: Some(item),
                    slot: Some((day, time)),
                }));
            }
        }
        dragging.set(None);
    });
    let period_signal = period;
    let contents = move || {
        let Some((items, truncated)) = events.get() else {
            return if query.error.with(String::is_empty) && !fleet.places.with(Vec::is_empty) {
                kit::skeleton(3, "Loading automation calendar...").into_any()
            } else {
                ().into_any()
            };
        };
        let focus = focused();
        let period = period.get();
        let start = first_day(focus, period);
        let zone = zone.get();
        let today = today();
        let full_date = formatter("en-US", &[("timeZone", "UTC"), ("dateStyle", "full")]);
        let local_day = formatter(
            "sv-SE",
            &[
                ("timeZone", &zone),
                ("year", "numeric"),
                ("month", "2-digit"),
                ("day", "2-digit"),
            ],
        );
        let clock = formatter(
            "en-GB",
            &[
                ("timeZone", &zone),
                ("hour", "2-digit"),
                ("minute", "2-digit"),
                ("hourCycle", "h23"),
            ],
        );
        let event = |item: Value, compact| {
            let time = clock(number(&item["at"]));
            event(item, compact, time)
        };
        let mut days: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for item in rows(&items) {
            days.entry(local_day(number(&item["at"])))
                .or_default()
                .push(item.clone());
        }
        let focus_key = day_key(focus);
        let grid = if period == Period::Day {
            let day = focus_key.clone();
            let label = full_date(focus);
            let mut by_hour: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for item in days.get(&day).into_iter().flatten() {
                let time = clock(number(&item["at"]));
                by_hour
                    .entry(time.chars().take(2).collect())
                    .or_default()
                    .push(item.clone());
            }
            view! { <ol class="calendar-day calendar-wide" aria-label="Hourly calendar">
                {(0..24).map(|hour| {
                    let key = format!("{hour:02}");
                    let time = format!("{key}:00");
                    let date = day.clone();
                    let target = time.clone();
                    let click_date = day.clone();
                    let click_time = time.clone();
                    let drop_key = format!("{date}{time}");
                    view! { <li data-drop={let key=drop_key.clone(); move || (drop_day.get() == key).then_some("")}
                        on:dragover=move |event| {
                            if dragging.with_untracked(Option::is_some) { event.prevent_default(); drop_day.set(drop_key.clone()); }
                        }
                        on:dragleave=move |_| drop_day.set(String::new())
                        on:drop=move |event| { event.prevent_default(); drop_at.run((date.clone(),Some(target.clone()))); }
                        on:click=move |event| {
                            let on_button=event.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                                .is_some_and(|element| element.closest("button").is_ok_and(|button| button.is_some()));
                            if !on_button && ready() { add.run((click_date.clone(),click_time.clone())); }
                        }>
                        <span class="calendar-day__hour">{time.clone()}</span>
                        <div class="calendar-day__events">{by_hour.remove(&key).unwrap_or_default().into_iter().map(|item| event(item,false)).collect_view()}</div>
                        {add_slot(day.clone(), time, &label, true)}
                    </li> }
                }).collect_view()}
            </ol> }.into_any()
        } else {
            let label = format!("{} calendar", period.name());
            view! { <div class=format!("calendar-grid calendar-wide calendar-grid--{}",period.name().to_lowercase()) aria-label=label>
                {["Mon","Tue","Wed","Thu","Fri","Sat","Sun"].into_iter().map(|day| view! { <div class="calendar-grid__weekday">{day}</div> }).collect_view()}
                {(0..period.count()).map(|index| {
                    let at = start + index * DAY;
                    let day = day_key(at);
                    let label = full_date(at);
                    let outside = period == Period::Month && date_at(at).get_utc_month() != date_at(focus).get_utc_month();
                    let day_items = days.get(&day).map(Vec::as_slice).unwrap_or_default();
                    let limit = if period == Period::Month { 3 } else { day_items.len() };
                    let more = day_items.len().saturating_sub(limit);
                    let hover = day.clone();
                    let drop = day.clone();
                    let target = day.clone();
                    let click_day = day.clone();
                    let view_day = move || { date.set(Some(at)); period_signal.set(Period::Day); };
                    view! { <section class="calendar-cell" aria-label=label.clone() data-outside=outside.then_some("")
                        data-drop=move || (drop_day.get() == hover).then_some("")
                        on:dragover=move |event: web_sys::DragEvent| {
                            if dragging.with_untracked(Option::is_some) { event.prevent_default(); drop_day.set(target.clone()); }
                        }
                        on:dragleave=move |_| drop_day.set(String::new())
                        on:click=move |event| {
                            if event.target() == event.current_target() && ready() {add.run((click_day.clone(),"09:00".into()));}
                        }
                        on:drop=move |event| { event.prevent_default(); drop_at.run((drop.clone(),None)); }>
                        <div class="calendar-cell__head"><button type="button" class="k-btn k-btn--sm k-btn--ghost"
                            aria-label=format!("View {label}") aria-current=(at == today).then_some("date")
                            on:click=move |_| view_day()>{date_at(at).get_utc_date()}</button>{add_slot(day,"09:00".into(),&label,false)}</div>
                        {day_items.iter().take(limit).cloned().map(|item| event(item,true)).collect_view()}
                        {(more > 0).then(|| view! { <button type="button" class="k-btn k-btn--sm k-btn--ghost calendar-more" on:click=move |_| view_day()>{format!("+{more} more")}</button> })}
                    </section> }
                }).collect_view()}
            </div> }.into_any()
        };
        if days.is_empty() {
            days.insert(focus_key, Vec::new());
        }
        view! {
            {truncated.then(|| view! { <kit::Alert tone="warn">"Showing up to 500 items. Use filters or a shorter view to see more."</kit::Alert> })}
            {grid}
            <div class="calendar-agenda" aria-label="Agenda">{days.into_iter().map(|(day,items)| {
                let label = full_date(parse_day(&day));
                view! { <section class="calendar-agenda__date" aria-label=label.clone()>
                    <div class="calendar-agenda__head"><h3>{date_label(&day,&[("weekday","long"),("month","short"),("day","numeric")])}</h3>{add_slot(day.clone(),"09:00".into(),&label,false)}</div>
                    {if items.is_empty() { kit::empty("No automations in this range",String::new()).into_any() }
                      else { items.into_iter().map(|item| event(item,false)).collect_view().into_any() }}
                </section> }
            }).collect_view()}</div>
        }.into_any()
    };
    let download = fixed.with_value(|project| {
        project.as_ref().map(|project| {
            machine_scope::api(&url(
                "/api/automation-calendar/routines.ics",
                &[("project", text(&project["id"]))],
            ))
        })
    });
    let actions = kit::content(move || {
        view! {
            <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=move || !ready()
                on:click=move |_| add.run((day_key(focused()),"09:00".into()))><ui::Icon name="plus" />"Add automation"</button>
        }
    });
    let main = view! {
        <section class="automation-calendar" aria-labelledby="calendar-period-title">
            <div class="calendar-toolbar"><div class="calendar-period"><div class="calendar-period__nav">
                <button type="button" class="k-icon-btn" aria-label=move || format!("Previous {}",period.get().name().to_lowercase())
                    on:click=move |_| date.set(Some(step(focused(),period.get_untracked(),-1)))>{kit::icon(kit::icons().left)}</button>
                <button type="button" class="k-icon-btn" aria-label=move || format!("Next {}",period.get().name().to_lowercase())
                    on:click=move |_| date.set(Some(step(focused(),period.get_untracked(),1)))>{kit::icon(kit::icons().right)}</button>
                <kit::Button label=kit::text("Today") size="sm" variant="ghost" on_click=move || date.set(None) />
            </div><h2 id="calendar-period-title" aria-live="polite">{move || {
                let key = day_key(focused());
                match period.get() {
                    Period::Month => date_label(&key,&[("month","long"),("year","numeric")]),
                    Period::Day => date_label(&key,&[("weekday","long"),("month","long"),("day","numeric")]),
                    Period::Week => {
                        let start = first_day(focused(),Period::Week);
                        format!("{} – {}",date_label(&day_key(start),&[("month","short"),("day","numeric")]),
                            date_label(&day_key(start+6*DAY),&[("month","short"),("day","numeric"),("year","numeric")]))
                    }
                }
            }}</h2></div>
            <div class="calendar-view" role="group" aria-label="Calendar view">
                {[Period::Month,Period::Week,Period::Day].into_iter().map(|choice| view! {
                    <button type="button" class="k-btn k-btn--ghost k-btn--sm" aria-pressed=move || (period.get()==choice).to_string()
                        on:click=move |_| period.set(choice)>{choice.name()}</button>
                }).collect_view()}
            </div></div>
            <div class="calendar-filters">{filters}<span class="calendar-zone" title="Home device time zone">{zone}</span></div>
            <ReadError query />
            <Missing fleet list />
            <div class="sr-only" role="status">{notice}</div>
            {contents}
            {move || selection.get().map(|selected| {
                let initial = StoredValue::new(selected.item.clone().unwrap_or_default());
                let follow = selected.item.is_some() && selected.slot.is_none();
                let live = Memo::new(move |_| {
                    if follow {
                        if let Some(current) = events.with(|data| data.as_ref().and_then(|(items, _)| {
                            initial.with_value(|initial| rows(items).iter().find(|item| item["id"] == initial["id"] && machine_of(item) == machine_of(initial)).cloned())
                        })) { return current; }
                    }
                    initial.get_value()
                });
                let projects = projects.data.with_untracked(|data| data.as_ref().map_or_else(Vec::new, |data| rows(&data["projects"]).to_vec()));
                let machine = selected.item.as_ref().and_then(machine_of).or_else(machine_scope::current);
                view! {
                <fleet::On machine><CalendarDialog selected fleet live=live.into() zone=zone.get_untracked() default_project=project.get_untracked()
                    default_agent=agent.get_untracked() agents=agents.get_untracked() projects archived
                    close=Callback::new(move |_| selection.set(None))
                    saved=Callback::new(move |ran| {
                        notice.set(if ran { "Run requested." } else { "Schedule saved." });
                        selection.set(None);
                        if ran { date.set(None); state.set(String::new()); }
                        query.reload.run(());
                    }) /></fleet::On> }
            })}
        </section>
    };
    match download {
        Some(download) => view! {
            <div class="calendar-in-project">
                <div class="calendar-actions">{actions()}
                    <a class="k-btn k-btn--secondary k-btn--sm" href=download download="minarbot-routines.ics">{kit::icon(kit::icons().download)}"Download routines"</a>
                </div>
                {main}
            </div>
        }.into_any(),
        None => view! { <PageHead title="Automation calendar" actions />{main} }.into_any(),
    }
}

fn calendar_request(_: &str, value: Value) -> Result<Request, String> {
    let path = text(&value["path"]);
    let parts = path.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["", "api", "agents", id, "routines"]
        | ["", "api", "routines", id, "edit" | "test"]
        | ["", "api", "workflows", id, "schedule" | "run"]
            if valid_id(id) =>
        {
            Request::restore(path.into(), value["body"].clone(), value)
        }
        _ => Err("Saved calendar request could not be read.".into()),
    }
}

fn workflow_schedule(previous: &Value) -> Value {
    json!({
        "revision": number(&previous["revision"]),
        "nextAt": previous["next_at"],
        "intervalSeconds": previous["interval_ms"].as_i64().map(|value| value / 1000),
        "input":previous["input"].as_str().unwrap_or_default(),
        "enabled": previous.is_null() || enabled(&previous["enabled"]),
    })
}

fn routine_schedule(previous: &Value, zone: &str, fields: Value) -> Value {
    let mut body = json!({
        "revision":previous["revision"],"name":previous["name"],"prompt":previous["prompt"],
        "enabled": enabled(&previous["enabled"]),
    });
    if fields.get("schedule").is_none() && fields.get("nextAt").is_none() {
        merge(&mut body, routine_timing(previous, zone));
    }
    merge(&mut body, fields);
    body
}

fn move_routine(routine: &Value, from: i64, at: i64, zone: &str) -> Result<Value, String> {
    let zone = routine["schedule_zone"].as_str().unwrap_or(zone);
    let (day, time) = wall_time(at, zone);
    let schedule = &routine["schedule"];
    let next = (number(&routine["next_at"]) + at - from).max(1);
    let spec = match text(&schedule["kind"]) {
        "once" => json!({"kind":"once","date":day,"time":time}),
        "instant" => json!({"kind":"instant","at":at}),
        "interval" => {
            let mut schedule = schedule.clone();
            schedule["anchorAt"] = json!(next);
            schedule
        }
        "cron" => {
            let fields = text(&schedule["expression"])
                .split_whitespace()
                .collect::<Vec<_>>();
            let offset =
                ((parse_day(&day) - parse_day(&wall_time(from, zone).0)) / DAY).rem_euclid(7);
            let simple = |value: &str| value == "*" || value.parse::<u8>().is_ok();
            let invalid = || "Edit the cron expression to move this series.".to_owned();
            let [minute, hour, day, month, days] = fields.as_slice() else {
                return Err(invalid());
            };
            if minute.parse::<u8>().is_err()
                || hour.parse::<u8>().is_err()
                || !simple(day)
                || !simple(month)
                || offset != 0 && (*day != "*" || *month != "*")
            {
                return Err(invalid());
            }
            let shifted = if *days == "*" {
                "*".to_owned()
            } else {
                let mut weekdays = if *days == "1-5" {
                    (1..=5).collect()
                } else {
                    days.split(',')
                        .map(str::parse::<i64>)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| invalid())?
                };
                if weekdays.iter().any(|value| !(0..=6).contains(value)) {
                    return Err(invalid());
                }
                if offset == 0 {
                    days.to_string()
                } else {
                    for day in &mut weekdays {
                        *day = (*day + offset) % 7;
                    }
                    weekdays.sort_unstable();
                    weekdays
                        .iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                }
            };
            let (hour, minute) = time.split_once(':').ok_or_else(invalid)?;
            let hour = hour.parse::<u8>().map_err(|_| invalid())?;
            let minute = minute.parse::<u8>().map_err(|_| invalid())?;
            json!({"kind":"cron","expression":format!("{minute} {hour} {day} {month} {shifted}")})
        }
        _ => {
            return Ok(
                json!({"zone":zone,"nextAt":if routine["interval_ms"].is_null() {at} else {next},
            "intervalSeconds":routine["interval_ms"].as_i64().map(|value|value/1000)}),
            )
        }
    };
    Ok(json!({"zone":zone,"schedule":spec}))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogMode {
    Details,
    Edit,
    Move,
    Run,
}

fn calendar_details(
    item: Value,
    zone: StoredValue<String>,
    editable: bool,
    mode: RwSignal<DialogMode>,
    locked: Signal<bool>,
    context: String,
    timing: Option<String>,
) -> impl IntoView {
    let zone = zone.get_value();
    let machine = machine_scope::current();
    let machine = machine.as_deref();
    let agent = text(&item["agent"]);
    let run = text(&item["run"]);
    let is_routine = item["kind"] == "routine";
    let unscheduled_workflow = !is_routine && timing.as_deref() == Some("No schedule configured");
    let at = number(&item["at"]);
    let time = schedule::format(
        at,
        "en-US",
        &[
            ("timeZone", &zone),
            ("dateStyle", "full"),
            ("timeStyle", "short"),
        ],
    );
    view! {
        <div class="k-stack">
            <div class="k-inline">{kit::badge("neutral",if is_routine { "Routine" } else { "Workflow" })}
                {kit::badge(match text(&item["status"]) { "done" => "success", "failed" => "warn", _ => "neutral" },status(text(&item["status"])).to_owned())}</div>
            <p class="calendar-detail-time"><time datetime=iso(at)>{time}</time>{format!(" · {zone}")}</p>
            {(!context.is_empty()).then(|| view! { <p class="k-field__hint">{context}</p> })}
            {timing.map(|timing| view! { <p>{timing}</p> })}
            {(number(&item["count"])>1).then(|| view! { <p>{format!("{} occurrences on this date.",number(&item["count"]))}</p> })}
            <div class="k-row-actions">
                {valid_id(run).then(|| view! {
                    <kit::Button label=kit::text(if is_routine {"Open Run inspector"} else {"Open workflow run"}) on_click=move || mode.set(DialogMode::Run) />
                })}
                {item["thread"].as_str().filter(|id| valid_id(id)).map(|thread| view! {
                    <a class="k-btn k-btn--md k-btn--secondary" href=conversation(machine,agent,thread)>"Open conversation"</a>
                })}
                {item["reportTo"].as_str().zip(item["report"].as_str()).filter(|(id,turn)| {
                    (*id=="direct" || valid_id(id)) && valid_id(turn)
                }).map(|(id,turn)| {
                    let (href,scope)=if id=="direct" {(format!("/agents/{agent}"),agent.to_owned())}
                        else {(format!("/rooms/{id}"),format!("channel:{id}"))};
                    let href=machine_scope::page_on(machine,&href);
                    let turn=turn.to_owned();
                    view! { <a class="k-btn k-btn--md k-btn--secondary" href=href on:click=move |_| {
                        if let Ok(storage)=storage() {let _=storage.set_item(&format!("minarbot:focus:{scope}"),&turn);}
                    }>"Open report"</a> }
                })}
                {(run.is_empty() && editable).then(|| view! {
                    <kit::Button label=kit::text("Move schedule") disabled=locked on_click=move || mode.set(DialogMode::Move) />
                })}
                {unscheduled_workflow.then(|| view! {
                    <a class="k-btn k-btn--md k-btn--secondary" href="/workflows">"Open workflows"</a>
                })}
            </div>
        </div>
    }
}
