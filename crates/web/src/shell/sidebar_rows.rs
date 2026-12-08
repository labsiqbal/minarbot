use super::*;

/// Agents on paired machines, one group per machine.
pub(super) fn remote_rows(
    agent_search: RwSignal<String>,
    online: RwSignal<bool>,
    attention: RwSignal<bool>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    route_path: impl Fn() -> String + Copy + Send + 'static,
    lifecycle: Lifecycle,
    chevron_icon: StoredValue<String>,
) -> impl Fn() -> AnyView + Send + 'static {
    move || {
        let query = agent_search.get().trim().to_lowercase();
        let online = online.get();
        let hidden = attention.get();
        machines.with(|result| match result {
            Some(Ok(result)) if !hidden => result.machines.iter()
                .filter(|machine| !online || machine.status == "online")
                .filter_map(|machine| {
                    let status = machine_status(&machine.status);
                    let online = machine.status == "online";
                    let count = machine.agent_count.unwrap_or(machine.agents.len());
                    // Hidden agents follow the others, marked as hidden.
                    let agents = machine.agents.iter().filter(|agent| !agent.hidden).chain(machine.agents.iter().filter(|agent| agent.hidden));
                    let links = agents.filter_map(|agent| {
                        if !format!("{} {}", agent.name, agent.role).to_lowercase().contains(&query) { return None; }
                        let path = format!("/machines/{}/agents/{}", machine.id, agent.id);
                        let current = route_path().strip_prefix(&path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
                        let detail = if agent.hidden { "Hidden".to_owned() } else { agent.role.clone() };
                        let actions = machine.agent_access.then(|| agent_profile::row_actions(lifecycle.on_machine(machine.id.clone()),
                            agent.id.clone(), agent.name.clone(), agent.hidden, agent.visibility_revision, false));
                        Some(view! {
                            <div class="sidebar-agent" on:contextmenu=agent_context_menu on:keydown=agent_menu_key>
                            <a class="bot-row" class:is-selected=current href=path aria-current=current.then_some("page")
                                aria-label=format!("{} on {}", agent.name, machine.name)>
                                <span class="bot-row__avatar">
                                    <span class="avatar bs-avatar" aria-hidden="true">{crate::mascot::face(&agent.name)}</span>
                                    <span class=if online { "status-dot is-online" } else { "status-dot is-offline" } role="img" aria-label=status></span>
                                </span>
                                <span class="bot-row__text"><span class="bot-row__name">{agent.name.clone()}</span><span class="bot-row__preview">{detail}</span></span>
                            </a>{actions}
                            </div>
                        })
                    }).collect_view();
                    if links.is_empty() && !query.is_empty() { return None; }
                    // With agent access the full form runs there; else the paired
                    // machine's agent setup creates a simpler agent.
                    let new_agent = (query.is_empty() && if machine.agent_access { online } else { machine.agent_setup.can_create(&machine.status) }).then(|| {
                        let target = if machine.agent_access { DialogTarget::Machine(machine.id.clone(), None) } else { DialogTarget::Create(Some(machine.id.clone())) };
                        view! {
                            <button type="button" class="bot-list__empty" aria-label=format!("New agent on {}", machine.name)
                                on:click=move |_| lifecycle.open(target.clone())>
                                <span class="bot-list__empty-plus"><crate::connection_ui::Icon name="plus" /></span>
                                <span><span class="bot-row__name">"New agent"</span></span>
                            </button>
                        }
                    });
                    Some(view! {
                        <details class="machine-group" open>
                            <summary class="machine-group__header" title=format!("{} · {status}", machine.name)>
                                <span class="machine-group__chevron" inner_html=chevron_icon.get_value()></span>
                                <span class="sidebar-machine-icon"><crate::connection_ui::Icon name="server" /></span>
                                <span class="machine-group__name">{machine.name.clone()}</span>
                                <span class="machine-group__count" aria-label=format!("{count} agents")>{count}</span>
                                <span class=format!("machine-dot is-{}", machine.status) role="img" aria-label=status title=status></span>
                            </summary>
                            <div class="machine-group__content" role="group" aria-label=format!("{} contents", machine.name)>
                                {(!online).then(|| view! { <p class="machine-group__note">{format!("{status} · Last known agents")}</p> })}
                                <nav class="bot-list" aria-label=format!("Agents on {}", machine.name)>
                                    {if links.is_empty() && new_agent.is_none() { view! { <p class="machine-group__note">"No agents cached yet."</p> }.into_any() } else { links.into_any() }}
                                    {new_agent}
                                </nav>
                            </div>
                        </details>
                    })
                }).collect_view().into_any(),
            Some(Err(_)) if !hidden => view! { <p class="machine-group__note" role="status">"Machines could not be refreshed."</p> }.into_any(),
            _ => ().into_any(),
        })
    }
}

