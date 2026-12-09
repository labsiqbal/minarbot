use super::{graph_edit::set_node, *};

fn node_value(kind: &str, name: &str, owner: &str, target: &str) -> Value {
    let mut value = json!({"id":name,"kind":kind});
    let extra = match kind {
        "agent" => json!({"agent":owner,"prompt":"","next":target}),
        "model" => json!({"model":"","prompt":"","next":target}),
        "parallel" => {
            json!({"branches":[{"kind":"agent","agent":owner,"prompt":""},{"kind":"agent","agent":owner,"prompt":""}],"next":target})
        }
        "condition" => json!({"operator":"equals","value":"","yes":target,"no":target}),
        "approval" => json!({"prompt":"","yes":target}),
        "wait" => json!({"event":"","timeoutSeconds":3600,"next":target}),
        _ => json!({}),
    };
    merge(&mut value, extra);
    value
}

pub(super) fn field(label: &'static str, tag: impl IntoView) -> impl IntoView {
    view! { <label class="k-field"><span class="k-field__label">{label}</span>{tag}</label> }
}

fn select_field(
    label: &'static str,
    value: Signal<String>,
    options: Signal<Vec<(String, String)>>,
    change: Callback<String>,
    required: bool,
) -> impl IntoView {
    field(label, select_input(label, value, options, change, required))
}

fn select_input(
    label: &'static str,
    value: Signal<String>,
    options: Signal<Vec<(String, String)>>,
    change: Callback<String>,
    required: bool,
) -> impl IntoView {
    view! {
        <span class="connection-select"><select class="k-input k-select" aria-label=label required=required on:change=move |event| change.run(event_target_value(&event))>
            {move || options.get().into_iter().map(|(id,label)| {
                let selected = id.clone();
                view! { <option value=id prop:selected=move || value.get()==selected>{label}</option> }
            }).collect_view()}
        </select><span class="k-select__chev"><ui::Icon name="chevron-down" /></span></span>
    }
}

