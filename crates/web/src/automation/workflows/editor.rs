use super::{
    graph_edit::{complete_graph, default_graph, graph_shape},
    node_settings::NodeSettings,
    *,
};

fn save_file(name: &str, body: &Value) -> Result<(), String> {
    let bytes = serde_json::to_string_pretty(body).map_err(|error| error.to_string())?;
    let parts = js_sys::Array::of1(&JsValue::from_str(&bytes));
    let blob =
        web_sys::Blob::new_with_str_sequence(&parts).map_err(|_| "Export could not be created.")?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|_| "Export could not be created.")?;
    let anchor = document()
        .create_element("a")
        .ok()
        .and_then(|node| node.dyn_into::<web_sys::HtmlAnchorElement>().ok());
    if let Some(anchor) = anchor {
        anchor.set_href(&url);
        anchor.set_download(name);
        anchor.click();
    }
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

#[component]
pub(super) fn Editor(
    owner: String,
    workflow: Value,
    back: Callback<()>,
    select: Callback<Value>,
    confirm: kit::Confirm,
) -> impl IntoView {
    if use_context::<ReadSignal<Option<Result<crate::shell::Directory, String>>>>().is_none() {
        let directory = RwSignal::new(None::<Result<crate::shell::Directory, String>>);
        let agents = machine_scope::api("/api/agents");
        provide_context(directory.read_only());
        spawn_local(async move {
            directory.try_set(Some(api::read(&agents).await));
        });
    }
    let new = workflow.is_null();
    let current = RwSignal::new(workflow.clone());
    let owner = StoredValue::new(owner);
    let journal = owner.with_value(|owner| journal(owner));
    let key = owner.with_value(|owner| {
        format!(
            "minarbot:workflow-draft:{owner}:{}",
            if new { "new" } else { text(&workflow["id"]) }
        )
    });
    let key = StoredValue::new(key);
    let draft = storage().and_then(|storage| {
        let Some(raw) = storage
            .get_item(&key.get_value())
            .map_err(|_| "Browser draft could not be read.")?
        else {
            return Ok(None);
        };
        if raw.len() > 2 * 1024 * 1024 {
            return Err("Browser draft could not be read.".into());
        }
        let value = serde_json::from_str::<Value>(&raw).ok().filter(|value| {
            value["name"].is_string()
                && value["revision"].as_i64().is_some()
                && graph_shape(&value["graph"])
        });
        value
            .map(Some)
            .ok_or_else(|| "Browser draft could not be read.".into())
    });
    let bad_draft = RwSignal::new(draft.is_err());
    let revision = number(&workflow["revision"]);
    let conflict = RwSignal::new(
        draft
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .is_some_and(|draft| number(&draft["revision"]) != revision),
    );
    let draft = draft.ok().flatten().unwrap_or_else(|| {
        if new {
            json!({"name":"","graph":owner.with_value(|owner| default_graph(owner)),"revision":0})
        } else {
            workflow
        }
    });
    let name = RwSignal::new(text(&draft["name"]).to_owned());
    let history = RwSignal::new(History {
        graph: draft["graph"].clone(),
        past: Vec::new(),
        future: Vec::new(),
    });
    let graph = Signal::derive(move || history.with(|history| history.graph.clone()));
    let nodes = Memo::new(move |_| {
        graph.with(|graph| {
            rows(&graph["nodes"])
                .iter()
                .map(|node| id(node).to_owned())
                .collect::<Vec<_>>()
        })
    });
    let selected = RwSignal::new(text(&draft["graph"]["entry"]).to_owned());
    let import = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let action_state =
        Signal::derive(move || journal.locked() || bad_draft.get() || conflict.get());
    let dirty = move || {
        current.with(|current| {
            current["name"].as_str().unwrap_or_default() != name.get()
                || if current.is_null() {
                    graph.get() != owner.with_value(|owner| default_graph(owner))
                } else {
                    current["graph"] != graph.get()
                }
        })
    };
    Effect::new(move |_| {
        if bad_draft.get()
            || conflict.get()
            || journal.pending.with(|value| !matches!(value, Ok(None)))
        {
            return;
        }
        let dirty = dirty();
        let snapshot = json!({"name":name.get(),"graph":graph.get(),"revision":current.with(|workflow| number(&workflow["revision"]))});
        let result = storage().and_then(|storage| {
            let key = key.get_value();
            if dirty {
                storage.set_item(&key, &snapshot.to_string())
            } else {
                storage.remove_item(&key)
            }
            .map_err(|_| "Draft has not been saved in the browser.".to_owned())
        });
        if let Err(message) = result {
            error.try_set(message);
        }
    });
    let saved = move |value: Value| {
        if let Ok(storage) = storage() {
            let _ = storage.remove_item(&key.get_value());
        }
        value
    };
    let done = Callback::new(move |value| select.run(saved(value)));
    let autosaved = Callback::new(move |value| current.set(saved(value)));
    let request = move |name: String, graph: Value, automatic: bool| {
        let workflow = current.get_untracked();
        let path = if new {
            owner.with_value(|owner| format!("/api/agents/{owner}/workflows"))
        } else {
            format!("/api/workflows/{}/edit", text(&workflow["id"]))
        };
        let body = json!({"name":name.trim(),"graph":graph,"revision":workflow["revision"].as_i64().unwrap_or(0)});
        let mut request = command(path, body, "save", &workflow);
        if automatic {
            request.record["autosave"] = json!(true);
        }
        request
    };
    let last_attempt = RwSignal::new(Value::Null);
    Effect::new(move |timer: Option<Option<TimeoutHandle>>| {
        if let Some(Some(timer)) = timer {
            timer.clear();
        }
        if new
            || action_state.get()
            || !dirty()
            || journal.error.with(|error| error.contains("changed"))
        {
            return None;
        }
        let graph = graph.get();
        let name = name.get();
        if name.trim().is_empty() || !complete_graph(&graph) {
            return None;
        }
        let command = request(name, graph, true);
        let mut stamp = command.body.clone();
        if let Some(stamp) = stamp.as_object_mut() {
            stamp.remove("id");
        }
        if last_attempt.with_untracked(|last| *last == stamp) {
            return None;
        }
        set_timeout_with_handle(
            move || {
                if action_state.try_get_untracked() != Some(false) {
                    return;
                }
                last_attempt.set(stamp);
                journal.submit(command, autosaved);
            },
            Duration::from_millis(400),
        )
        .ok()
    });
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if action_state.get_untracked() {
            return;
        }
        let name = name.get_untracked();
        let graph = graph.get_untracked();
        if !complete_graph(&graph) || name.trim().is_empty() {
            error.set("Complete the workflow name, steps and connections before saving.".into());
            return;
        }
        error.set(String::new());
        if !new && !dirty() {
            select.run(current.get_untracked());
            return;
        }
        journal.submit(request(name, graph, false), done);
    };
    let leave = move || {
        if dirty() {
            kit::ask(
                Some(confirm),
                "Leave editor?",
                "Unsaved changes are stored in this browser.",
                "Leave",
                true,
                move || back.run(()),
            );
        } else {
            back.run(());
        }
    };
    let rearrange = move |_| {
        edit_graph(history, |graph| {
            if let Some(graph) = graph.as_object_mut() {
                graph.remove("positions");
            }
        })
    };
    let undo = move |redo| {
        history.update(|history| {
            let (from, to) = if redo {
                (&mut history.future, &mut history.past)
            } else {
                (&mut history.past, &mut history.future)
            };
            if let Some(graph) = from.pop() {
                to.push(std::mem::replace(&mut history.graph, graph));
            }
        })
    };
    let machine = StoredValue::new(machine_scope::current());
    let load = move || {
        let id = current.with_untracked(|workflow| text(&workflow["id"]).to_owned());
        if id.is_empty() {
            return;
        }
        let path = format!("/api/workflows/{id}");
        let path = machine_scope::api_on(machine.get_value().as_deref(), &path);
        spawn_local(async move {
            match api::read::<Value>(&path).await {
                Ok(workflow) if current.try_get_untracked().is_some() => {
                    let next_name = text(&workflow["name"]).to_owned();
                    edit_graph(history, |graph| *graph = workflow["graph"].clone());
                    current.set(workflow);
                    name.set(next_name);
                    conflict.set(false);
                    journal.error.set(String::new());
                }
                Err(message) => {
                    error.try_set(message);
                }
                _ => {}
            }
        });
    };
    let targets = Signal::derive(move || {
        let mut targets = options(&[("", "Choose step")]);
        targets.extend(nodes.get().into_iter().map(|id| (id.clone(), id)));
        targets
    });
    let loop_nodes = Memo::new(move |_| graph.with(graph::cycles));
    let channels = fetch(|| "/api/channels".into());
    let projects = fetch(|| "/api/projects".into());
    view! {
        <div class="k-page bs-root workflow-page">
            <ui::BackLink label="Workflows" click=Callback::new(move |()| leave()) />
            <PageHead title=if new {"New workflow"} else {"Edit workflow"} description="Arrange steps and their next destinations. Approvals wait for your decision. Saved changes apply only to new runs."
                actions=kit::content(move || view! {
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" form="workflow-editor" disabled=action_state>"Save workflow"</button>
                }) />
            <Recovery journal done confirm />
            {kit::error(error)}
            {(!new).then(|| view! {
                <p class="k-field__hint" role="status">{move || {
                    if action_state.get() { "Saving awaits confirmation or recovery.".into() }
                    else if !dirty() { format!("Saved, version {}.", current.with(|value|number(&value["revision"]))) }
                    else { "Changes save automatically after you stop typing.".into() }
                }}</p>
            })}
            <Show when=move || bad_draft.get()>
                <kit::Alert tone="error" actions=kit::content(move || view! {
                    <kit::Button label=kit::text("Discard browser draft") on_click=move || kit::ask(Some(confirm),"Discard the unreadable browser draft?","","Discard draft",true,move || {
                        match storage().and_then(|storage| storage.remove_item(&key.get_value()).map_err(|_| "Browser draft could not be cleared.".to_owned())) {
                            Ok(()) => bad_draft.set(false), Err(message) => error.set(message),
                        }
                    }) />
                })>"Browser draft could not be read."</kit::Alert>
            </Show>
            <Show when=move || conflict.get() || journal.error.with(|error| error.contains("changed"))>
                <kit::Alert tone="warn" actions=kit::content(move || view! {
                    <kit::Button label=kit::text("Load latest version") on_click=load />
                })>"Draft is from an older revision. Load the latest version before saving."</kit::Alert>
            </Show>
            <form id="workflow-editor" class="k-fieldset" style:min-width="0" on:submit=submit>
                <fieldset class="k-fieldset" style:min-width="0" disabled=action_state>
                    <kit::Field id="workflow-name" label="Workflow name"><input id="workflow-name" class="k-input" maxlength="80" required
                        prop:value=name on:input=move |event| name.set(event_target_value(&event)) /></kit::Field>
                    <Show when=move || graph.with(|graph| graph.get("trigger").is_some())>
                        <kit::Alert tone="warn">"This workflow uses a removed chat app trigger."</kit::Alert>
                        <button type="button" class="k-btn k-btn--md k-btn--secondary"
                            on:click=move |_| edit_graph(history, |graph| {
                                if let Some(graph) = graph.as_object_mut() { graph.remove("trigger"); }
                            })>"Remove old trigger"</button>
                    </Show>
                    <Show when=move || graph.with(|graph| rows(&graph["nodes"]).iter().any(|node| node.get("discordChannel").is_some()))>
                        <kit::Alert tone="warn">"Choose a new destination for each output that uses a removed chat app."</kit::Alert>
                    </Show>
                    <kit::Field id="workflow-entry" label="Starting step">
                        <span class="connection-select">
                            <select id="workflow-entry" class="k-input k-select" required
                                on:change=move |event| edit_graph(history,|graph| graph["entry"]=json!(event_target_value(&event)))>
                                {move || targets.get().into_iter().map(|(id, name)| {
                                    let entry = id.clone();
                                    view! { <option value=id prop:selected=move || graph.with(|graph| graph["entry"]==entry)>{name}</option> }
                                }).collect_view()}
                            </select>
                            <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                        </span>
                    </kit::Field>
                    <kit::Field id="workflow-limit" label="Step limit"><input id="workflow-limit" class="k-input" type="number" min="1" max="1000" required
                        aria-describedby="workflow-limit-hint"
                        prop:value=move || graph.with(|graph| number(&graph["maxSteps"]).to_string())
                        on:input=move |event| edit_graph(history,|graph| graph["maxSteps"]=json!(event_target_value(&event).parse::<i64>().unwrap_or_default())) />
                        <div id="workflow-limit-hint" class="k-field__hint">"Loops stop with a failed status when this limit is reached."</div>
                    </kit::Field>
                    <div class="k-inline">
                        <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=move || history.with(|history| history.past.is_empty())
                            on:click=move |_| undo(false)><ui::Icon name="undo" />"Undo graph"</button>
                        <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=move || history.with(|history| history.future.is_empty())
                            on:click=move |_| undo(true)><ui::Icon name="redo" />"Redo graph"</button>
                        <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=move || graph.with(|graph| graph.get("positions").is_none()) on:click=rearrange>"Auto-arrange"</button>
                    </div>
                    <p class="k-field__hint">"Choose a step in the graph to open its settings. Undo and redo apply to graph changes, not the workflow name."</p>
                    <Show when=move || !loop_nodes.with(|nodes| nodes.is_empty())>
                        <kit::Alert tone="warn">{move || format!("Unconditional loop: {}. The loop stops at the step limit.",loop_nodes.with(|nodes| nodes.iter().cloned().collect::<Vec<_>>().join(", ")))}</kit::Alert>
                    </Show>
                    <Graph graph selected locked=action_state
                        clicked=Callback::new(move |node: String| { selected.set(node.clone()); focus_node("data-workflow-settings",&node); })
                        moved=Callback::new(move |(node,x,y): (String,i64,i64)| {
                            selected.set(node.clone());
                            edit_graph(history,|graph| graph["positions"][node]=json!({"x":x,"y":y}));
                        }) />
                    <For each=move || nodes.get() key=String::clone children=move |node| {
                        view! { <NodeSettings node history graph targets selected owner channels projects locked=action_state /> }
                    } />
                    <div class="k-inline">
                        <kit::Button label=kit::text("Add step") disabled=Signal::derive(move || nodes.with(|nodes| nodes.len()>=64))
                            on_click=move || edit_graph(history,|graph| {
                                if let Some(nodes)=graph["nodes"].as_array_mut() {
                                    let mut number=nodes.len()+1;
                                    while nodes.iter().any(|node| id(node)==format!("step{number}")) { number+=1; }
                                    nodes.push(json!({"id":format!("step{number}"),"kind":"output"}));
                                }
                            }) />
                        <kit::Button label=kit::text("Import graph") on_click=move || import.set(true) />
                        <kit::Button label=kit::text("Export graph") on_click=move || {
                            if let Err(message)=save_file("minarbot-workflow.json",&graph.get_untracked()) { error.set(message); }
                        } />
                    </div>
                </fieldset>
            </form>
            <Show when=move || import.get()><ImportGraph history error close=Callback::new(move |_| import.set(false)) /></Show>
        </div>
    }
}

