use super::fallback_fields::{BackupSection, BackupState};
use super::permission_fields::{
    default_model_options, ensure_default_permission_mode, reset_provider_options,
};
use super::providers::{provider_options, recommended_model, Models, ProviderInstances, Text};
use super::swarm_fields::{
    blocked_switch_row, model_section, number, switch_row, thread_limit_field, typed_thread_limit,
    ModelSectionProps, SwarmState,
};
use super::validation::*;
use super::*;
use crate::{
    connection_ui::{self as ui, query, query_request},
    shell::{Machines, RefreshMachines},
};
use wasm_bindgen::JsCast;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Avatar,
    Availability,
    Export,
    Sites,
}

pub(super) fn agent_form(
    lifecycle: Lifecycle,
    agent: Option<Agent>,
    default_model: String,
    onboarding: Option<Setup>,
    preselected_machine: Option<String>,
) -> impl IntoView {
    let editing = agent.is_some();
    let builtin = agent.as_ref().is_some_and(|agent| agent.builtin);
    let profile = agent
        .as_ref()
        .map(|agent| agent.profile.clone())
        .unwrap_or_default();
    let id = StoredValue::new(
        agent
            .as_ref()
            .map(|agent| agent.id.clone())
            .unwrap_or_default(),
    );
    let original = StoredValue::new(agent.clone());
    let journal = Journal::new(
        if editing {
            lifecycle.key(&format!(
                "minarbot:leptos-action:/api/agents/{}/edit",
                id.get_value()
            ))
        } else {
            lifecycle.key("minarbot-agent-creation")
        },
        64_000,
        if editing {
            if builtin {
                valid_edit_builtin
            } else {
                valid_edit
            }
        } else {
            valid_creation
        },
    );
    let saved = journal.pending.get_untracked().unwrap_or(Value::Null);
    let initial =
        |key: &str, default: String| saved[key].as_str().map(str::to_owned).unwrap_or(default);
    let choose_machine = !editing && onboarding.is_none() && lifecycle.machine().is_none();
    let machine = RwSignal::new(if choose_machine && saved.is_null() {
        preselected_machine.unwrap_or_default()
    } else {
        initial("environmentId", String::new())
    });
    let remote = Signal::derive(move || !machine.with(String::is_empty));
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    let selected_peer = Memo::new(move |_| {
        let id = machine.get();
        machines.and_then(|machines| {
            machines.with(|data| {
                data.as_ref()
                    .and_then(|data| data.as_ref().ok())
                    .and_then(|data| {
                        data.machines
                            .iter()
                            .find(|peer| id == peer.id && peer.agent_setup.paired())
                            .cloned()
                    })
            })
        })
    });
    let can_create_remotely = Memo::new(move |_| {
        selected_peer.with(|peer| {
            peer.as_ref()
                .is_some_and(|peer| peer.agent_setup.can_create(&peer.status))
        })
    });
    let setup = RwSignal::new(saved["setup"] == true);
    let default_name = agent
        .as_ref()
        .map(|agent| agent.name.clone())
        .unwrap_or_else(|| random_agent_name(&lifecycle.existing_names()));
    let name = RwSignal::new(initial("name", default_name));
    let role = RwSignal::new(initial(
        "role",
        agent
            .as_ref()
            .map(|agent| agent.role.clone())
            .unwrap_or_default(),
    ));
    let swarm = SwarmState::new(lifecycle, &profile, &saved, remote);
    let backup = BackupState::new(lifecycle, &profile, &saved, remote);
    let instructions = RwSignal::new(initial("instructions", profile.instructions));
    let model = RwSignal::new(initial(
        "model",
        if editing {
            profile.model
        } else if remote.get_untracked() {
            String::new()
        } else {
            default_model
        },
    ));
    let provider_instance = RwSignal::new(initial(
        "providerInstance",
        onboarding.map_or(profile.provider_instance, |setup| {
            setup.provider.get_untracked()
        }),
    ));
    let model_options = RwSignal::new({
        let mut opts = saved["modelOptions"]
            .as_object()
            .cloned()
            .or_else(|| profile.model_options.as_object().cloned())
            .map(Value::Object)
            .unwrap_or_else(default_model_options);
        if !editing {
            ensure_default_permission_mode(&mut opts);
        }
        opts
    });
    let goal = RwSignal::new(initial(
        "goalJudgeModel",
        profile.goal_judge_model.unwrap_or_default(),
    ));
    let memory = RwSignal::new(initial("memoryModel", profile.memory_model));
    let threads = RwSignal::new(thread_limit_text(
        saved["threadLimit"]
            .as_u64()
            .or(profile.thread_limit)
            .unwrap_or(NO_THREAD_LIMIT),
    ));
    let budget = RwSignal::new(
        saved["toolBudget"]
            .as_u64()
            .or(profile.tool_budget)
            .unwrap_or(DEFAULT_TOOL_BUDGET)
            .to_string(),
    );
    let web = RwSignal::new(
        saved["webAccess"]
            .as_bool()
            .unwrap_or(profile.web_access != Some(0)),
    );
    let learn = RwSignal::new(
        saved["learnFromConversations"]
            .as_bool()
            .unwrap_or(profile.learn_from_conversations != Some(0)),
    );
    let sandboxed = RwSignal::new(
        saved["isolationMode"]
            .as_str()
            .unwrap_or(profile.isolation_mode.as_str())
            == "sandboxed",
    );
    let model_edited = RwSignal::new(editing || !saved.is_null());
    let instances = query::<ProviderInstances>(move || lifecycle.api("/api/provider-instances"));
    let models = query_request::<Models, _>(move || {
        let instance = provider_instance.get_untracked();
        if instance.is_empty() {
            return None;
        }
        let machine = machine.get_untracked();
        if !machine.is_empty() && !can_create_remotely.get_untracked() {
            return None;
        }
        Some(async move {
            if machine.is_empty() {
                api::read(&lifecycle.api(&format!(
                    "/api/provider-instances/{}/models",
                    ui::encode(&instance)
                )))
                .await
            } else {
                api::command(
                    "/api/machines/agent-models",
                    json!({
                        "environmentId":machine, "providerInstance":instance
                    }),
                )
                .await
            }
        })
    });
    let submit_error = RwSignal::new(String::new());
    let clear_error = Callback::new(move |()| submit_error.set(String::new()));
    let select_machine = move |selected| {
        models.invalidate();
        models.data.set(None);
        machine.set(selected);
        provider_instance.set(String::new());
        model.set(String::new());
        model_options.update(reset_provider_options);
        model_edited.set(false);
        swarm.reset();
        backup.reset();
        setup.set(false);
        submit_error.set(String::new());
    };
    if choose_machine {
        Effect::new(move |_| {
            if remote.get()
                && !selected_peer.with(Option::is_some)
                && machines
                    .is_some_and(|machines| machines.with(|data| matches!(data, Some(Ok(_)))))
            {
                select_machine(String::new());
            }
        });
    }
    if let Some(setup) = onboarding {
        Effect::watch(
            move || setup.provider.get(),
            move |provider, _, _| {
                instances.reload.run(());
                if !journal.locked() && provider_instance.get_untracked() != *provider {
                    provider_instance.set(provider.clone());
                    model.set(String::new());
                    model_options.update(reset_provider_options);
                    model_edited.set(false);
                } else {
                    models.reload.run(());
                }
            },
            false,
        );
    }
    Effect::watch(
        move || {
            (
                machine.get(),
                provider_instance.get(),
                can_create_remotely.get(),
            )
        },
        move |_, _, _| {
            models.data.set(None);
            models.reload.run(());
        },
        false,
    );
    Effect::new(move |_| {
        if !model_edited.get_untracked() {
            if let Some(recommended) = models
                .data
                .with(|data| data.as_ref().and_then(recommended_model))
            {
                model.set(recommended);
            }
        }
    });
    if !editing {
        Effect::new(move |_| {
            if !remote.get() && provider_instance.with_untracked(String::is_empty) {
                let sole_ready = instances.data.with(|data| {
                    let ready: Vec<_> = data
                        .as_ref()
                        .map(provider_options)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(_, _, ready, _)| *ready)
                        .collect();
                    (ready.len() == 1).then(|| ready[0].0.clone())
                });
                if let Some(id) = sole_ready {
                    provider_instance.set(id);
                }
            }
        });
    }
    let tool = RwSignal::new(None::<Tool>);
    let look = RwSignal::new(None::<avatar::Look>);
    let tab = RwSignal::new("profile");
    let advanced = NodeRef::<leptos::html::Details>::new();
    let form = NodeRef::<leptos::html::Form>::new();
    let confirm = use_context::<Confirm>().unwrap_or_else(|| RwSignal::new(None));
    let locked = Signal::derive(move || journal.locked());
    let close = move || lifecycle.close();
    let revision = agent.as_ref().map(|agent| agent.revision);
    let refresh_machines = use_context::<RefreshMachines>();
    let created = move |updated: Value| {
        if setup.get_untracked() && onboarding.is_none() && lifecycle.machine().is_none() {
            lifecycle.watch_draft(&updated);
        }
        if let Some(setup) = onboarding {
            lifecycle.refresh("", false);
            setup.created.run(updated);
        } else {
            lifecycle.start_chat(&updated);
        }
    };
    let finish = move |updated: Value, machine: String| {
        if editing {
            lifecycle.close();
            lifecycle.refresh(&id.get_value(), true);
        } else if !machine.is_empty() {
            if let Some(refresh) = refresh_machines {
                refresh.0.run(());
            }
            lifecycle.close();
            let id = updated["id"].as_str().unwrap_or_default();
            crate::router::open(&format!("/machines/{machine}/agents/{id}"));
        } else if let Some(look) = look.get_untracked() {
            spawn_local(async move {
                let image = avatar::png(look).await;
                let id = updated["id"].as_str().unwrap_or_default();
                let saved = match image {
                    Ok(image) => avatar::save_created(lifecycle, id, image).await,
                    Err(error) => Err(error),
                };
                if saved.is_err() {
                    avatar::record_failure(id);
                }
                created(updated);
            });
        } else {
            created(updated);
        }
    };
    let send = move |body| {
        let machine = journal
            .pending
            .with_untracked(|pending| {
                pending
                    .as_ref()
                    .and_then(|command| command["environmentId"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| machine.get_untracked());
        if !machine.is_empty() && !remote.get_untracked() {
            journal
                .error
                .set("Saved machine is no longer paired.".into());
            return;
        }
        journal.run(
            body,
            |command| {
                if let Some(machine) = command["environmentId"].as_str() {
                    let mut agent = command.clone();
                    if let Some(agent) = agent.as_object_mut() {
                        agent.remove("environmentId");
                        // Send only changed limits: older peers refuse these
                        // fields, or a Parallel chats of 0 (no limit).
                        for (key, default) in [
                            ("threadLimit", NO_THREAD_LIMIT),
                            ("toolBudget", DEFAULT_TOOL_BUDGET),
                        ] {
                            if agent.get(key).and_then(Value::as_u64) == Some(default) {
                                agent.remove(key);
                            }
                        }
                    }
                    return (
                        "/api/machines/agents".into(),
                        json!({"id":command["id"], "environmentId":machine, "agent":agent}),
                    );
                }
                (
                    if editing {
                        lifecycle.api(&format!("/api/agents/{}/edit", id.get_value()))
                    } else {
                        lifecycle.api("/api/agents")
                    },
                    command.clone(),
                )
            },
            true,
            move |updated| finish(updated, machine),
        )
    };
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        let remote = remote.get_untracked();
        if journal.locked()
            || models.busy.get_untracked()
            || (!remote && swarm.enabled.get_untracked() && swarm.models.busy.get_untracked())
            || (!remote
                && !backup.provider_instance.with_untracked(String::is_empty)
                && backup.models.busy.get_untracked())
        {
            return;
        }
        submit_error.set(String::new());
        let mut name_value = name.get_untracked().trim().to_owned();
        let mut brief = instructions.get_untracked().trim().to_owned();
        let drafting = !editing && setup.get_untracked();
        if name_value.is_empty() && drafting {
            name_value = "New agent".into();
        }
        if brief.is_empty() && !editing && !drafting {
            brief = "Help the user complete their tasks.".into();
        }
        let (thread_limit, tool_budget) = (
            typed_thread_limit("threadLimit", &threads.get_untracked()),
            budget.get_untracked().parse::<u64>().ok(),
        );
        let model_value = model.get_untracked().trim().to_owned();
        let primary_provider = provider_instance.get_untracked();
        let invalid = if name_value.is_empty() {
            Some(("name", "profile", "Enter a name."))
        } else if brief.is_empty() && !builtin {
            Some(("instructions", "profile", "Instructions are required."))
        } else if remote && !can_create_remotely.get_untracked() {
            Some(("agent-machine", "profile", "Choose an available machine."))
        } else if primary_provider.is_empty() {
            Some(("provider-instance", "model", "Choose a provider."))
        } else if model_value.is_empty() {
            Some(("model", "model", "Model is required."))
        } else if let Some(err) = (!remote)
            .then(|| swarm.validate(primary_provider.trim()))
            .flatten()
        {
            Some(err)
        } else if thread_limit.is_none() {
            Some((
                "threadLimit",
                "advanced",
                "Use 1–32 parallel chats, or leave it empty for no limit.",
            ))
        } else if !tool_budget.is_some_and(|value| (10..=200).contains(&value)) {
            Some(("toolBudget", "advanced", "Use a tool step limit of 10–200."))
        } else {
            None
        };
        if let Some((field, section, message)) = invalid {
            if editing {
                tab.set(section);
            } else if section != "profile" {
                if let Some(advanced) = advanced.get_untracked() {
                    advanced.set_open(true);
                }
            }
            submit_error.set(message.into());
            request_animation_frame(move || {
                if let Some(field) = document()
                    .get_element_by_id(field)
                    .and_then(|field| field.dyn_into::<web_sys::HtmlElement>().ok())
                {
                    let _ = field.focus();
                }
            });
            return;
        }
        let mut submitted_model_options = model_options.get_untracked();
        ensure_default_permission_mode(&mut submitted_model_options);
        let mut body = json!({
            "name": name_value, "role": role.get_untracked().trim(), "model":model_value,
            "instructions":brief, "threadLimit":thread_limit, "toolBudget":tool_budget,
            "providerInstance":primary_provider, "modelOptions":submitted_model_options,
        });
        if !remote {
            swarm.write_body(&mut body);
            backup.write_body(&mut body);
        }
        if let Some(revision) = revision {
            body["revision"] = json!(revision);
            body["webAccess"] = json!(web.get_untracked());
            body["learnFromConversations"] = json!(learn.get_untracked());
            body["isolationMode"] = json!(if sandboxed.get_untracked() {
                "sandboxed"
            } else {
                "personal"
            });
            body["memoryModel"] = json!(memory.get_untracked().trim());
            let changed_goal = goal.get_untracked();
            if original.with_value(|agent| {
                agent
                    .as_ref()
                    .and_then(|agent| agent.profile.goal_judge_model.as_deref())
                    .unwrap_or_default()
                    != changed_goal
            }) {
                body["goalJudgeModel"] = json!(changed_goal.trim());
            }
        } else if remote {
            body["environmentId"] = json!(machine.get_untracked());
        } else {
            if sandboxed.get_untracked() {
                body["isolationMode"] = json!("sandboxed");
            }
            if drafting {
                body["setup"] = json!(true);
            }
        }
        send(body);
    };
    let cancel_tool = move || tool.set(None);
    let avatar_title = agent
        .as_ref()
        .map(|agent| agent.name.clone())
        .unwrap_or_else(|| "Avatar".into());
    let menu = agent.as_ref().map(|agent| {
        let name = StoredValue::new(agent.name.clone());
        let visibility = if agent.hidden { "Restore agent" } else { "Hide agent" };
        let items = vec![
            MenuItem { label: "Export template".into(), danger: false, action: Callback::new(move |()| tool.set(Some(Tool::Export))) },
            MenuItem { label: visibility.into(), danger: false, action: Callback::new(move |()| tool.set(Some(Tool::Availability))) },
            MenuItem { label: "Delete agent".into(), danger: true, action: Callback::new(move |()| delete(lifecycle, Some(confirm), id, name, submit_error)) },
        ];
        content(move || view! { <Menu name="Agent profile actions".to_owned() items>{icon(icons().more)}</Menu> })
    });
    let name_label = Signal::derive(move || {
        if !editing && setup.get() {
            "Temporary name".to_owned()
        } else {
            "Name".to_owned()
        }
    });
    let profile_fields = view! {
        <div class="agent-profile__avatar" hidden=remote>
            {move || avatar::preview(lifecycle.live(&id.get_value()), look.get(), name)}
            <span class="agent-profile__name">{avatar_title.clone()}</span>
            <Button label="Change" disabled=locked click=Callback::new(move |()| tool.set(Some(Tool::Avatar))) />
        </div>
        <Text id="name" label=name_label value=name locked max=80 placeholder=text("Iris") optional=move || !editing && setup.get() changed=clear_error />
        <Text id="role" label=text("Role") value=role locked max=60 optional=true changed=clear_error />
        <label class="k-field" for="instructions"><span class="k-field__label">{move || if builtin { "Custom instructions" } else if !editing && setup.get() { "Brief" } else { "Instructions" }}<span class="k-field__optional" hidden=move || !builtin && (editing || setup.get())>"Optional"</span></span>
            <textarea id="instructions" name="instructions" class="k-input k-textarea" rows="6" maxlength="8000" placeholder=move || if builtin { "Add standing preferences or workflow rules (layered above built-in operations)…" } else if !editing && setup.get() { "Describe the work this agent should help with." } else { "" } prop:value=instructions readonly=locked on:input=move |event| {
                instructions.set(event_target_value(&event));
                clear_error.run(());
            }></textarea>
            {builtin.then(|| view! { <p class="k-field__hint">"Layered above the Chief of Staff's built-in Minarbot setup, handoff, and operations instructions."</p> })}
            {editing.then(|| view! { <span class="agent-profile__count" aria-hidden="true">{move || format!("{}/8000", instructions.with(|text| text.encode_utf16().count()))}</span> })}
        </label>
    };
    let instance_options = Signal::derive(move || {
        if remote.get() {
            return selected_peer.with(|peer| {
                peer.as_ref()
                    .and_then(|peer| peer.agent_setup.provider_instances.as_ref())
                    .into_iter()
                    .flatten()
                    .map(|provider| {
                        let reason = if !provider.enabled {
                            "Disabled"
                        } else if !provider.installed {
                            "Not installed"
                        } else {
                            ""
                        };
                        (
                            provider.id.clone(),
                            provider.display_name.clone(),
                            reason.is_empty(),
                            reason.to_owned(),
                        )
                    })
                    .collect()
            });
        }
        instances
            .data
            .with(|data| data.as_ref().map(provider_options).unwrap_or_default())
    });
    let model_fields = model_section(ModelSectionProps {
        editing,
        remote,
        locked,
        sandboxed,
        provider_instance,
        model,
        model_options,
        model_edited,
        goal,
        learn,
        instances,
        models,
        instance_options,
        swarm,
        clear_error,
    });
    let backup_fields = view! {
        <BackupSection backup locked remote instances instance_options clear_error />
    };
    let sandbox_unavailable = Signal::derive(move || {
        instances.data.with(|data| {
            data.as_ref()
                .and_then(|data| data.sandbox_unavailable.clone())
        })
    });
    let limits = move || {
        view! {
            {thread_limit_field("threadLimit", threads, locked, clear_error)}
            {number("toolBudget", "Tool step limit", budget, 10, 200, locked, clear_error)}
            <Show when=move || !remote.get()>
                <div class="k-stack">
                    <Card>{blocked_switch_row("Sandboxed environment", sandboxed.into(), locked, sandbox_unavailable, Callback::new(move |value| { sandboxed.set(value); clear_error.run(()); }))}</Card>
                    <Show when=move || sandbox_unavailable.with(Option::is_none)>
                        <p class="k-field__hint">"Runs in a private home and OS sandbox, hiding personal files and confining network traffic. On macOS it is enforced with Seatbelt: file names and sizes outside the sandbox stay visible (contents do not), and local dev servers are not supported in Sandboxed mode."</p>
                    </Show>
                </div>
            </Show>
        }
    };
    let recovery = view! {
        <Recovery journal confirm title=if editing { "Profile change is not confirmed" } else { "Creation is not confirmed yet" }
            retry=Callback::new(move |()| send(Value::Null)) refresh=Callback::new(move |()| {
                if editing { lifecycle.refresh(&id.get_value(), true); }
            }) />
    };
    let advanced_section = editing.then(|| view! {
        <div class="k-tabs__panel" role="tabpanel" id="agent-panel-advanced" aria-labelledby="agent-tab-advanced" hidden=move || tab.get() != "advanced">
            {limits()}
            <Card>
                {switch_row("Web access", web.into(), locked, Callback::new(move |value| web.set(value)))}
            </Card>
            <Show when=move || tab.get() == "advanced">
                {move || (!builtin && lifecycle.machine().is_none()).then(|| resources::computer(id.get_value()))}
                {move || resources::folder(id.get_value())}
            </Show>
            <div class="details-list agent-profile__resources">
                <Show when=move || tab.get() == "advanced">
                    {move || crate::memory::profile_resources(id.get_value())}
                </Show>
                <button type="button" class="panel-row panel-row--link" on:click=move |_| tool.set(Some(Tool::Sites))>
                    <ui::Icon name="globe" /><span class="panel-row__title">"Agent sites"</span><ui::Icon name="chevron-right" />
                </button>
            </div>
        </div>
    });
    let conditional_form = if editing {
        view! {
            <div class="k-tabs">
                <div class="k-tabs__list" role="tablist" aria-label="Agent profile" on:keydown=move |event| crate::settings::move_focus(&event, "[role=tablist]", true)>
                    {[("profile","Profile"),("model","Model"),("advanced","Advanced")].into_iter().map(|(id, label)| view! {
                        <button type="button" id=format!("agent-tab-{id}") aria-controls=format!("agent-panel-{id}")
                          role="tab" class="k-tabs__tab" aria-selected=move || (tab.get() == id).to_string()
                          data-state=move || if tab.get() == id { "active" } else { "inactive" }
                          tabindex=move || if tab.get() == id { 0 } else { -1 } on:click=move |_| tab.set(id)>{label}</button>
                    }).collect_view()}
                </div>
                <form id="agent-form" node_ref=form class="k-fieldset" novalidate on:submit=submit>
                    <div class="k-tabs__panel" role="tabpanel" id="agent-panel-profile" aria-labelledby="agent-tab-profile" hidden=move || tab.get() != "profile">{profile_fields}</div>
                    <div class="k-tabs__panel" role="tabpanel" id="agent-panel-model" aria-labelledby="agent-tab-model" hidden=move || tab.get() != "model">{model_fields}{backup_fields}</div>
                    {advanced_section}
                </form>
            </div>
        }.into_any()
    } else {
        let paired = Signal::derive(move || {
            machines.map_or_else(Vec::new, |machines| {
                machines.with(|data| {
                    data.as_ref()
                        .and_then(|data| data.as_ref().ok())
                        .into_iter()
                        .flat_map(|data| {
                            data.machines
                                .iter()
                                .filter(|peer| peer.agent_setup.paired())
                                .map(|peer| {
                                    (
                                        peer.id.clone(),
                                        peer.name.clone(),
                                        peer.agent_setup.create_block(&peer.status),
                                    )
                                })
                        })
                        .collect::<Vec<_>>()
                })
            })
        });
        view! {
            <form id="agent-form" node_ref=form class="k-fieldset" novalidate on:submit=submit>
                <Show when=move || choose_machine && !paired.with(Vec::is_empty)>
                    {move || {
                        let environment = query::<Value>(|| "/api/environment".into());
                        view! {
                            <Field id="agent-machine" label="Machine">
                                <span class="connection-select">
                                    <select id="agent-machine" name="environmentId" class="k-input" prop:value=machine disabled=locked
                                        on:change=move |event| select_machine(event_target_value(&event))>
                                        <option value="" prop:selected=move || !remote.get()>
                                            {move || environment.data.with(|data| {
                                                data.as_ref().and_then(|data| data["name"].as_str())
                                                    .filter(|name| !name.trim().is_empty()).unwrap_or("This machine").to_owned()
                                            })}
                                        </option>
                                        {move || paired.get().into_iter().map(|(id, name, reason)| {
                                            let selected = id.clone();
                                            view! {
                                                <option value=id disabled=reason.is_some()
                                                    prop:selected=move || machine.with(|machine| *machine == selected)>
                                                    {if let Some(reason) = reason { format!("{name} · {reason}") } else { name }}
                                                </option>
                                            }
                                        }).collect_view()}
                                    </select>
                                    <span class="k-select__chev" aria-hidden="true"><ui::Icon name="chevron-down" /></span>
                                </span>
                            </Field>
                        }
                    }}
                </Show>
                <div class="k-choice" role="radiogroup" aria-label="How to create an agent" hidden=remote
                    on:keydown=move |event| crate::settings::move_focus(&event, "[role=radiogroup]", true)>
                    {[(false, "Manual"), (true, "Draft with AI")].into_iter().map(|(drafting, label)| view! {
                        <button type="button" class="k-choice__opt" class:is-active=move || setup.get() == drafting
                            role="radio" aria-checked=move || (setup.get() == drafting).to_string() tabindex=move || if setup.get() == drafting { 0 } else { -1 }
                            disabled=locked on:click=move |_| { setup.set(drafting); clear_error.run(()); }><span class="k-choice__title">{label}</span></button>
                    }).collect_view()}
                </div>
                {profile_fields}
                <details class="k-collapsible connection-disclosure" node_ref=advanced open=true>
                    <summary class="k-collapsible__trigger"><span class="k-collapsible__title">"Advanced settings"</span>
                      <span class="k-collapsible__chev"><ui::Icon name="chevron-down" /></span></summary>
                    <div class="k-collapsible__content">{model_fields}{backup_fields}{limits()}</div>
                </details>
            </form>
        }.into_any()
    };
    let actions = move || {
        view! {
            <Button label=if onboarding.is_some() { "Back" } else { "Cancel" }
                click=Callback::new(move |()| if let Some(setup) = onboarding { setup.back.run(()); } else { close(); }) disabled=journal.busy />
            <button type="submit" form="agent-form" class="k-btn k-btn--primary k-btn--md" class:is-busy=journal.busy
                disabled=move || journal.busy.get() || journal.invalid.get() || models.busy.get() || (!remote.get() && swarm.enabled.get() && swarm.models.busy.get()) || (!remote.get() && !backup.provider_instance.with(String::is_empty) && backup.models.busy.get()) on:click=move |event| {
                    if journal.pending.with_untracked(Option::is_some) { event.prevent_default(); send(Value::Null); }
                }>{move || if journal.busy.get() { "Saving..." } else if journal.pending.with(Option::is_some) { if editing { "Retry saved change" } else { "Retry creation" } }
                else if editing { "Save changes" } else if setup.get() { "Create and draft" } else { "Create agent" }}</button>
        }
    };
    let body = view! {
        {recovery}
        <div class="agent-profile" class:agent-profile--edit=editing>
            {conditional_form}
            {error(submit_error)}
        </div>
    }
    .into_any();
    let frame = if onboarding.is_some() {
        view! { {body}<footer class="first-run__actions">{actions()}</footer> }.into_any()
    } else {
        let title = if editing {
            "Agent profile"
        } else {
            "New agent"
        };
        let host = lifecycle.machine().and_then(|id| {
            machines?.with_untracked(|value| {
                value
                    .as_ref()?
                    .as_ref()
                    .ok()?
                    .machines
                    .iter()
                    .find(|machine| machine.id == id)
                    .map(|machine| machine.name.clone())
            })
        });
        view! {
            <Dialog id="agent-profile" title=text(host.map_or_else(|| title.to_owned(), |host| format!("{title} on {host}")))
                open=Signal::stored(true) on_close=close select_input=editing size=if editing { "lg" } else { "md" } locked=journal.busy actions=content(move || menu.map(|menu| menu()))
                footer=content(actions)>{body}</Dialog>
        }.into_any()
    };
    view! {
        {frame}
        {move || match tool.get() {
            Some(Tool::Avatar) => original.with_value(|agent| match agent {
                Some(agent) => avatar::editor(lifecycle, agent.clone(), cancel_tool).into_any(),
                None => avatar::picker_dialog(name, look, cancel_tool).into_any(),
            }),
            Some(Tool::Availability) => lifecycle.get(&id.get_value()).map(|agent| availability(lifecycle, agent, Signal::stored(true), cancel_tool, true)).into_any(),
            Some(Tool::Export) => lifecycle.get(&id.get_value()).map(|agent| templates::export(agent, cancel_tool, false)).into_any(),
            Some(Tool::Sites) => resources::sites(id.get_value(), cancel_tool).into_any(),
            None => ().into_any(),
        }}
    }
}
