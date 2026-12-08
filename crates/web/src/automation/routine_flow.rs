use super::*;

fn date_text(at: i64) -> String {
    schedule::format(at, "en-US", &[])
}

fn flow_request(key: &str, body: Value) -> Result<Request, String> {
    let id = key
        .strip_prefix("minarbot:flow:")
        .filter(|id| valid_id(id))
        .ok_or("Saved flow request is invalid.")?;
    if body["revision"].as_i64().is_none() || !body["links"].is_array() {
        return Err("Saved flow request is invalid.".into());
    }
    Request::restore(format!("/api/routines/{id}/flow"), body.clone(), body)
}

fn reachable(root: &str, links: &[Value]) -> std::collections::BTreeSet<String> {
    let mut reached = std::collections::BTreeSet::from([root.to_owned()]);
    loop {
        let before = reached.len();
        for edge in links {
            if reached.contains(text(&edge["from"])) {
                reached.insert(text(&edge["to"]).to_owned());
            }
        }
        if before == reached.len() {
            return reached;
        }
    }
}

#[component]
fn FlowDiagram(root: StoredValue<String>, links: RwSignal<Vec<Value>>) -> impl IntoView {
    use std::collections::BTreeMap;

    let marker = format!("flow-arrow-{}", ui::uuid());
    view! {
        <div class="flow-canvas" role="region" aria-label="Flow diagram, scroll to view the full graph" tabindex="0">
            {move || {
                let links = links.get();
                let mut depth = BTreeMap::from([(root.get_value(), 0)]);
                for _ in 0..links.len() {
                    let mut changed = false;
                    for link in &links {
                        if let Some(level) = depth.get(text(&link["from"])).copied() {
                            let target = depth.entry(text(&link["to"]).to_owned()).or_insert(0);
                            if *target <= level && level < links.len() {
                                *target = level + 1;
                                changed = true;
                            }
                        }
                    }
                    if !changed { break; }
                }
                let mut counts = BTreeMap::<usize,usize>::new();
                let positions = depth.iter().map(|(id, level)| {
                    let row = counts.entry(*level).or_default();
                    let point = (12 + level * 200, 12 + *row * 84);
                    *row += 1;
                    (id.as_str(), point)
                }).collect::<BTreeMap<_,_>>();
                let names = directory().into_iter().collect::<BTreeMap<_,_>>();
                let width = ((counts.keys().last().copied().unwrap_or(0) + 1) * 200).max(360);
                let height = counts.values().max().copied().unwrap_or(1) * 84;
                view! { <svg width=width height=height role="img" aria-label="Agent relationships in flow">
                    <defs><marker id=marker.clone() viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto">
                        <path d="M 0 0 L 10 5 L 0 10 z" fill="var(--color-brand)" />
                    </marker></defs>
                    {links.iter().filter_map(|link| {
                        let (from_x, from_y) = positions.get(text(&link["from"]))?;
                        let (to_x, to_y) = positions.get(text(&link["to"]))?;
                        Some(view! { <line x1=from_x+160 y1=from_y+26 x2=to_x-4 y2=to_y+26 stroke="var(--color-brand)" stroke-width="2" marker-end=format!("url(#{marker})") /> })
                    }).collect_view()}
                    {positions.iter().map(|(id, (x,y))| {
                        let name = names.get(*id).cloned().unwrap_or_else(|| id.to_string());
                        let label = if name.chars().count()>20 { format!("{}…",name.chars().take(18).collect::<String>()) } else {name.clone()};
                        view! { <g transform=format!("translate({x},{y})")><title>{name}</title><rect width="160" height="52" rx="7" fill="var(--color-bg-pane)" stroke="var(--color-border-primary)" /><text x="12" y="31" fill="var(--color-text-primary)">{label}</text></g> }
                    }).collect_view()}
                </svg> }
            }}
        </div>
    }
}

