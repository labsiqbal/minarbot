use super::*;
use crate::machine_scope::page_on;

/// Crisp 28x28 rounded Vulpine Fox Crest emblem for the sidebar titlebar.
pub(super) fn vulpine_brand_crest() -> impl IntoView {
    view! {
        <span class="sidebar__brand" aria-hidden="true">
            <svg class="sidebar__brand-crest" width="28" height="28" viewBox="0 0 64 64" aria-hidden="true">
                <rect x="1.5" y="1.5" width="61" height="61" rx="15" fill="#161311" stroke="#3B2B23" stroke-width="1.5" />
                <path d="M13.7 35C19 33.6 24.9 35.3 28.2 39.2L32 50.7L35.8 39.2C39.1 35.3 45 33.6 50.3 35C46.7 42.6 39.7 48.2 32 50.7C24.3 48.2 17.3 42.6 13.7 35Z" fill="#FFF3EA" />
                <path d="M32 23C28 23 22.9 17.1 16.5 12.6C14.2 20.5 13.4 27.7 13.9 33.1C19.6 30.6 25.6 31.6 29.1 36L32 46.7L34.9 36C38.4 31.6 44.4 30.6 50.1 33.1C50.6 27.7 49.8 20.5 47.5 12.6C41.1 17.1 36 23 32 23Z" fill="#F27438" />
                <path d="M18.4 17.8C17.6 22.2 17.4 26 17.9 29C20.4 28 22.9 27.9 25.3 28.5C23.2 24.3 20.7 20.5 18.4 17.8ZM45.6 17.8C46.4 22.2 46.6 26 46.1 29C43.6 28 41.1 27.9 38.7 28.5C40.8 24.3 43.3 20.5 45.6 17.8ZM29.8 47.4L32 50.8L34.2 47.4L32 46.2Z" fill="#161311" />
                <path class="mascot-anim--blink" d="M19.6 33.3C22.4 32.9 25.6 34.1 27.5 36.5C24.6 36.6 21.8 35.5 19.6 33.3ZM44.4 33.3C41.6 32.9 38.4 34.1 36.5 36.5C39.4 36.6 42.2 35.5 44.4 33.3Z" fill="#FFFFFF" />
            </svg>
        </span>
    }
}

