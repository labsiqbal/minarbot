use super::*;
use graph::{edges, id, step_label, Graph, KINDS};
use schedule::{format, merge};
use std::cell::RefCell;
use wasm_bindgen::{JsCast, JsValue};

mod detail;
mod editor;
mod graph_edit;
mod inbox;
mod node_settings;
mod runs;
mod triggers;
mod versions;

pub(super) use runs::run_details;

use super::fleet::{machine_of, no_agents, Fleet, Missing, Pager};
use detail::{date_text, Detail};
use editor::Editor;
use graph_edit::{edit_graph, focus_node};
use inbox::inbox;
use node_settings::field;

thread_local! {
    // ponytail: keep one agent's first page for the lifetime of the document.
    static LIBRARY_PAGE: RefCell<Option<(String, Value)>> = const { RefCell::new(None) };
}

/// A run's result or step detail as Markdown; links resolve in the run.
fn result_markdown(value: String, run: &str) -> impl IntoView {
    result_on(machine_scope::current().as_deref(), value, run)
}

fn result_on(machine: Option<&str>, value: String, run: &str) -> impl IntoView {
    let body = if value.is_empty() {
        view! { <p class="automation-result"></p> }.into_any()
    } else {
        let base = machine_scope::api_on(machine, &format!("/api/workflow-runs/{run}"));
        let html = crate::markdown::markdown(&value, &base, None);
        view! { <div class="markdown" inner_html=html></div> }.into_any()
    };
    view! { <div class="legacy automation-markdown">{body}</div> }
}

fn badge_tone(value: &str) -> &'static str {
    match value {
        "done" => "success",
        "failed" | "approval" => "warn",
        _ => "neutral",
    }
}

fn workflow_request(key: &str, value: Value) -> Result<Request, String> {
    let owner = key
        .strip_prefix("minarbot:workflow-command:")
        .unwrap_or_default();
    let path = text(&value["path"]);
    let body = &value["body"];
    let kind = text(&value["kind"]);
    let workflow = &value["workflow"];
    let workflow_id = text(&workflow["id"]);
    let workflow_ok =
        workflow["agent"] == owner && valid_id(workflow_id) && number(&workflow["revision"]) > 0;
    let parts = path.split('/').collect::<Vec<_>>();
    let valid = match parts.as_slice() {
        ["", "api", "agents", id, "workflows"] => {
            kind == "save" && *id == owner && workflow.is_null() && body["revision"] == 0
        }
        ["", "api", "workflows", id, "edit"] => {
            kind == "save"
                && workflow_ok
                && *id == workflow_id
                && body["revision"] == workflow["revision"]
        }
        ["", "api", "workflows", id, action] => {
            workflow_ok
                && *id == workflow_id
                && *action == kind
                && matches!(kind, "delete" | "run" | "schedule" | "webhook" | "restore")
        }
        ["", "api", "workflow-runs", id, action] => {
            workflow_ok
                && valid_id(id)
                && *action == kind
                && matches!(kind, "approve" | "cancel" | "retry")
        }
        _ => false,
    };
    if !valid
        || !valid_id(owner)
        || body["revision"]
            .as_i64()
            .is_none_or(|revision| revision < 0)
    {
        return Err("Saved workflow request could not be read.".into());
    }
    Request::restore(path.to_owned(), body.clone(), value)
}

fn journal(owner: &str) -> Journal {
    Journal::new(
        format!("minarbot:workflow-command:{owner}"),
        workflow_request,
    )
}

fn command(path: String, body: Value, kind: &str, workflow: &Value) -> Request {
    Request::new(path.clone(), body, |body| {
        let mut record = json!({"path":path,"body":body,"kind":kind});
        if !workflow.is_null() {
            record["workflow"] = workflow.clone();
        }
        record
    })
}

fn action(workflow: &Value, kind: &str, body: Value) -> Request {
    command(
        format!("/api/workflows/{}/{kind}", text(&workflow["id"])),
        body,
        kind,
        workflow,
    )
}

#[derive(Clone)]
enum Screen {
    List,
    Owner,
    Editor {
        machine: Option<String>,
        owner: String,
        workflow: Value,
    },
    Detail(Value),
    Inbox,
}