#[component]
pub(super) fn NodeSettings(
    node: String,
    history: RwSignal<History>,
    graph: Signal<Value>,
    targets: Signal<Vec<(String, String)>>,
    selected: RwSignal<String>,
    owner: StoredValue<String>,
    channels: ui::Query<Value>,
    projects: ui::Query<Value>,
    locked: Signal<bool>,
) -> impl IntoView {
    let node = StoredValue::new(node);
    let value = Memo::new(move |_| {
        graph.with(|graph| {
            rows(&graph["nodes"])
                .iter()
                .find(|value| id(value) == node.get_value())
                .cloned()
                .unwrap_or_default()
        })
    });
    let kind = Memo::new(move |_| value.with(|value| text(&value["kind"]).to_owned()));
    let owner_select = Signal::derive(directory);
    let field_value = move |field: &'static str| {
        Signal::derive(move || value.with(|value| text(&value[field]).to_owned()))
    };
    let update = move |field: &'static str| {
        Callback::new(move |value: String| {
            node.with_value(|node| set_node(history, node, |entry| entry[field] = json!(value)))
        })
    };
    let input = move |field_name: &'static str, label: &'static str, max: u32, required: bool| {
        field(
            label,
            view! {
                <input class="k-input" maxlength=max required=required prop:value=field_value(field_name)
                    on:input=move |event| update(field_name).run(event_target_value(&event)) />
            },
        )
    };
    let large = move |field_name: &'static str, label: &'static str, max: u32| {
        field(
            label,
            view! {
                <textarea class="k-input k-textarea" rows="3" maxlength=max required prop:value=field_value(field_name)
                    on:input=move |event| update(field_name).run(event_target_value(&event))></textarea>
            },
        )
    };
    let change_kind = Callback::new(move |kind: String| {
        let next = graph.with_untracked(|graph| {
            rows(&graph["nodes"])
                .iter()
                .find(|entry| id(entry) != node.get_value())
                .map(|entry| id(entry).to_owned())
                .unwrap_or_else(|| node.get_value())
        });
        set_node(history, &node.get_value(), |value| {
            *value = node_value(&kind, &node.get_value(), &owner.get_value(), &next)
        });
    });
    let remove = move || {
        let deleted = node.get_value();
        let next = graph.with_untracked(|graph| {
            rows(&graph["nodes"])
                .iter()
                .find(|entry| id(entry) != deleted)
                .map(|entry| id(entry).to_owned())
        });
        let Some(next) = next else {
            return;
        };
        edit_graph(history, |graph| {
            if graph["entry"] == deleted {
                graph["entry"] = json!("");
            }
            if let Some(positions) = graph["positions"].as_object_mut() {
                positions.remove(&deleted);
            }
            if let Some(nodes) = graph["nodes"].as_array_mut() {
                nodes.retain(|node| id(node) != deleted);
                for node in nodes {
                    for (key, _, _) in edges(node) {
                        if node[*key] == deleted {
                            node[*key] = json!("");
                        }
                    }
                }
            }
        });
        selected.set(next.clone());
        request_animation_frame(move || focus_node("data-workflow-node", &next));
    };
    let name = node.get_value();
    let unsupported = move || !kind.with(|kind| KINDS.iter().any(|(key, _)| *key == kind));
    let condition_model = Memo::new(move |_| value.with(|value| value["operator"] == "model"));
    let output_kind = Memo::new(move |_| {
        value.with(|value| {
            if value.get("discordChannel").is_some() {
                ""
            } else if value.get("channel").is_some() {
                "channel"
            } else {
                "inbox"
            }
        })
    });
    let options_channels = Signal::derive(move || {
        let mut choices = options(&[("", "Choose section")]);
        let owner_id = owner.get_value();
        let project_names = projects.data.get();
        if let Some(value) = channels.data.get() {
            choices.extend(
                rows(&value)
                    .iter()
                    .filter(|row| {
                        !enabled(&row["archived"])
                            && rows(&row["members"])
                                .iter()
                                .any(|member| member == owner_id.as_str())
                    })
                    .map(|row| {
                        let section = row["section_name"]
                            .as_str()
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| text(&row["name"]));
                        let project = row["project"].as_str().and_then(|pid| {
                            project_names.as_ref().and_then(|data| {
                                rows(&data["projects"])
                                    .iter()
                                    .find(|project| project["id"] == pid)
                                    .and_then(|project| project["name"].as_str())
                            })
                        });
                        let label = match project {
                            Some(project) => format!("{project} / #{section}"),
                            None => format!("#{section}"),
                        };
                        (text(&row["id"]).to_owned(), label)
                    }),
            );
        }
        choices
    });
    view! {
        <fieldset class="k-fieldset workflow-node" tabindex="-1" data-workflow-settings=name.clone()>
            <legend>{format!("Step {name}")}</legend>
            <div class="k-inline"><kit::Button label=kit::text(format!("Back to graph {name}")) on_click=move || {
                let name=node.get_value(); selected.set(name.clone()); focus_node("data-workflow-node",&name);
            } /></div>
            {select_field("Step type",kind.into(),Signal::derive(move || {
                let mut options=super::options(KINDS);
                if unsupported() { options.insert(0,(kind.get(), graph::kind_label(&kind.get()))); }
                options
            }),change_kind,true)}
            <Show when=unsupported><kit::Alert tone="warn">"Choose a supported type or delete this step."</kit::Alert></Show>
            <Show when=move || kind.get()=="agent">
                {field("Executing agent", select_input("Executing agent",field_value("agent"),owner_select,update("agent"),true))}
            </Show>
            <Show when=move || kind.get()=="model">{input("model","Model",200,true)}</Show>
            <Show when=move || kind.get()=="parallel"><Branches value history node owner /></Show>
            <Show when=move || kind.get()=="wait">
                {input("event","Event name",256,true)}
                {field("Wait timeout (seconds)",view! {
                    <input type="number" class="k-input" required min="1" max="604800"
                        prop:value=move || value.with(|value| number(&value["timeoutSeconds"]).to_string())
                        on:input=move |event| node.with_value(|id| set_node(history,id,|value| {
                            value["timeoutSeconds"]=json!(event_target_value(&event).parse::<i64>().unwrap_or_default());
                        })) />
                })}
            </Show>
            <Show when=move || matches!(kind.get().as_str(),"agent"|"model")>{large("prompt","Step instructions",16000)}</Show>
            <Show when=move || kind.get()=="approval">{large("prompt","Approval question",4000)}</Show>
            <Show when=move || kind.get()=="condition">
                {select_field("Condition evaluation",field_value("operator"),Signal::stored(options(&[("equals","Exact match"),("contains","Contains text"),("model","Model judgment")])),
                    Callback::new(move |operator: String| node.with_value(|node| set_node(history,node,|value| {
                        value["operator"]=json!(operator);
                        if operator=="model" { value["model"]=json!(""); }
                        else if let Some(value)=value.as_object_mut() { value.remove("model"); }
                    }))),true)}
                <Show when=move || condition_model.get()>{input("model","Condition model",200,true)}{input("value","Condition question",16000,true)}</Show>
                <Show when=move || !condition_model.get()>{input("value","Comparison text",16000,false)}</Show>
            </Show>
            <Show when=move || value.with(|value| edges(value).iter().any(|(key,_,_)| *key=="next"))>
                {select_field("Continue to",field_value("next"),targets,update("next"),true)}
            </Show>
            <Show when=move || kind.get()=="condition">
                {select_field("If matched",field_value("yes"),targets,update("yes"),true)}
                {select_field("If not matched",field_value("no"),targets,update("no"),true)}
            </Show>
            <Show when=move || kind.get()=="approval">{select_field("If approved",field_value("yes"),targets,update("yes"),true)}</Show>
            <Show when=move || kind.get()=="output">
                {select_field("Result destination",Signal::derive(move || output_kind.get().into()),
                    Signal::derive(move || {
                        let mut choices = options(&[("inbox","Workflow inbox"),("channel","Section and inbox")]);
                        if output_kind.get().is_empty() {
                            choices.insert(0, ("".into(), "Choose a new destination".into()));
                        }
                        choices
                    }),
                    Callback::new(move |destination: String| set_node(history,&node.get_value(),|value| {
                        *value=json!({"id":node.get_value(),"kind":"output"});
                        if destination=="channel" { value["channel"]=json!(""); }
                    })),true)}
                <Show when=move || output_kind.get()=="channel">
                    {select_field("Destination section",field_value("channel"),options_channels,update("channel"),true)}
                    <ReadError query=channels label="Reload destination sections" />
                </Show>
                <p class="k-field__hint">"Complete the workflow with the last step result."</p>
            </Show>
            <kit::Menu name=format!("Step {name} actions") disabled=Signal::derive(move || locked.get() || graph.with(|graph| rows(&graph["nodes"]).len()<=1))
                items=vec![kit::MenuItem{label:format!("Delete step {name}"),danger:true,action:Callback::new(move |_| remove())}]>{kit::icon(kit::icons().more)}</kit::Menu>
        </fieldset>
    }
}

