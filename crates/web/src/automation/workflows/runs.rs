use super::*;

pub(in crate::automation) fn run_details(
    id: String,
    actions: Option<(RwSignal<Value>, Journal, kit::Confirm)>,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let machine = StoredValue::new(machine_scope::current());
    let query = fetch(move || id.with_value(|id| format!("/api/workflow-runs/{id}")));
    query.poll(1200, || true);
    let loaded = move || query.data.with(Option::is_some);
    let snapshot = Signal::derive(move || query.data.get().unwrap_or_default());
    let graph = Signal::derive(move || snapshot.with(|run| run["graph"].clone()));
    let steps = Signal::derive(move || snapshot.with(|run| run["steps"].clone()));
    let result = Memo::new(move |_| snapshot.with(|run| text(&run["last"]).to_owned()));
    let selection = RwSignal::new(String::new());
    let selected = Signal::derive(move || {
        selection.with(|id| {
            if id.is_empty() {
                snapshot.with(|run| text(&run["cursor"]).to_owned())
            } else {
                id.clone()
            }
        })
    });
    let details = NodeRef::<leptos::html::Div>::new();
    let return_to_step = actions.is_some();
    let inline = use_context::<InlineStep>();
    view! {
        <div class=if return_to_step { "k-section" } else { "k-stack" }>
            <ReadError query label="Reload run" />
            <Show when=move || !loaded() && query.error.with(String::is_empty)>{kit::skeleton(3,"Loading run inspector...")}</Show>
            <Show when=loaded>
                {move || snapshot.with(|run| {
                    let version = format!("Version {}", number(&run["version"]));
                    if return_to_step {
                        let label = if run["status"] == "done" { "Done".into() } else { step_label(run) };
                        view! { <div class="k-section__head"><h2 class="k-section__title">
                            {version} " " {kit::badge(badge_tone(text(&run["status"])), label)}
                        </h2></div> }.into_any()
                    } else {
                        view! { <div>{kit::badge("neutral",format!("{version} · {}",step_label(run)))}</div> }.into_any()
                    }
                })}
                <Show when=move || snapshot.with(|run| !text(&run["error"]).is_empty())>
                    <kit::Alert tone="error">{move || snapshot.with(|run| text(&run["error"]).to_owned())}</kit::Alert>
                </Show>
                <section>
                <Graph graph selected steps=steps clicked=Callback::new(move |id| {
                    selection.set(id);
                    request_animation_frame(move || {
                        if let Some(node)=details.get_untracked() {
                            let _=node.focus();
                            let options = web_sys::ScrollIntoViewOptions::new();
                            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                            options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                            node.scroll_into_view_with_scroll_into_view_options(&options);
                        }
                    });
                }) />
                <div class="workflow-step-detail" tabindex="-1" node_ref=details hidden=move || selection.with(String::is_empty)>
                    <h3>{move || format!("Step {}",selection.get())}</h3>
                    {move || {
                        let node=selection.get();
                        let matched=steps.with(|steps| rows(steps).iter().filter(|step| step["node"]==node).cloned().collect::<Vec<_>>());
                        if matched.is_empty() { return view! { <p>"Step has not run in this execution yet."</p> }.into_any(); }
                        view! { <ol>{matched.iter().enumerate().map(|(index,step)| view! {
                            <li>{format!("Attempt {}: {}",index+1,step_label(step))}
                                {step["detail"].as_str().filter(|text| !text.is_empty()).map(|text| id.with_value(|id| result_markdown(text.to_owned(),id)))}
                            </li>
                        }).collect_view()}</ol> }.into_any()
                    }}
                    <kit::Button label=kit::text("Back to run graph") on_click=move || focus_node("data-workflow-node",&selection.get_untracked()) />
                </div>
                </section>
                {actions.map(|(workflow,journal,confirm)| run_actions(snapshot,workflow,journal,confirm,query.reload))}
                {move || id.with_value(|id| result_markdown(result.get(), id))}
                <kit::Card>{move || {
                    let agents = directory();
                    let parallel_nodes: Vec<String> = graph.with(|graph| {
                        rows(&graph["nodes"])
                            .iter()
                            .filter(|n| n["kind"] == "parallel")
                            .map(|n| graph::id(n).to_owned())
                            .collect()
                    });
                    steps.with(|steps| rows(steps).iter().map(|step| {
                        let node=text(&step["node"]).to_owned();
                        let row_title = if let Some(branch) = step["parallel_branch"].as_i64() {
                            let executor = step["agent"]
                                .as_str()
                                .and_then(|agent_id| {
                                    agents
                                        .iter()
                                        .find(|(id, _)| id == agent_id)
                                        .map(|(_, name)| name.as_str())
                                })
                                .or_else(|| step["model"].as_str().filter(|m| !m.is_empty()));
                            match executor {
                                Some(executor) => format!("{node} · Branch {branch} ({executor})"),
                                None => format!("{node} · Branch {branch}"),
                            }
                        } else if parallel_nodes.iter().any(|n| n == &node) {
                            format!("{node} · Merge")
                        } else {
                            node.clone()
                        };
                        let label=step_label(step);
                        let target=step["thread"].as_str().zip(step["agent"].as_str()).filter(|(thread,agent)| valid_id(thread)&&valid_id(agent))
                            .map(|(thread,agent)| (thread.to_owned(), agent.to_owned()));
                        let detail=text(&step["detail"]).to_owned();
                        let name=format!("Open step {node}");
                        let step_node=node.clone();
                        let sequence=number(&step["seq"]);
                        view! { <ui::Row title=row_title meta=kit::content(move || kit::badge("neutral",label))
                        trailing=kit::content(move || target.map(|(thread, agent)| {
                            if let (Some(InlineStep(active)), Some((workflow, _, _))) = (inline, actions) {
                                return view! { <button type="button" class="k-btn k-btn--sm k-btn--secondary" data-workflow-step=sequence.to_string()
                                    on:click=move |_| {
                                        let title = workflow.with_untracked(|row| text(&row["name"]).to_owned());
                                        let version = snapshot.with_untracked(|run| number(&run["version"]));
                                        let description = format!("{title} · Version {version} · Step {step_node} · Run {}", id.get_value());
                                        active.set(Some(StepConversation { agent:agent.clone(), thread:thread.clone(), title, description, sequence }));
                                    }>{name}</button> }.into_any();
                            }
                            let url = conversation(machine.get_value().as_deref(), &agent, &thread);
                            let link = NodeRef::<leptos::html::A>::new();
                            if return_to_step && return_state()["step"] == sequence {
                                link.on_load(|link| { let _=link.focus(); });
                            }
                            view! { <a node_ref=link class="k-btn k-btn--sm k-btn--secondary" href=url on:click=move |_| {
                                if let Some((workflow,_,_))=actions {
                                    let target=workflow.with_untracked(|row| json!({"workflow":row["id"],"run":id.get_value(),"step":sequence,"machine":machine.get_value()}));
                                    if let Ok(history)=window().history() {
                                        let _=history.replace_state_with_url(&JsValue::from_str(&target.to_string()),"",None);
                                    }
                                }
                            }>{name}</a> }.into_any()
                        }))>
                        {id.with_value(|id| result_markdown(detail,id))}
                    </ui::Row> }
                    }).collect_view())
                }}</kit::Card>
            </Show>
        </div>
    }
}