/// Projects with their sections, filtered by the project search and Needs you filter.
#[allow(clippy::too_many_arguments)]
pub(super) fn project_rows(
    project_search: RwSignal<String>,
    attention: RwSignal<bool>,
    pending: ReadSignal<Option<Vec<attention::Notice>>>,
    projects: RwSignal<Option<Result<Projects, String>>>,
    retry: impl Fn() + Copy + Send + 'static,
    route_path: impl Fn() -> String + Copy + Send + 'static,
    project_commands: Commands,
    chevron_icon: StoredValue<String>,
    folder_icon: StoredValue<String>,
    open_icon: StoredValue<String>,
    section_icon: StoredValue<String>,
) -> impl Fn() -> AnyView + Send + 'static {
    move || {
        let query = project_search.get().trim().to_lowercase();
        let needs_you_only = attention.get();
        let notices = pending.get();
        let channel_needs_you = |section: &crate::projects::Section| {
            section.needs_you
                || notices.iter().flatten().any(|notice| {
                    notice.channel.as_deref() == Some(section.id.as_str())
                })
        };
        let thread_needs_you = |thread: &crate::projects::Thread| {
            !thread.archived
                && (thread.needs_you
                    || notices.iter().flatten().any(|notice| {
                        notice.thread.as_deref() == Some(thread.id.as_str())
                    }))
        };
        projects.with(|projects| match projects {
            None => view! { <p class="machine-group__note" role="status">"Loading projects…"</p> }.into_any(),
            Some(Err(_)) => view! { <p class="machine-group__note" role="alert">"Projects could not be loaded."</p><button class="k-btn k-btn--sm" on:click=move |_| retry()>"Retry"</button> }.into_any(),
            Some(Ok(projects)) => {
                let rows = projects.projects.iter().filter(|project| !project.archived).filter_map(|project| {
                    let name_matches = format!("{} {}", project.name, project.description).to_lowercase().contains(&query);
                    let matching = |section: &&crate::projects::Section| {
                        !section.archived
                            && (name_matches || section.name.to_lowercase().contains(&query))
                            && (!needs_you_only || channel_needs_you(section))
                    };
                    let has_sections = project.sections.iter().any(|section| matching(&section));
                    let has_thread_attention = project.threads.iter().any(&thread_needs_you);
                    if needs_you_only && !has_sections && !has_thread_attention {
                        return None;
                    }
                    let sections = project.sections.iter().filter(matching).map(|section| {
                        let path = format!("/rooms/{}", section.id);
                        let current = route_path() == path;
                        let unread = section.activity > section.read_position;
                        view! { <div class="project-navigation__section" class:is-selected=current>
                            <a class="project-navigation__room" class:is-selected=current href=path aria-current=current.then_some("page")
                                aria-label=format!("# {} in {}{}", section.name, project.name, if unread { " - Unread" } else { "" })>
                                <span class="appearance-icon" inner_html=section_icon.get_value()></span><span>{section.name.clone()}</span>
                                {unread.then(|| view! { <span class="project-navigation__unread" role="img" aria-label="Unread"></span> })}
                            </a>
                            {management::section_menu(project_commands, project.clone(), section.clone())}
                        </div> }
                    }).collect_view();
                    if !name_matches && !has_sections { return None; }
                    let path = format!("/projects/{}", project.id);
                    let current = route_path() == path;
                    let key = StoredValue::new(format!("minarbot:sidebar-project:{}", project.id));
                    let expanded = RwSignal::new(key.with_value(|key| preference(key).as_deref() != Some("closed")));
                    let searching = !query.is_empty();
                    let open = move || searching || expanded.get();
                    let change = move |show| {
                        expanded.set(show);
                        key.with_value(|key| save_preference(key, if show { "open" } else { "closed" }));
                    };
                    let name = project.name.clone();
                    Some(view! {
                        <div class="project-navigation__project">
                            <div class="project-navigation__header" class:is-selected=current>
                                <button class="k-icon-btn" type="button" aria-expanded=move || if open() { "true" } else { "false" }
                                    aria-label=move || format!("{} project {name}", if open() { "Collapse" } else { "Expand" })
                                    on:click=move |_| change(!expanded.get_untracked())>
                                    <span class="project-navigation__chevron" class:is-open=open inner_html=chevron_icon.get_value()></span>
                                </button>
                                <a class="project-navigation__name" href=path aria-current=current.then_some("page")
                                    on:keydown=move |event: web_sys::KeyboardEvent| match event.key().as_str() {
                                        "ArrowRight" => { event.prevent_default(); change(true); }
                                        "ArrowLeft" => { event.prevent_default(); change(false); }
                                        _ => {}
                                    }>
                                    <span class="appearance-icon" inner_html=move || if open() { open_icon.get_value() } else { folder_icon.get_value() }></span>
                                    <span>{project.name.clone()}</span>
                                </a>
                                {management::project_menu(project_commands, project.clone())}
                            </div>
                            <div class="project-navigation__sections" hidden=move || !open()>
                                {(!has_sections).then(|| view! { <p class="machine-group__note">"No active sections."</p> })}{sections}
                            </div>
                        </div>
                    })
                }).collect_view();
                if rows.is_empty() {
                    view! { <p class="machine-group__note" role="status">{if needs_you_only && query.is_empty() { "No projects need you." } else if query.is_empty() { "No projects yet" } else { "No matching projects or sections." }}</p> }.into_any()
                } else {
                    rows.into_any()
                }
            }
        })
    }
}