#[leptos::wasm_split::wasm_split(workflow_editor, wasm_split_path = leptos::wasm_split, fallible)]
fn workflow_editor(
    owner: String,
    workflow: Value,
    back: Callback<()>,
    select: Callback<Value>,
    confirm: kit::Confirm,
) -> crate::lazy_view::ChunkView {
    Ok(view! { <Editor owner workflow back select confirm /> }.into_any())
}

#[leptos::wasm_split::wasm_split(workflow_detail, wasm_split_path = leptos::wasm_split, fallible)]
fn workflow_detail(
    workflow: Value,
    back: Callback<()>,
    editor: Callback<Value>,
    confirm: kit::Confirm,
    inline: bool,
) -> crate::lazy_view::ChunkView {
    Ok(view! { <Detail initial=workflow back editor confirm inline /> }.into_any())
}

pub(crate) fn workflows_page(active: Signal<bool>) -> impl IntoView {
    let search = window().location().search().unwrap_or_default();
    if let Some((owner, back)) = crate::router::workflow_scope(&format!("/workflows{search}")) {
        return super::agent_library(owner, format!("{back}?ui=leptos"), None).into_any();
    }
    let screen = RwSignal::new(Screen::List);
    let restore_error = RwSignal::new(String::new());
    let deleted = RwSignal::new(false);
    let fleet = Fleet::shown();
    let list = fleet.list("workflows", "next_after", move |_, after| {
        let deleted = if deleted.get_untracked() { "1" } else { "0" };
        let after = after.unwrap_or_default();
        Some(url(
            "/api/workflows",
            &[("deleted", deleted), ("after", after)],
        ))
    });
    let query = list.query;
    query.poll(5000, move || {
        active.get_untracked() && matches!(screen.get_untracked(), Screen::List)
    });
    let refresh = Callback::new(move |_| query.reload.run(()));
    let choose = RwSignal::new(String::new());
    let (confirm, confirmation) = kit::confirmation();
    let activation = RwSignal::new(0_u64);
    Effect::watch(
        move || active.get(),
        move |is_active, previous, _| {
            activation.update(|version| *version += 1);
            let version = activation.get_untracked();
            if *is_active {
                let returning = return_state();
                let id = text(&returning["workflow"]);
                if valid_id(id) && valid_id(text(&returning["run"])) {
                    let machine = returning["machine"].as_str().map(str::to_owned);
                    let path = format!("/api/workflows/{id}");
                    let path = machine_scope::api_on(machine.as_deref(), &path);
                    spawn_local(async move {
                        let result = api::read::<Value>(&path).await;
                        if activation.try_get_untracked() != Some(version) {
                            return;
                        }
                        match result {
                            Ok(workflow) => {
                                screen.set(Screen::Detail(fleet::on(machine.as_deref(), workflow)))
                            }
                            Err(error) => restore_error.set(error),
                        }
                    });
                }
                if previous.is_some() {
                    request_animation_frame(move || {
                        if activation.try_get_untracked() != Some(version) {
                            return;
                        }
                        refresh.run(());
                        if let Ok(Some(heading)) = document()
                            .query_selector(".automation-workflows-route:not([hidden]) h1")
                        {
                            if let Ok(heading) = heading.dyn_into::<web_sys::HtmlElement>() {
                                let _ = heading.focus();
                            }
                        }
                    });
                }
            } else {
                query.invalidate();
                confirm.set(None);
                if deleted.get_untracked() || !untrack(move || list.first()) {
                    deleted.set(false);
                    list.reset();
                }
                choose.set(String::new());
                restore_error.set(String::new());
                if !matches!(screen.get_untracked(), Screen::List) {
                    screen.set(Screen::List);
                }
            }
        },
        true,
    );
    let available = fleet.agents();
    let owner = Signal::derive(move || {
        let id = choose.get();
        available.with(|agents| {
            if agents.iter().any(|(agent, _)| *agent == id) {
                id
            } else {
                agents.first().map(|(id, _)| id.clone()).unwrap_or_default()
            }
        })
    });
    let back = Callback::new(move |_| {
        if return_state()["workflow"].is_string() {
            if let Ok(history) = window().history() {
                let _ = history.replace_state_with_url(&JsValue::NULL, "", None);
            }
        }
        screen.set(Screen::List);
        refresh.run(());
    });
    let select = Callback::new(move |workflow: Value| screen.set(Screen::Detail(workflow)));
    let edit_on = move |machine: Option<String>, workflow: Value| {
        let owner = workflow["agent"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| owner.get_untracked());
        screen.set(Screen::Editor {
            machine,
            owner,
            workflow,
        });
    };
    route_page(view! {
        {move || match screen.get() {
            Screen::List | Screen::Owner => {
                let menu = vec![
                    kit::MenuItem { label:"Results inbox".into(), danger:false, action:Callback::new(move |_| screen.set(Screen::Inbox)) },
                    kit::MenuItem { label:if deleted.get() {"Hide deleted".into()} else {"Show deleted".into()}, danger:false,
                        action:Callback::new(move |_| {
                            deleted.update(|value| *value = !*value);
                            list.reset();
                        }) },
                ];
                view! { <div class="k-page bs-root workflow-index">
                    <PageHead title="Workflows" description="Multi-step pipelines with branching, approvals, and version history." actions=kit::content(move || view! {
                        <kit::Menu name="Workflow options".into() items=menu>{kit::icon(kit::icons().more)}</kit::Menu>
                        <button type="button" class="k-btn k-btn--md k-btn--primary" disabled=move || fleet.places.with(Vec::is_empty)
                            on:click=move |_| screen.set(Screen::Owner)>{kit::icon(kit::icons().plus)}"New workflow"</button>
                    }) />
                    <ReadError query />
                    <Missing fleet list />
                    {kit::error(restore_error)}
                    <div class="k-stack">
                        {move || match query.data.get() {
                            Some(value) if rows(&value["workflows"]).is_empty() => kit::empty("No workflows yet",String::new()).into_any(),
                            Some(value) => view! { <kit::Card>{rows(&value["workflows"]).iter().map(|workflow| {
                                let action = workflow.clone();
                                let name = text(&workflow["name"]).to_owned();
                                let owner_name = fleet.named(text(&workflow["owner_name"]), machine_of(workflow).as_deref());
                                let revision = number(&workflow["revision"]);
                                let count = rows(&workflow["graph"]["nodes"]).len();
                                let owner = text(&workflow["agent"]).to_owned();
                                view! {
                                    <ui::Row title=name icon="workflow" click=Callback::new(move |_| select.run(action.clone()))
                                        disabled=Signal::derive(move || !available.with(|agents| agents.iter().any(|(id,_)| *id==owner)))
                                        meta=kit::content(move || view! { <span>{owner_name}</span>{kit::badge("neutral",format!("Version {revision}"))}<span>{format!("{count} steps")}</span> }) />
                                }
                            }).collect_view()}</kit::Card> }.into_any(),
                            None if !query.error.with(String::is_empty) || fleet.places.with(Vec::is_empty) => ().into_any(),
                            None => kit::skeleton(4,"Loading workflow list...").into_any(),
                        }}
                        <Pager list previous="Previous workflows" next="Next workflows" />
                    </div>
                    <kit::Dialog id="workflow-owner" title=kit::text("New workflow")
                        open=Signal::derive(move || matches!(screen.get(),Screen::Owner)) on_close=move || screen.set(Screen::List)
                        footer=kit::content(move || view! {
                            <kit::Button label=kit::text("Cancel") on_click=move || screen.set(Screen::List) />
                            <kit::Button label=kit::text("Continue") variant="primary" disabled=Signal::derive(move || owner.with(String::is_empty))
                                on_click=move || edit_on(owner.with_untracked(|owner| fleet.home(owner)), Value::Null) />
                        })>
                        <Show when=move || available.with(Vec::is_empty)>{no_agents()}</Show>
                        <kit::Field id="workflow-starting-agent" label="Starting agent"><Select name="workflow-starting-agent" value=owner
                            options=available change=Callback::new(move |id| choose.set(id)) /></kit::Field>
                    </kit::Dialog>
                    {move || available.get().into_iter().filter_map(|(owner,_)| {
                        let key = format!("minarbot:workflow-command:{owner}");
                        storage().ok().and_then(|store| store.get_item(&key).ok().flatten()).map(|_| {
                            view! { <Recovery journal=journal(&owner) confirm done=Callback::new(move |_| refresh.run(())) /> }
                        })
                    }).collect_view()}
                </div> }.into_any()
            }
            Screen::Editor { machine, owner, workflow } => {
                let saved_on = machine.clone();
                let select = Callback::new(move |workflow| select.run(fleet::on(saved_on.as_deref(), workflow)));
                view! { <fleet::On machine>{crate::lazy_view::load("workflow editor", move || {
                    workflow_editor(owner.clone(), workflow.clone(), back, select, confirm)
                })}</fleet::On> }.into_any()
            }
            Screen::Detail(workflow) => {
                let machine = machine_of(&workflow);
                let kept_on = machine.clone();
                let editor = Callback::new(move |workflow| edit_on(kept_on.clone(), workflow));
                view! { <fleet::On machine>{crate::lazy_view::load("workflow details", move || {
                    workflow_detail(workflow.clone(), back, editor, confirm, false)
                })}</fleet::On> }.into_any()
            }
            Screen::Inbox => inbox(fleet, back).into_any(),
        }}
        {confirmation}
    }).into_any()
}