/// Frameless device context strip below the sidebar titlebar (quiet indicator when unpaired, inline filter chips when paired).
pub(super) fn device_switcher(
    selected_device: RwSignal<DeviceFilter>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    route_path: impl Fn() -> String + Copy + Send + Sync + 'static,
    add_machine_href: impl Fn() -> String + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let select_device = move |next: DeviceFilter| {
        let path = route_path();
        let current = machine_from_path(&path);
        // Never leave the composer pointing at a different machine from
        // the one the owner just selected.
        let nav_target = match &next {
            DeviceFilter::Remote(id) if current.as_ref() != Some(id) => {
                Some(format!("/machines/{id}/agents"))
            }
            DeviceFilter::All | DeviceFilter::ThisDevice if current.is_some() => {
                Some("/agents".to_owned())
            }
            _ => None,
        };
        selected_device.set(next);
        if let Some(target) = nav_target {
            crate::router::open(&target);
        }
    };
    view! {
        <div class="sidebar__devices" role="group" aria-label="Devices">
            {move || {
                let paired = machines.with(|res| {
                    res.as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(|m| m.machines.clone())
                        .unwrap_or_default()
                });
                if paired.is_empty() {
                    view! {
                        <div class="sidebar__devices-single">
                            <span class="device-pill is-active" aria-current="true">
                                <span class="device-pill__dot is-online" aria-hidden="true"></span>
                                <span class="device-pill__label">"This device"</span>
                            </span>
                            <a class="device-pill device-pill--add" href=add_machine_href title="Pair another machine">
                                <crate::connection_ui::Icon name="plus" />
                                <span>"Machine"</span>
                            </a>
                        </div>
                    }.into_any()
                } else {
                    let all_active = move || selected_device.get() == DeviceFilter::All;
                    let local_active = move || selected_device.get() == DeviceFilter::ThisDevice;
                    view! {
                        <div class="sidebar__devices-bar">
                            <button type="button" class="device-pill" class:is-active=all_active
                                aria-pressed=move || all_active().to_string()
                                on:click=move |_| select_device(DeviceFilter::All)>
                                <span class="device-pill__label">"All"</span>
                            </button>
                            <button type="button" class="device-pill" class:is-active=local_active
                                aria-pressed=move || local_active().to_string()
                                on:click=move |_| select_device(DeviceFilter::ThisDevice)>
                                <span class="device-pill__dot is-online" aria-hidden="true"></span>
                                <span class="device-pill__label">"This device"</span>
                            </button>
                            {paired.into_iter().map(|machine| {
                                let id = machine.id.clone();
                                let active_id = id.clone();
                                let aria_id = id.clone();
                                let click_id = id;
                                let is_online = machine.status == "online";
                                let status_text = machine_status(&machine.status);
                                let title = format!("{} · {status_text}", machine.name);
                                let name = machine.name;
                                let active = move || {
                                    selected_device.with(|d| matches!(d, DeviceFilter::Remote(m) if m == &active_id))
                                };
                                let aria_pressed = move || {
                                    selected_device
                                        .with(|d| matches!(d, DeviceFilter::Remote(m) if m == &aria_id))
                                        .to_string()
                                };
                                view! {
                                    <button type="button" class="device-pill" class:is-active=active
                                        title=title
                                        aria-pressed=aria_pressed
                                        on:click=move |_| select_device(DeviceFilter::Remote(click_id.clone()))>
                                        <span class=if is_online { "device-pill__dot is-online" } else { "device-pill__dot is-offline" } aria-hidden="true"></span>
                                        <span class="device-pill__label">{name}</span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }
            }}
        </div>
    }
}

/// Device-scoped `(active, total, needs_you)` counts for the Agents row and folded Workspace header.
pub(super) fn agent_counts(
    selected_device: RwSignal<DeviceFilter>,
    directory: RwSignal<Option<Result<Directory, String>>>,
    summaries: RwSignal<Vec<Summary>>,
    pending: ReadSignal<Option<Vec<attention::Notice>>>,
    machines: RwSignal<Option<Result<Machines, String>>>,
) -> Memo<(usize, usize, usize)> {
    Memo::new(move |_| {
        let filter = selected_device.get();
        let paired = machines.with(|m| {
            m.as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|list| list.machines.clone())
                .unwrap_or_default()
        });
        let local_counts = || {
            let agents = directory.with(|d| {
                d.as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map(|dir| dir.agents.clone())
                    .unwrap_or_default()
            });
            let sum = summaries.get();
            let notices = pending.get();
            let mut active = 0usize;
            let mut runnable = 0usize;
            let mut needs_you = 0usize;
            for agent in agents.iter().filter(|a| !a.hidden && !a.builtin) {
                if agent.runnable {
                    runnable += 1;
                }
                let row = sum.iter().find(|s| s.agent == agent.id);
                if row.is_some_and(|s| matches!(s.status.as_str(), "running" | "queued")) {
                    active += 1;
                }
                let agent_needs = notices.as_ref().map_or_else(
                    || row.is_some_and(|s| s.needs_you > 0),
                    |list| list.iter().any(|n| n.agent == agent.id),
                );
                if agent_needs {
                    needs_you += 1;
                }
            }
            let total = if runnable > 0 {
                runnable
            } else {
                agents.iter().filter(|a| !a.hidden && !a.builtin).count()
            };
            (active, total, needs_you)
        };
        match filter {
            DeviceFilter::Remote(id) => {
                let total = paired.iter().find(|m| m.id == id).map_or(0, |m| {
                    let visible = m.agents.iter().filter(|a| !a.hidden).count();
                    if visible > 0 {
                        visible
                    } else {
                        m.agent_count.unwrap_or(0)
                    }
                });
                (0usize, total, 0usize)
            }
            DeviceFilter::ThisDevice => local_counts(),
            DeviceFilter::All => {
                let (active, mut total, needs_you) = local_counts();
                for m in &paired {
                    let visible = m.agents.iter().filter(|a| !a.hidden).count();
                    total += if visible > 0 {
                        visible
                    } else {
                        m.agent_count.unwrap_or(0)
                    };
                }
                (active, total, needs_you)
            }
        }
    })
}

/// Compact live indicator shown before the chevron when the bottom `Workspace` group is folded.
pub(super) fn workspace_folded_meta(
    automation_open: RwSignal<bool>,
    counts: Memo<(usize, usize, usize)>,
) -> impl IntoView {
    move || {
        if automation_open.get() {
            return None;
        }
        let (active, _, needs_you) = counts.get();
        (active > 0 || needs_you > 0).then(|| {
            view! {
                <span class="sidebar__automation-folded-meta">
                    {(active > 0).then(|| view! {
                        <span class="sidebar__agents-nav-count is-active">{format!("{active} active")}</span>
                    })}
                    {(needs_you > 0).then(|| view! {
                        <span class="k-badge is-warn sidebar__agents-nav-alert">"Needs you"</span>
                    })}
                </span>
            }
        })
    }
}

/// Pin the selected machine's Chief of Staff above Projects.
pub(super) fn vulp_nav_item(
    selected_device: RwSignal<DeviceFilter>,
    directory: RwSignal<Option<Result<Directory, String>>>,
    summaries: RwSignal<Vec<Summary>>,
    pending: ReadSignal<Option<Vec<attention::Notice>>>,
    lifecycle: crate::agent_profile::Lifecycle,
    route_path: impl Fn() -> String + Copy + Send + Sync + 'static,
    on_navigate: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let remote = expect_context::<remote_guide::RemoteGuide>();
    move || {
        let (machine, guide) = match selected_device.get() {
            // Reserve the row while fetching the profile so New project
            // cannot move under the pointer when the Chief of Staff arrives.
            DeviceFilter::Remote(id) if remote.loading(&id) => {
                return Some(
                    view! {
                        <div class="sidebar__vulp" aria-hidden="true">
                            <div class="sidebar__vulp-row"></div>
                        </div>
                    }
                    .into_any(),
                );
            }
            DeviceFilter::Remote(id) => (Some(id.clone()), remote.on(&id)?),
            _ => (
                None,
                directory.with(|res| res.as_ref()?.as_ref().ok()?.guide.clone())?,
            ),
        };
        if guide.hidden {
            return None;
        }
        let id = guide.id.clone();
        let id_selected = id.clone();
        let href = crate::machine_scope::agent_on(machine.as_deref(), &id, &guide.name);
        let name = guide.name.clone();
        let role = if guide.role.trim().is_empty() {
            "Chief of Staff".to_owned()
        } else {
            guide.role.clone()
        };
        let avatar_view = if guide.avatar_revision > 0 {
            let src = crate::machine_scope::api_on(
                machine.as_deref(),
                &format!("/api/agents/{id}/avatar/image?v={}", guide.avatar_revision),
            );
            view! { <img class="sidebar__vulp-img" src=src alt="" /> }.into_any()
        } else {
            crate::mascot::face(&name)
        };
        let local = machine.is_none();
        let is_vulp_selected = move |selected_path: &str| {
            let path = route_path();
            if local {
                crate::workspace_route::is_vulp_path(&path)
            } else {
                path == selected_path
                    || path
                        .strip_prefix(selected_path)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
        };
        let row_path = href.clone();
        let link_path = href.clone();
        let status_dot = move || {
            if !local {
                return None;
            }
            let sum = summaries.get();
            let row = sum.iter().find(|s| s.agent == id_selected);
            let running = row.is_some_and(|s| matches!(s.status.as_str(), "running" | "queued"));
            let needs_you = pending.get().map_or_else(
                || row.is_some_and(|s| s.needs_you > 0),
                |list| list.iter().any(|n| n.agent == id_selected),
            );
            if needs_you {
                Some("is-warn")
            } else if running {
                Some("is-active")
            } else {
                None
            }
        };
        let actions = local.then(|| {
            crate::agent_profile::row_actions(
                lifecycle,
                id,
                name.clone(),
                guide.hidden,
                guide.visibility_revision,
                true,
            )
        });
        Some(view! {
            <div class="sidebar__vulp">
                <div class="sidebar__vulp-row" class:is-selected=move || is_vulp_selected(&row_path)>
                    <a class="sidebar__vulp-link"
                        href=href
                        aria-current=move || is_vulp_selected(&link_path).then_some("page")
                        on:click=move |_| on_navigate()>
                        <span class="sidebar__vulp-avatar" aria-hidden="true">{avatar_view}</span>
                        <span class="sidebar__vulp-inline">
                            <span class="sidebar__vulp-name">{name}</span>
                            <span class="sidebar__vulp-sep" aria-hidden="true">"·"</span>
                            <span class="sidebar__vulp-role">{role}</span>
                        </span>
                        {move || status_dot().map(|cls| view! {
                            <span class=format!("sidebar__vulp-dot {cls}") aria-hidden="true"></span>
                        })}
                    </a>
                    {actions}
                </div>
            </div>
        }.into_any())
    }
}

/// Back/Forward history navigation arrows for the sidebar topbar.
pub(super) fn history_nav_arrows(router: Option<crate::router::Router>) -> impl IntoView {
    view! {
        <button type="button" class="k-icon-btn sidebar-nav-arrow"
            aria-label="Back" title="Back"
            disabled=move || !router.is_some_and(crate::router::Router::can_go_back)
            on:click=move |_| { if let Some(r) = router { r.go_back(); } }>
            <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></svg>
        </button>
        <button type="button" class="k-icon-btn sidebar-nav-arrow"
            aria-label="Forward" title="Forward"
            disabled=move || !router.is_some_and(crate::router::Router::can_go_forward)
            on:click=move |_| { if let Some(r) = router { r.go_forward(); } }>
            <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></svg>
        </button>
    }
}

/// `Agents` navigation row placed first inside the bottom `Workspace` section.
pub(super) fn agents_nav_item(
    selected_device: RwSignal<DeviceFilter>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    counts: Memo<(usize, usize, usize)>,
    route_path: impl Fn() -> String + Copy + Send + Sync + 'static,
    on_navigate: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let href = move || match selected_device.get() {
        DeviceFilter::Remote(id)
            if machines.with(|m| {
                m.as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .is_some_and(|list| list.machines.iter().any(|row| row.id == id))
            }) =>
        {
            format!("/machines/{id}/agents")
        }
        _ => "/agents".to_owned(),
    };
    let is_selected = move || {
        let path = route_path();
        path == "/agents" || (path.starts_with("/machines/") && path.ends_with("/agents"))
    };
    view! {
        <a class="sidebar__agents-nav" class:is-selected=is_selected
            href=href
            aria-current=move || is_selected().then_some("page")
            on:click=move |_| on_navigate()>
            <span class="sidebar__agents-nav-icon" aria-hidden="true">
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                    <rect x="3" y="3" width="7" height="7" rx="1.5" />
                    <rect x="14" y="3" width="7" height="7" rx="1.5" />
                    <rect x="3" y="14" width="7" height="7" rx="1.5" />
                    <rect x="14" y="14" width="7" height="7" rx="1.5" />
                </svg>
            </span>
            <span class="sidebar__agents-nav-label">"Agents"</span>
            <span class="sidebar__agents-nav-meta">
                {move || {
                    let (active, total, needs_you) = counts.get();
                    view! {
                        <span class="sidebar__agents-nav-count" class:is-active=(active > 0)>
                            {if active > 0 { format!("{active} active") } else { total.to_string() }}
                        </span>
                        {(needs_you > 0).then(|| view! {
                            <span class="k-badge is-warn sidebar__agents-nav-alert">"Needs you"</span>
                        })}
                    }
                }}
            </span>
        </a>
    }
}

struct ScopedProjectRow {
    machine_id: Option<String>,
    machine_name: Option<String>,
    project: Project,
}

#[allow(clippy::too_many_arguments)]
fn render_project_item(
    entry: ScopedProjectRow,
    query: &str,
    needs_you_only: bool,
    notices: Option<&Vec<attention::Notice>>,
    route_path: impl Fn() -> String + Copy + Send + 'static,
    project_commands: Commands,
    folder_icon: StoredValue<String>,
    open_icon: StoredValue<String>,
    section_icon: StoredValue<String>,
) -> Option<AnyView> {
    let ScopedProjectRow {
        machine_id,
        machine_name,
        project,
    } = entry;
    let scope = machine_id.as_deref();
    let live = needs_you::live(scope, notices);
    let channel_needs_you =
        |section: &crate::projects::Section| needs_you::section_waits(section, live);
    let thread_needs_you = |thread: &crate::projects::Thread| needs_you::thread_waits(thread, live);
    let waiting = needs_you::count(&project, live);
    let device_haystack = machine_name.as_deref().unwrap_or_default();
    let name_matches = format!("{} {} {device_haystack}", project.name, project.description)
        .to_lowercase()
        .contains(query);
    let matching = |section: &&crate::projects::Section| {
        !section.archived
            && (name_matches || section.name.to_lowercase().contains(query))
            && (!needs_you_only || channel_needs_you(section))
    };
    let matching_thread = |thread: &&crate::projects::Thread| {
        !thread.archived
            && (name_matches || thread.name.to_lowercase().contains(query))
            && (!needs_you_only || thread_needs_you(thread))
    };
    let has_sections = project.sections.iter().any(|section| matching(&section));
    let has_threads = project
        .threads
        .iter()
        .any(|thread| matching_thread(&thread));
    let has_thread_attention = project.threads.iter().any(&thread_needs_you);
    if needs_you_only && !has_sections && !has_thread_attention {
        return None;
    }
    if !name_matches && !has_sections && !has_threads {
        return None;
    }
    let sections = project
        .sections
        .iter()
        .filter(matching)
        .map(|section| {
            let path = page_on(scope, &format!("/rooms/{}", section.id));
            let current = route_path() == path;
            let unread = section.activity > section.read_position;
            let waits = channel_needs_you(section);
            view! {
                <div class="project-navigation__section" class:is-selected=current>
                    <a class="project-navigation__room" class:is-selected=current href=path aria-current=current.then_some("page")
                        aria-label=format!("# {} in {}{}{}", section.name, project.name, if waits { " - Needs you" } else { "" }, if unread { " - Unread" } else { "" })>
                        <span class="appearance-icon" inner_html=section_icon.get_value()></span>
                        <span>{section.name.clone()}</span>
                        {waits.then(needs_you::mark)}
                        {(unread && !waits).then(|| view! { <span class="project-navigation__unread" role="img" aria-label="Unread"></span> })}
                    </a>
                    {management::section_menu_on(project_commands, machine_id.clone(), project.clone(), section.clone())}
                </div>
            }
        })
        .collect_view();
    let threads = project
        .threads
        .iter()
        .filter(matching_thread)
        .map(|thread| {
            let path = page_on(
                scope,
                &format!("/agents/{}/conversations/{}", thread.agent, thread.id),
            );
            let current = route_path() == path;
            let waits = thread_needs_you(thread);
            let title = if thread.name.trim().is_empty() {
                "Project conversation".to_owned()
            } else {
                thread.name.clone()
            };
            let label = format!(
                "{title} in {}{}",
                project.name,
                if waits { " - Needs you" } else { "" }
            );
            view! {
                <div class="project-navigation__section" class:is-selected=current>
                    <a class="project-navigation__room" class:is-selected=current href=path aria-current=current.then_some("page")
                        aria-label=label>
                        <span class="appearance-icon" aria-hidden="true">
                            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
                            </svg>
                        </span>
                        <span>{title}</span>
                        {waits.then(needs_you::mark)}
                    </a>
                </div>
            }
        })
        .collect_view();
    let path = page_on(scope, &format!("/projects/{}", project.id));
    let current = route_path() == path;
    let storage_id = match &machine_id {
        Some(m) => format!("minarbot:sidebar-project:{m}:{}", project.id),
        None => format!("minarbot:sidebar-project:{}", project.id),
    };
    let key = StoredValue::new(storage_id);
    let expanded =
        RwSignal::new(key.with_value(|key| preference(key).as_deref() != Some("closed")));
    let searching = !query.is_empty();
    let open = move || searching || expanded.get();
    let change = move |show| {
        expanded.set(show);
        key.with_value(|key| save_preference(key, if show { "open" } else { "closed" }));
    };
    // The number alone says little when read aloud.
    let label = (waiting > 0).then(|| {
        let device = machine_name.as_deref().map(|name| format!(", on {name}"));
        let device = device.unwrap_or_default();
        format!("{}{device}, {}", project.name, needs_you::phrase(waiting))
    });
    Some(
        view! {
            <div class="project-navigation__project">
                <div class="project-navigation__header" class:is-selected=current>
                    <button type="button" class="project-navigation__name" aria-label=label
                        aria-expanded=move || if open() { "true" } else { "false" }
                        on:click=move |_| change(!expanded.get_untracked())
                        on:keydown=move |event: web_sys::KeyboardEvent| match event.key().as_str() {
                            "ArrowRight" => { event.prevent_default(); change(true); }
                            "ArrowLeft" => { event.prevent_default(); change(false); }
                            _ => {}
                        }>
                        <span class="appearance-icon" inner_html=move || if open() { open_icon.get_value() } else { folder_icon.get_value() }></span>
                        <span>{project.name.clone()}</span>
                        {machine_name.map(|device| view! {
                            <span class="project-navigation__device" title=format!("On {device}")>{device.clone()}</span>
                        })}
                        {(waiting > 0).then(|| view! {
                            <span class="k-badge is-warn project-navigation__needs-you" title=needs_you::phrase(waiting)>{waiting}</span>
                        })}
                    </button>
                    {management::project_menu_on(project_commands, machine_id, project)}
                </div>
                <div class="project-navigation__sections" hidden=move || !open()>
                    {(!has_sections && !has_threads).then(|| view! { <p class="machine-group__note">"No active sections."</p> })}
                    {sections}
                    {threads}
                </div>
            </div>
        }
        .into_any(),
    )
}

/// Device-scoped Projects list with sections, filtered by device, search, and Needs you.
#[allow(clippy::too_many_arguments)]
pub(super) fn project_rows(
    selected_device: RwSignal<DeviceFilter>,
    project_search: RwSignal<String>,
    online_only: RwSignal<bool>,
    attention: RwSignal<bool>,
    pending: ReadSignal<Option<Vec<attention::Notice>>>,
    projects: RwSignal<Option<Result<Projects, String>>>,
    remote_projects: RwSignal<RemoteProjectsMap>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    retry: impl Fn() + Copy + Send + 'static,
    route_path: impl Fn() -> String + Copy + Send + 'static,
    project_commands: Commands,
    folder_icon: StoredValue<String>,
    open_icon: StoredValue<String>,
    section_icon: StoredValue<String>,
) -> impl Fn() -> AnyView + Send + 'static {
    move || {
        let filter = selected_device.get();
        let query = project_search.get().trim().to_lowercase();
        let needs_you_only = attention.get();
        let only_online = online_only.get();
        let notices = pending.get();
        let paired = machines.with(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|m| m.machines.clone())
                .unwrap_or_default()
        });

        if let DeviceFilter::Remote(ref machine_id) = filter {
            let Some(machine) = paired.iter().find(|m| &m.id == machine_id) else {
                return view! {
                    <p class="machine-group__note" role="status">"Paired machine not found."</p>
                }
                .into_any();
            };
            if machine.status != "online" {
                let status = machine_status(&machine.status).to_lowercase();
                return view! {
                    <p class="machine-group__note" role="status">
                        {format!("{} is {status}. Connect it to open its projects and rooms.", machine.name)}
                    </p>
                }
                .into_any();
            }
            if !machine.agent_access {
                let machine_id = machine_id.clone();
                let router = crate::router::get();
                let href = move || {
                    let from = router
                        .and_then(crate::router::Router::page)
                        .unwrap_or_else(crate::router::current);
                    crate::machine_scope::access_settings_from(&machine_id, &from)
                };
                return view! {
                    <a class="machine-group__note machine-group__access" href=href>
                        {format!("View access on {}", machine.name)}
                    </a>
                }
                .into_any();
            }
            return remote_projects.with(|map| match map.get(machine_id) {
                None => view! { <p class="machine-group__note" role="status">"Loading projects…"</p> }.into_any(),
                Some(Err(_)) => view! {
                    <p class="machine-group__note" role="alert">"Projects could not be loaded."</p>
                    <button type="button" class="k-btn k-btn--sm" on:click=move |_| retry()>"Retry"</button>
                }.into_any(),
                Some(Ok(data)) => {
                    let rows: Vec<_> = data
                        .projects
                        .iter()
                        .filter(|p| !p.archived)
                        .filter_map(|p| {
                            render_project_item(
                                ScopedProjectRow {
                                    machine_id: Some(machine_id.clone()),
                                    machine_name: None,
                                    project: p.clone(),
                                },
                                &query,
                                needs_you_only,
                                notices.as_ref(),
                                route_path,
                                project_commands,
                                folder_icon,
                                open_icon,
                                section_icon,
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        let msg = if needs_you_only && query.is_empty() {
                            format!("No projects on {} need you.", machine.name)
                        } else if query.is_empty() {
                            format!("No projects on {} yet.", machine.name)
                        } else {
                            "No matching projects or sections.".to_owned()
                        };
                        view! { <p class="machine-group__note" role="status">{msg}</p> }.into_any()
                    } else {
                        rows.collect_view().into_any()
                    }
                }
            });
        }

        // `ThisDevice` or `All`
        projects.with(|local| match local {
            None => view! { <p class="machine-group__note" role="status">"Loading projects…"</p> }.into_any(),
            Some(Err(_)) => view! {
                <p class="machine-group__note" role="alert">"Projects could not be loaded."</p>
                <button type="button" class="k-btn k-btn--sm" on:click=move |_| retry()>"Retry"</button>
            }.into_any(),
            Some(Ok(local_data)) => {
                let mut entries = Vec::new();
                for project in local_data.projects.iter().filter(|p| !p.archived) {
                    entries.push(ScopedProjectRow {
                        machine_id: None,
                        machine_name: None,
                        project: project.clone(),
                    });
                }
                if filter == DeviceFilter::All && !paired.is_empty() {
                    remote_projects.with(|map| {
                        for machine in paired.iter().filter(|m| {
                            m.agent_access && (m.status == "online" || !only_online)
                        }) {
                            if machine.status != "online" {
                                continue;
                            }
                            if let Some(Ok(data)) = map.get(&machine.id) {
                                for project in data.projects.iter().filter(|p| !p.archived) {
                                    entries.push(ScopedProjectRow {
                                        machine_id: Some(machine.id.clone()),
                                        machine_name: Some(machine.name.clone()),
                                        project: project.clone(),
                                    });
                                }
                            }
                        }
                    });
                }
                let rows: Vec<_> = entries
                    .into_iter()
                    .filter_map(|entry| {
                        render_project_item(
                            entry,
                            &query,
                            needs_you_only,
                            notices.as_ref(),
                            route_path,
                            project_commands,
                            folder_icon,
                            open_icon,
                            section_icon,
                        )
                    })
                    .collect();
                if rows.is_empty() {
                    view! {
                        <p class="machine-group__note" role="status">
                            {if needs_you_only && query.is_empty() {
                                "No projects need you."
                            } else if query.is_empty() {
                                "No projects yet"
                            } else {
                                "No matching projects or sections."
                            }}
                        </p>
                    }.into_any()
                } else {
                    rows.collect_view().into_any()
                }
            }
        })
    }
}