fn run_actions(
    run: Signal<Value>,
    workflow: RwSignal<Value>,
    journal: Journal,
    confirm: kit::Confirm,
    reload: Callback<()>,
) -> impl IntoView {
    let locked = Signal::derive(move || journal.locked());
    let execute = move |kind: &'static str, fields: Value| {
        run.with_untracked(|run| {
            workflow.with_untracked(|workflow| {
                let mut body = json!({"revision":run["revision"]});
                merge(&mut body, fields);
                command(
                    format!("/api/workflow-runs/{}/{kind}", text(&run["id"])),
                    body,
                    kind,
                    workflow,
                )
            })
        })
    };
    let done = Callback::new(move |_| reload.run(()));
    let current_node = move || {
        run.with(|run| {
            rows(&run["graph"]["nodes"])
                .iter()
                .find(|node| node["id"] == run["cursor"])
                .cloned()
                .unwrap_or_default()
        })
    };
    let cancel = Callback::new(move |_| {
        let request = execute("cancel", json!({}));
        kit::ask(
            Some(confirm),
            "Cancel the workflow and its active step?",
            "Saved results remain available.",
            "Cancel workflow",
            true,
            move || journal.submit(request.clone(), done),
        );
    });
    view! {
        <Show when=move || run.with(|run| run["status"]=="failed" && rows(&run["steps"]).len() < number(&run["graph"]["maxSteps"]) as usize)
            && matches!(text(&current_node()["kind"]),"agent"|"model"|"condition"|"parallel")>
            <kit::Button label=kit::text("Retry failed step") disabled=locked on_click=move || {
                let request=execute("retry",json!({}));
                kit::ask(Some(confirm),"Retry the failed step?","Previous effects may already have occurred.","Retry step",false,
                    move || journal.submit(request.clone(),done));
            } />
        </Show>
        <Show when=move || run.with(|run| run["status"]=="waiting") && current_node()["kind"]=="wait">
            {move || run.with(|run| rows(&run["steps"]).last().map(|step| {
                let path=format!("/api/workflow-waits/{}/{}",text(&run["id"]),number(&step["seq"]));
                view! { <WaitConnection path /> }
            }))}
        </Show>
        <Show when=move || run.with(|run| run["status"]=="approval")>
            {move || run.with(|run| result_markdown(text(&current_node()["prompt"]).to_owned(),text(&run["id"]))) }
            <div class="k-inline">{[(true,"Approve step"),(false,"Reject step")].into_iter().map(|(accepted,label)| view! {
                <kit::Button label=kit::text(label) disabled=locked on_click=move || journal.submit(execute("approve",json!({"accepted":accepted})),done) />
            }).collect_view()}</div>
        </Show>
        <Show when=move || run.with(|run| !matches!(text(&run["status"]),"done"|"failed"|"cancelled"))>
            <kit::Menu name="Run actions".into() disabled=locked items=vec![kit::MenuItem{label:"Cancel workflow".into(),danger:true,action:cancel}]>
                {kit::icon(kit::icons().more)}
            </kit::Menu>
        </Show>
    }
}