#[component]
fn Branches(
    value: Memo<Value>,
    history: RwSignal<History>,
    node: StoredValue<String>,
    owner: StoredValue<String>,
) -> impl IntoView {
    let count = Memo::new(move |_| value.with(|value| rows(&value["branches"]).len()));
    let change = move |index: usize, field: &'static str| {
        Callback::new(move |value: String| {
            set_node(history, &node.get_value(), |entry| {
                if let Some(branch) = entry["branches"]
                    .as_array_mut()
                    .and_then(|branches| branches.get_mut(index))
                {
                    if field == "kind" {
                        let prompt = branch["prompt"].clone();
                        *branch = if value == "agent" {
                            json!({"kind":"agent","agent":owner.get_value(),"prompt":prompt})
                        } else {
                            json!({"kind":"model","model":"","prompt":prompt})
                        };
                    } else {
                        branch[field] = json!(value);
                    }
                }
            });
        })
    };
    view! {
        <p class="k-field__hint">"Branches receive the same input. Results merge in branch order."</p>
        <For each=move || 0..count.get() key=|index| *index children=move |index| {
            let branch = move |field: &'static str| Signal::derive(move || value.with(|value| text(&value["branches"][index][field]).to_owned()));
            let kind = branch("kind");
            view! {
                <fieldset class="k-fieldset"><legend>{format!("Branch {}",index+1)}</legend>
                    {select_field("Executor",kind,Signal::stored(options(&[("agent","Agent"),("model","Model")])),change(index,"kind"),true)}
                    <Show when=move || kind.get()=="agent">
                        {select_field("Branch agent",branch("agent"),Signal::derive(directory),change(index,"agent"),true)}
                    </Show>
                    <Show when=move || kind.get()=="model">
                        {field("Branch model",view! { <input class="k-input" required maxlength="200" prop:value=branch("model")
                            on:input=move |event| change(index,"model").run(event_target_value(&event)) /> })}
                    </Show>
                    {field("Branch instructions",view! { <textarea class="k-input k-textarea" required maxlength="16000" prop:value=branch("prompt")
                        on:input=move |event| change(index,"prompt").run(event_target_value(&event))></textarea> })}
                    <kit::Button label=kit::text(format!("Remove branch {}",index+1)) disabled=Signal::derive(move || count.get()<=2)
                        on_click=move || {
                            focus_node("data-workflow-settings",&node.get_value());
                            set_node(history,&node.get_value(),|value| {
                                if let Some(branches)=value["branches"].as_array_mut().filter(|branches| index<branches.len()&&branches.len()>2) { branches.remove(index); }
                            });
                        } />
                </fieldset>
            }
        } />
        <kit::Button label=kit::text("Add branch") disabled=Signal::derive(move || count.get()>=8)
            on_click=move || set_node(history,&node.get_value(),|value| {
                if let Some(branches)=value["branches"].as_array_mut().filter(|branches| branches.len()<8) {
                    branches.push(json!({"kind":"agent","agent":owner.get_value(),"prompt":""}));
                }
            }) />
    }
}