#[component]
pub(super) fn FlowEditor(
    id: StoredValue<String>,
    agent: StoredValue<String>,
    confirm: kit::Confirm,
    open_run: Callback<(String, String, String)>,
) -> impl IntoView {
    let path = StoredValue::new(id.with_value(|id| format!("/api/routines/{id}/flow")));
    let query = ui::query::<Value>(move || path.get_value());
    let runs =
        ui::query::<Value>(move || id.with_value(|id| format!("/api/routines/{id}/flow-runs")));
    runs.poll(1200, || true);
    let journal = Journal::new(
        id.with_value(|id| format!("minarbot:flow:{id}")),
        flow_request,
    );
    let links = RwSignal::new(Vec::<Value>::new());
    let from = RwSignal::new(agent.get_value());
    let to = RwSignal::new(String::new());
    let loaded = Signal::derive(move || query.data.with(Option::is_some));
    let error = RwSignal::new(String::new());
    let saved_notice = RwSignal::new(String::new());
    let locked = Signal::derive(move || {
        !loaded.get() || journal.locked() || journal.error.with(|error| error.contains("changed"))
    });
    Effect::new(move |_| {
        if let Some(value) = query.data.get() {
            let pending = journal.pending.with_untracked(|value| {
                value
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .map(|request| rows(&request.body["links"]).to_vec())
            });
            links.set(pending.unwrap_or_else(|| rows(&value["graph"]["links"]).to_vec()));
        }
    });
    let done = Callback::new(move |_| {
        saved_notice.set("Flow saved.".into());
        query.reload.run(());
        runs.reload.run(());
    });
    let from_options = Signal::derive(move || {
        let graph = links.with(|links| agent.with_value(|agent| reachable(agent, links)));
        directory()
            .into_iter()
            .filter(|(id, _)| graph.contains(id))
            .collect()
    });
    let to_options = Signal::derive(move || {
        let mut options = options(&[("", "Select agent")]);
        let from = from.get();
        options.extend(
            directory()
                .into_iter()
                .filter(|(id, _)| *id != from && *id != agent.get_value()),
        );
        options
    });
    let connect = move || {
        let source = from.get_untracked();
        let target = to.get_untracked();
        let edge = json!({"from":source,"to":target});
        if links.with_untracked(|links| {
            links.contains(&edge)
                || links.len() >= 64
                || reachable(&target, links).contains(&source)
        }) {
            error.set("Flow links must be unique and cannot form a cycle.".into());
            return;
        }
        error.set(String::new());
        saved_notice.set(String::new());
        links.update(|links| links.push(edge));
    };
    let name = move |id: &str| {
        directory()
            .into_iter()
            .find(|(agent, _)| agent == id)
            .map_or_else(|| id.to_owned(), |(_, name)| name)
    };
    view! {
        <div class="k-stack bs-root routine-flow">
            <kit::Section title="Agent flow" actions=kit::content(move || view! {
                <button type="button" class="k-icon-btn" aria-label="Reload flow" disabled=journal.busy on:click=move |_| {
                    journal.error.set(String::new());error.set(String::new());saved_notice.set(String::new());query.data.set(None);query.reload.run(());
                }>{kit::icon(kit::icons().refresh)}</button>
                <kit::Button label=kit::text("Save flow") variant="primary" disabled=locked on_click=move || {
                    saved_notice.set(String::new());
                    let revision=query.data.with_untracked(|value|value.as_ref().map_or(0,|value|number(&value["revision"])));
                    journal.submit(Request::new(path.get_value(),json!({"revision":revision,"links":links.get_untracked()}),Value::clone),done);
                } />
            })><p class="k-field__hint">"Connect routine results to the next agent. Multiple inputs wait for all results; branches without a successful result are skipped. Changes apply only to new runs."</p></kit::Section>
            <Recovery journal done confirm />
            <ReadError query label="Reload flow" />
            {kit::error(error)}
            <p role="status" class="k-field__hint" hidden=move || saved_notice.with(String::is_empty)>{saved_notice}</p>
            <Show when=move || !loaded.get() && query.error.with(String::is_empty)><p role="status">"Loading flow..."</p></Show>
            <Show when=move || loaded.get()>
                <FlowDiagram root=agent links=links />
                <div class="k-grid-2">
                    <kit::Field id="flow-from" label="From agent"><Select name="flow-from" value=from.into() options=from_options
                        disabled=locked change=Callback::new(move |next: String| {if to.get_untracked()==next{to.set(String::new());}from.set(next);}) /></kit::Field>
                    <kit::Field id="flow-to" label="To agent"><Select name="flow-to" value=to.into() options=to_options
                        disabled=locked change=Callback::new(move |next|to.set(next)) /></kit::Field>
                </div>
                <div><kit::Button label=kit::text("Connect") disabled=Signal::derive(move || locked.get() || to.with(String::is_empty)) on_click=connect /></div>
                <kit::Card>{move || links.get().into_iter().map(|link| {
                    let label=format!("{} to {}",name(text(&link["from"])),name(text(&link["to"])));
                    let remove_name=format!("Remove relationship {label}");
                    view! { <ui::Row title=label trailing=kit::content(move || view! {
                        <button type="button" class="k-icon-btn" aria-label=remove_name disabled=locked on:click=move |_| {
                            saved_notice.set(String::new());
                            links.update(|links| {
                                links.retain(|item| item!=&link);
                                let graph=agent.with_value(|id|reachable(id,links));
                                links.retain(|edge|graph.contains(text(&edge["from"])));
                            });
                            from.set(agent.get_value());
                        }>{kit::icon(kit::icons().close)}</button>
                    }) /> }
                }).collect_view()}</kit::Card>
                <p class="k-field__hint">"Removing a relationship also removes branches no longer connected to the origin."</p>
            </Show>
            <kit::Section title="Execution steps">
                <ReadError query=runs />
                {move || runs.data.get().map(|data| {
                    if rows(&data).is_empty(){return kit::empty("No runs with saved flows",String::new()).into_any();}
                    view! { <div class="k-stack">{rows(&data).to_vec().into_iter().map(|run| {
                        let created=date_text(js_sys::Date::parse(text(&run["created"])) as i64);
                        view! { <section class="k-section"><h3 class="k-section__title">{created.clone()}</h3>
                            <kit::Card>{rows(&run["steps"]).iter().map(|step| {
                                let name=text(&step["name"]).to_owned();
                                let target=step["thread"].as_str().filter(|id|valid_id(id)).map(|thread| (text(&step["agent"]).to_owned(), thread.to_owned(), format!("Step {} · {}", name, created)));
                                let button=format!("Open step {name}");
                                let state=if enabled(&step["paused"]) {"Paused"}else{step["task_status"].as_str().or(step["status"].as_str()).map(status).unwrap_or("Waiting")}.to_owned();
                                let result=text(&step["result"]).to_owned();
                                view! { <ui::Row title=name meta=kit::content(move || kit::badge("neutral",state))
                                    trailing=kit::content(move || target.map(|(step_agent, thread, desc)| view! {
                                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| open_run.run((step_agent.clone(), thread.clone(), desc.clone()))>{button}</button>
                                    }))>
                                    <span class="automation-result k-field__hint">{result}</span>
                                </ui::Row> }
                            }).collect_view()}</kit::Card>
                        </section> }
                    }).collect_view()}</div> }.into_any()
                })}
            </kit::Section>
        </div>
    }
}