#[component]
fn WaitConnection(path: String) -> impl IntoView {
    let shown = RwSignal::new(false);
    let path = StoredValue::new(path);
    let query = fetch(move || {
        if shown.get_untracked() {
            path.get_value()
        } else {
            String::new()
        }
    });
    view! {
        <section class="k-stack bs-root">
            <h3 class="k-section__title">"Waiting for event"</h3>
            <div class="k-inline">
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" aria-expanded=move || shown.get().to_string()
                    disabled=query.busy on:click=move |_| {shown.update(|shown| *shown = !*shown); query.reload.run(());}>
                    {move || if shown.get() {"Hide connection"} else {"Show event connection"}}
                </button>
            </div>
            <ReadError query />
            {move || query.data.get().map(|data| {
                let url=text(&data["url"]).to_owned();
                let secret=text(&data["secret"]).to_owned();
                view! {
                    <p class="k-field__hint">{format!("Event name: {}. Deadline: {}.",text(&data["event"]),date_text(&data["deadline"]))}</p>
                    {field("Event URL",view! { <input class="k-input" readonly value=url /> })}
                    <SecretField id="workflow-wait-secret" label="Signing secret" value=Signal::stored(secret) />
                    <kit::Alert tone="warn">"The secret grants permission to resume this step. Store it only in trusted integrations."</kit::Alert>
                    <p class="k-field__hint">"Send JSON with event, optional eventTime, and payload. X-Minarbot-Time is Unix time in seconds. X-Minarbot-Id is a unique delivery ID. X-Minarbot-Signature is the hexadecimal HMAC-SHA256 of time, newline, ID, newline, then the exact JSON bytes, keyed with the UTF-8 secret."</p>
                }
            })}
        </section>
    }
}