pub(super) fn agent_library(
    owner: String,
    back: String,
    library: Option<js_sys::Promise>,
) -> impl IntoView {
    let recovery = journal(&owner);
    let initial = recovery.pending.with_untracked(|pending| {
        pending
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|pending| {
                let workflow = pending.record["workflow"].clone();
                if pending.record["kind"] == "save" {
                    Screen::Editor {
                        machine: None,
                        owner: owner.clone(),
                        workflow,
                    }
                } else {
                    Screen::Detail(workflow)
                }
            })
            .unwrap_or(Screen::List)
    });
    let screen = RwSignal::new(initial);
    let owner = StoredValue::new(owner);
    let machine = StoredValue::new(machine_scope::current());
    let cursors = RwSignal::new(Vec::<String>::new());
    let query = ui::query_with_prefetch::<Value>(
        move || {
            let path = owner.with_value(|owner| format!("/api/agents/{owner}/workflows"));
            let path = machine_scope::api_on(machine.get_value().as_deref(), &path);
            cursors.with_untracked(|cursors| {
                cursors
                    .last()
                    .map_or_else(|| path.clone(), |after| url(&path, &[("after", after)]))
            })
        },
        library,
    );
    let cached = LIBRARY_PAGE.with_borrow_mut(|slot| match slot.as_ref() {
        Some((agent, page)) if owner.with_value(|owner| owner == agent) => Some(page.clone()),
        _ => {
            *slot = None;
            None
        }
    });
    query.data.set(cached);
    Effect::new(move |_| {
        if query.busy.get() || !cursors.with(Vec::is_empty) {
            return;
        }
        if !query.error.with(String::is_empty) {
            LIBRARY_PAGE.with_borrow_mut(|slot| *slot = None);
            query.data.set(None);
            return;
        }
        let page = query.data.get_untracked();
        LIBRARY_PAGE.with_borrow_mut(|slot| *slot = page.map(|page| (owner.get_value(), page)));
    });
    let refresh = Callback::new(move |()| query.reload.run(()));
    let library = Callback::new(move |()| {
        screen.set(Screen::List);
        refresh.run(());
    });
    let open = Callback::new(move |workflow| screen.set(Screen::Detail(workflow)));
    let edit = Callback::new(move |workflow| {
        screen.set(Screen::Editor {
            machine: None,
            owner: owner.get_value(),
            workflow,
        })
    });
    let next = move || {
        query.data.with(|data| {
            data.as_ref()
                .and_then(|data| data["next_after"].as_str().map(str::to_owned))
        })
    };
    let page = move |older| {
        if older {
            if let Some(after) = next() {
                cursors.update(|cursors| cursors.push(after));
            }
        } else {
            cursors.update(|cursors| {
                cursors.pop();
            });
        }
        query.data.set(None);
        refresh.run(());
    };
    let (confirm, confirmation) = kit::confirmation();
    route_page(view! {
        {move || match screen.get() {
            Screen::Editor { owner, workflow, .. } => {
                let select = Callback::new(move |_| library.run(()));
                crate::lazy_view::load("workflow editor", move || {
                    workflow_editor(owner.clone(), workflow.clone(), library, select, confirm)
                }).into_any()
            },
            Screen::Detail(workflow) => crate::lazy_view::load("workflow details", move || {
                workflow_detail(workflow.clone(), library, edit, confirm, true)
            }).into_any(),
            _ => {
                let chat = back.split('?').next().unwrap_or_default().to_owned();
                let name = Signal::derive(move || owner.with_value(|owner| {
                    machine_scope::agents_on(machine.get_value().as_deref(), false).into_iter()
                        .find(|(id, _)| id == owner).map_or_else(|| "chat".to_owned(), |(_, name)| name)
                }));
                view! { <div class="k-page bs-root workflow-page">
                    <ui::BackLink label=name to=chat />
                    <PageHead title="Workflows" description="Multi-step pipelines with branching, approvals, and version history." actions=kit::content(move || view! {
                        <button type="button" class="k-icon-btn" aria-label="Reload workflow" on:click=move |_| refresh.run(())>{kit::icon(kit::icons().refresh)}</button>
                        <kit::Button label=kit::text("New workflow") variant="primary" disabled=Signal::derive(move || recovery.locked())
                            on_click=move || edit.run(Value::Null) />
                    }) />
                    <Recovery journal=recovery confirm done=Callback::new(move |_| refresh.run(())) />
                    <ReadError query />
                    <kit::Section title="Workflow library">
                        {move || match query.data.get() {
                            Some(data) if rows(&data["workflows"]).is_empty() => kit::empty("No workflows yet", String::new()).into_any(),
                            Some(data) => view! { <kit::Card>{rows(&data["workflows"]).iter()
                                .filter(|row| owner.with_value(|owner| row["agent"] == *owner))
                                .map(|row| {
                                    let selected = row.clone();
                                    let editable = row.clone();
                                    let name = text(&row["name"]).to_owned();
                                    let version = format!("Version {}", number(&row["revision"]));
                                    let steps = format!("{} steps", rows(&row["graph"]["nodes"]).len());
                                    view! { <ui::Row title=name.clone() click=Callback::new(move |()| open.run(selected.clone()))
                                        meta=kit::content(move || view! { {kit::badge("neutral",version)}<span>{steps}</span> })
                                        trailing=kit::content(move || view! {
                                            <kit::Menu name=format!("{name} actions") disabled=Signal::derive(move || recovery.locked() || query.busy.get())
                                                items=vec![kit::MenuItem { label:format!("Edit {name}"), danger:false, action:Callback::new(move |_| edit.run(editable.clone())) }]>
                                                {kit::icon(kit::icons().more)}
                                            </kit::Menu>
                                        }) />
                                    }
                                }).collect_view()}</kit::Card> }.into_any(),
                            None if query.error.with(String::is_empty) => kit::skeleton(4, "Loading workflow...").into_any(),
                            None => ().into_any(),
                        }}
                        <div class="k-pager" hidden=move || cursors.with(Vec::is_empty) && next().is_none()>
                            <button class="k-icon-btn" type="button" aria-label="Previous workflows" disabled=move || cursors.with(Vec::is_empty)
                                on:click=move |_| page(false)>{kit::icon(kit::icons().left)}</button>
                            <button class="k-icon-btn" type="button" aria-label="Next workflows" disabled=move || next().is_none()
                                on:click=move |_| page(true)>{kit::icon(kit::icons().right)}</button>
                        </div>
                    </kit::Section>
                </div> }.into_any()
            }
        }}
        {confirmation}
    })
}

fn return_state() -> Value {
    window()
        .history()
        .and_then(|history| history.state())
        .ok()
        .and_then(|state| state.as_string())
        .and_then(|state| serde_json::from_str(&state).ok())
        .unwrap_or_default()
}

#[derive(Clone)]
struct History {
    graph: Value,
    past: Vec<Value>,
    future: Vec<Value>,
}

#[derive(Clone)]
struct StepConversation {
    agent: String,
    thread: String,
    title: String,
    description: String,
    sequence: i64,
}

#[derive(Clone, Copy)]
struct InlineStep(RwSignal<Option<StepConversation>>);