#[component]
fn ImportGraph(
    history: RwSignal<History>,
    error: RwSignal<String>,
    close: Callback<()>,
) -> impl IntoView {
    let input = RwSignal::new(String::new());
    let parse_error = RwSignal::new(String::new());
    view! {
        <kit::Dialog id="workflow-import" title=kit::text("Import workflow graph") open=Signal::stored(true) on_close=move || close.run(())
            footer=kit::content(move || view! {
                <kit::Button label=kit::text("Cancel") on_click=move || close.run(()) />
                <kit::Button label=kit::text("Import graph") variant="primary" on_click=move || {
                    let raw=input.get_untracked();
                    let graph=(raw.len() <= 2 * 1024 * 1024).then(|| serde_json::from_str::<Value>(&raw).ok())
                        .flatten().filter(graph_shape);
                    if let Some(graph)=graph { edit_graph(history,|value| *value=graph); error.set(String::new()); close.run(()); }
                    else { parse_error.set("Choose a workflow JSON graph containing 1 to 64 uniquely named steps.".into()); }
                } />
            })>
            <kit::Field id="workflow-import-input" label="Graph JSON"><textarea id="workflow-import-input" class="k-input k-textarea" rows="8"
                prop:value=input on:input=move |event| input.set(event_target_value(&event))></textarea></kit::Field>
            {kit::error(parse_error)}
        </kit::Dialog>
    }
}
