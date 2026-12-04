use super::{
    phone::PhonePage,
    sidebar_rows::{project_rows, remote_rows},
    *,
};

#[component]
pub(crate) fn WorkspaceShell(
    colors: StoredValue<Vec<appearance::ColorTheme>>,
    icons: Icons,
    #[prop(optional)] header: Option<Children>,
    children: Children,
) -> impl IntoView {
    appearance::initialize(colors);
    let widths = crate::panel_resize::Widths::new();
    provide_context(widths);
    #[cfg(not(feature = "hub"))]
    crate::session::watch_device();
    let directory = RwSignal::new(None::<Result<Directory, String>>);
    provide_context(directory.read_only());
    let lifecycle = Lifecycle::new(directory);
    provide_context(lifecycle);
    let (confirm_agent, agent_confirmation) =
        crate::system::kit::named_confirmation("agent-lifecycle-confirm");
    provide_context(confirm_agent);
    let projects = RwSignal::new(None::<Result<Projects, String>>);
    let summaries = RwSignal::new(Vec::<Summary>::new());
    let machines = RwSignal::new(None::<Result<Machines, String>>);
    provide_context(machines.read_only());
    let router = crate::router::get();
    let route_path = Memo::new(move |_| {
        router.map_or_else(
            || window().location().pathname().unwrap_or_default(),
            crate::router::Router::page_path,
        )
    });
    let tab_for = |path: &str| {
        if path.starts_with("/projects/") || path.starts_with("/rooms/") {
            Some("projects")
        } else if path.starts_with("/agents/") || path.starts_with("/machines/") {
            Some("agents")
        } else {
            None
        }
    };
    let route_tab = route_path.with_untracked(|path| tab_for(path));
    if let Some(tab) = route_tab {
        save_preference(TAB, tab);
    }
    let projects_tab = RwSignal::new(route_tab.map_or_else(
        || preference(TAB).as_deref() == Some("projects"),
        |tab| tab == "projects",
    ));
    let collapsed = RwSignal::new(preference(COLLAPSED).as_deref() == Some("1"));
    let narrow = || {
        window()
            .match_media("(max-width: 767px)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches())
    };
    let narrow_open = RwSignal::new(false);
    // Phones get bottom tabs: the agent list is the page at `/` and every
    // chat is a page of its own. Hosted Hub has no router and keeps the drawer.
    let phone = move || router.is_some_and(crate::router::Router::phone);
    let phone_page = Memo::new(move |_| {
        if !phone() {
            return PhonePage::None;
        }
        // Settings draws over the page it opened from, inside the outlet.
        if router.is_some_and(|router| {
            matches!(router.kind(), Some(crate::router::RouteKind::Settings(_)))
        }) {
            return PhonePage::Tab;
        }
        match router.and_then(|router| router.page().and_then(|url| router.kind_of(&url))) {
            Some(crate::router::RouteKind::AgentList) => PhonePage::List,
            Some(
                crate::router::RouteKind::Conversation
                | crate::router::RouteKind::Inbox(_)
                | crate::router::RouteKind::Remote(..)
                | crate::router::RouteKind::Project(_),
            ) => PhonePage::Detail,
            _ => PhonePage::Tab,
        }
    });
    let sidebar = NodeRef::<leptos::html::Aside>::new();
    let reveal = NodeRef::<leptos::html::Button>::new();
    let close_sidebar = move || {
        narrow_open.set(false);
        request_animation_frame(move || {
            if let Some(button) = reveal.get_untracked() {
                let _ = button.focus();
            }
        });
    };
    // First run is a page of its own, without the sidebar or the tabs.
    let welcome = move || {
        router.is_some_and(|router| {
            router.page().and_then(|url| router.kind_of(&url))
                == Some(crate::router::RouteKind::Setup)
        })
    };
    let is_collapsed = move || {
        if welcome() {
            true
        } else if phone() {
            phone_page.get() != PhonePage::List
        } else if narrow() {
            !narrow_open.get()
        } else {
            collapsed.get()
        }
    };
    let toggle_sidebar = move || {
        if phone() || welcome() {
            return;
        }
        if narrow() {
            if narrow_open.get_untracked() {
                close_sidebar();
            } else {
                narrow_open.set(true);
                request_animation_frame(move || {
                    if let Some(sidebar) = sidebar.get_untracked() {
                        let _ = sidebar.focus();
                    }
                });
            }
        } else {
            collapsed.update(|value| *value = !*value);
            save_preference(COLLAPSED, if collapsed.get_untracked() { "1" } else { "0" });
        }
    };
    let choose_tab = move |projects| {
        projects_tab.set(projects);
        save_preference(TAB, if projects { "projects" } else { "agents" });
    };
    let refresh_directory = move || {
        leptos::task::spawn_local(async move {
            directory.try_set(Some(api::read("/api/agents").await));
        });
    };
    provide_context(DirectoryRefresh(Callback::new(move |()| {
        refresh_directory()
    })));
    let refresh_projects = crate::connection_ui::UiAction::new(move |()| {
        leptos::task::spawn_local(async move {
            projects.try_set(Some(api::read("/api/projects").await));
        });
    });
    let project_commands = Commands::new(refresh_projects);
    provide_context(project_commands);
    let new_project = move || project_commands.create.set(true);
    let machines_reading = RwSignal::new(false);
    let machines_generation = RwSignal::new(0u32);
    let read_machines = move |force: bool| {
        if !force && machines_reading.get_untracked() {
            return;
        }
        let generation = machines_generation.get_untracked().wrapping_add(1);
        machines_generation.set(generation);
        machines_reading.set(true);
        leptos::task::spawn_local(async move {
            let next = Some(api::read("/api/machines").await);
            if machines_generation.try_get_untracked() != Some(generation) {
                return;
            }
            machines_reading.try_set(false);
            machines.try_maybe_update(|current| {
                if *current == next {
                    return (false, ());
                }
                *current = next;
                (true, ())
            });
        });
    };
    let refresh_machines = move || read_machines(false);
    provide_context(RefreshMachines(Callback::new(move |()| {
        read_machines(true)
    })));
    let retry = move || {
        directory.set(None);
        projects.set(None);
        refresh_directory();
        refresh_projects.run(());
        leptos::task::spawn_local(async move {
            if let Ok(data) = api::read::<Summaries>("/api/sidebar/summary").await {
                summaries.try_set(data.summaries);
            }
        });
        refresh_machines();
    };
    retry();
    crate::connection_ui::poll_with_backoff(
        5000,
        move || {
            (!machines_reading.get_untracked())
                .then(|| machines.with_untracked(|data| data.as_ref().is_some_and(Result::is_err)))
        },
        refresh_machines,
    );
    let agent_search = RwSignal::new(String::new());
    let project_search = RwSignal::new(String::new());
    let search = move || {
        if projects_tab.get() {
            project_search
        } else {
            agent_search
        }
    };
    let online = RwSignal::new(false);
    let attention = RwSignal::new(false);
    let viewport = RwSignal::new(narrow());
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        viewport.set(narrow());
        widths.fit();
    });
    on_cleanup(move || resize.remove());
    let switcher = RwSignal::new(false);
    let switcher_requested = RwSignal::new(false);
    let open_switcher = move || {
        switcher.set(true);
        switcher_requested.set(true);
    };
    let help = NodeRef::<leptos::html::Dialog>::new();
    let pending = attention::subscribe();
    let keys = window_event_listener(leptos::ev::keydown, move |event| {
        let key = event.key();
        if key == "Escape"
            && narrow_open.get_untracked()
            && document()
                .query_selector("dialog:modal")
                .ok()
                .flatten()
                .is_none()
        {
            close_sidebar();
            event.prevent_default();
            return;
        }
        if !(event.ctrl_key() || event.meta_key())
            || document()
                .query_selector("dialog:modal")
                .ok()
                .flatten()
                .is_some()
        {
            return;
        }
        match key.as_str() {
            "b" => toggle_sidebar(),
            "1" => choose_tab(false),
            "2" => choose_tab(true),
            "k" => open_switcher(),
            "," if !event.shift_key() => {
                if let Ok(Some(link)) = document().query_selector(".sidebar-settings") {
                    if let Ok(link) = link.dyn_into::<web_sys::HtmlElement>() {
                        link.click();
                    }
                }
            }
            _ => return,
        }
        event.prevent_default();
    });
    on_cleanup(move || keys.remove());
    #[cfg(feature = "workspace")]
    let project_conversation = use_context::<crate::conversation::ProjectConversation>();
    // A project's conversation keeps the sidebar on Projects, where it was
    // opened from.
    #[cfg(feature = "workspace")]
    if let Some(crate::conversation::ProjectConversation(active)) = project_conversation {
        Effect::new(move |_| {
            if active.get() && !projects_tab.get_untracked() {
                projects_tab.set(true);
            }
        });
    }
    Effect::new(move |previous: Option<String>| {
        let path = route_path.get();
        if previous.as_ref().is_some_and(|previous| previous != &path) {
            narrow_open.set(false);
            if let Some(tab) = tab_for(&path) {
                projects_tab.set(tab == "projects");
                save_preference(TAB, tab);
            }
        }
        path
    });
    let route_path = move || route_path.get();
    // Settings links return to the page under Settings.
    let current_url = move || match router {
        Some(router) => router.with_url(|url| {
            if matches!(
                crate::router::RouteKind::parse(url),
                Some(crate::router::RouteKind::Settings(_))
            ) {
                crate::router::settings_return(url)
            } else {
                url.clone()
            }
        }),
        None => crate::router::current(),
    };
    let settings_link = move |section| settings::section_url(section, &current_url());
    let automation_link = move |path: &'static str, label: &'static str, icon: String| {
        view! {
            <button type="button" class="k-icon-btn" aria-label=label title=label aria-current=move || (route_path() == path).then_some("page")
                on:click=move |_| {
                    narrow_open.set(false);
                    crate::router::open(path);
                }><span class="appearance-icon" inner_html=icon></span></button>
        }
    };
    let filters = NodeRef::<leptos::html::Div>::new();
    let filters_trigger = NodeRef::<leptos::html::Button>::new();
    // The footer's automation links fold behind one toggle, so a narrow
    // sidebar keeps every footer control in view.
    let automation_open = RwSignal::new(preference(AUTOMATION).as_deref() != Some("0"));
    let toggle_automation = move || {
        automation_open.update(|open| *open = !*open);
        save_preference(
            AUTOMATION,
            if automation_open.get_untracked() {
                "1"
            } else {
                "0"
            },
        );
    };
    provide_context(icons.clone());
    let panel_icon = icons.panel.clone();
    let hidden = move || {
        let _ = viewport.get();
        is_collapsed()
    };
    // A shown or hidden sidebar, or a route without the details panel,
    // changes the room each pane may take.
    Effect::new(move |_| {
        let _ = (hidden(), route_path());
        request_animation_frame(move || widths.fit());
    });
    let agent_rows = move || {
        let Some(result) = directory.get() else {
            return view! { <p class="machine-group__note" role="status">"Loading agents…"</p> }
                .into_any();
        };
        let Ok(directory) = result else {
            return view! { <p class="machine-group__note" role="alert">"Agents could not be loaded."</p><button class="k-btn k-btn--sm" on:click=move |_| retry()>"Retry"</button> }.into_any();
        };
        let query = agent_search.get().trim().to_lowercase();
        let summaries = summaries.get();
        let has_local_agents = !directory.agents.is_empty();
        let pending = pending.get();
        let items = directory.agents.into_iter().chain(directory.guide).filter_map(|agent| {
            let path = format!("/agents/{}", agent.id);
            let current = {
                let base = route_path();
                let local = base == path || base.strip_prefix(&path).is_some_and(|suffix| suffix.starts_with('/'));
                #[cfg(feature = "workspace")]
                let local = local && !project_conversation.is_some_and(|active| active.0.get());
                local
            };
            let summary = summaries.iter().find(|row| row.agent == agent.id);
            let mut detail = summary.filter(|row| !row.preview.is_empty()).map(|row| plain_preview(&row.preview)).unwrap_or_else(|| agent.role.clone());
            if agent.hidden && !current || !format!("{} {}", agent.name, detail).to_lowercase().contains(&query) {
                return None;
            }
            let mut destinations = std::collections::HashSet::new();
            let inputs = pending.iter().flatten().filter(|input| input.agent == agent.id).collect::<Vec<_>>();
            let first = inputs.first().map(|input| (*input).clone());
            let active = pending.as_ref().map_or_else(|| summary.map_or(0, |row| row.needs_you as usize),
                |_| inputs.iter().filter(|input| destinations.insert(input.conversation())).count());
            if attention.get() && active == 0 { return None; }
            if agent.hidden { detail = "Hidden".into(); }
            let working = summary.is_some_and(|row| row.status == "running");
            let queued = summary.is_some_and(|row| row.status == "queued");
            let status = if active > 0 { "Needs you" } else if working { "Working" } else if queued { "Queued" } else { "Idle" };
            let dot = if active > 0 || agent.provider_available == Some(false) { "is-attention" } else if working { "is-working" } else { "is-idle" };
            let time = summary.filter(|_| active == 0).and_then(|row| row.time.as_deref());
            let avatar = (agent.avatar_revision > 0).then(|| format!("/api/agents/{}/avatar/image?v={}", agent.id, agent.avatar_revision));
            let initial = agent.name.chars().next().map(|initial| initial.to_uppercase().to_string());
            let actions = agent_profile::row_actions(lifecycle, agent.clone());
            let href = first.as_ref().map_or_else(|| path, attention::Notice::href);
            let badge = if active == 1 { "Needs you".into() } else { format!("Needs you in {active} conversations") };
            Some(view! {
                <div class="sidebar-agent" on:contextmenu=move |event| { event.prevent_default(); open_agent_actions(event.current_target()); }
                    on:keydown=move |event| {
                        if event.key() == "ContextMenu" || event.shift_key() && event.key() == "F10" {
                            event.prevent_default(); open_agent_actions(event.current_target());
                        }
                    }>
                <a class="bot-row" class:is-selected=current href=href aria-current=current.then_some("page") on:click=move |event| {
                    if let Some(input) = &first {
                        if event.button() == 0 && !event.ctrl_key() && !event.meta_key() && !event.shift_key() && !event.alt_key() {
                            event.prevent_default();
                            input.open();
                        }
                    }
                }>
                    <span class="bot-row__avatar" aria-hidden="true"><span class="avatar bs-avatar">
                        {if let Some(src) = avatar { view! { <img src=src alt="" /> }.into_any() } else { initial.into_any() }}
                    </span><span class=format!("status-dot {dot}")></span></span>
                    <span class="sr-only">{status}{(agent.provider_available == Some(false)).then_some(" - Provider account unavailable")}</span>
                    <span class="bot-row__text"><span class="bot-row__name">{agent.name}</span><span class="bot-row__preview">{detail}</span></span>
                    {time.map(|time| view! { <time class="bot-row__time" datetime=time.to_owned()>{relative_time(time)}</time> })}
                    {(active > 0).then(|| view! { <span class="needs-you-badge"><span class="k-badge is-warn" title=badge.clone()><span aria-hidden="true">{active}</span><span class="sr-only">{badge.clone()}</span></span></span> })}
                </a>{actions}
                </div>
            })
        }).collect_view();
        if items.is_empty() && has_local_agents {
            view! { <p class="machine-group__note" role="status">{if attention.get() && query.is_empty() { "No agents need you." } else if query.is_empty() && !online.get() { "No agents yet." } else { "No matching agents." }}</p> }.into_any()
        } else {
            items.into_any()
        }
    };
    let hidden_agents =
        agent_profile::hidden_agents(lifecycle, directory.read_only(), agent_search);
    let chevron_icon = StoredValue::new(icons.chevron.clone());
    let remote_rows = remote_rows(
        agent_search,
        online,
        attention,
        machines,
        route_path,
        lifecycle,
        chevron_icon,
    );
    let folder_icon = StoredValue::new(icons.folder.clone());
    let open_icon = StoredValue::new(icons.folder_open.clone());
    let section_icon = StoredValue::new(icons.hash.clone());
    let project_rows = project_rows(
        project_search,
        projects,
        retry,
        route_path,
        project_commands,
        chevron_icon,
        folder_icon,
        open_icon,
        section_icon,
    );
    let local_agent_count = move || {
        directory.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .map_or(0, |directory| {
                    directory
                        .agents
                        .iter()
                        .chain(directory.guide.iter())
                        .filter(|agent| !agent.hidden)
                        .count()
                })
        })
    };
    let agent_count = move || {
        local_agent_count()
            + machines.with(|value| {
                value
                    .as_ref()
                    .and_then(|value| value.as_ref().ok())
                    .map_or(0, |machines| {
                        machines
                            .machines
                            .iter()
                            .map(|machine| machine.agents.len())
                            .sum::<usize>()
                    })
            })
    };
    let project_count = move || {
        projects.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .map_or(0, |items| {
                    items.projects.iter().filter(|item| !item.archived).count()
                })
        })
    };
    let provider_ready = move || {
        directory.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .is_some_and(|directory| {
                    directory.configured
                        || directory.guide.as_ref().is_some_and(|agent| agent.runnable)
                })
        })
    };
    let provider_status = move || {
        if provider_ready() {
            "Provider configured"
        } else {
            "Provider not configured"
        }
    };
    let monitor = icons.monitor.clone();
    let create_menu = NodeRef::<leptos::html::Details>::new();
    let create_trigger = NodeRef::<leptos::html::Summary>::new();
    let open_lifecycle = move |target| {
        if let Some(menu) = create_menu.get_untracked() {
            menu.set_open(false);
        }
        if let Some(trigger) = create_trigger.get_untracked() {
            let _ = trigger.focus();
        }
        lifecycle.open(target);
    };
    let directory_ready = move || directory.with(|data| data.as_ref().is_some_and(Result::is_ok));
    let conversation_creation = Signal::derive(move || {
        router.is_some_and(|router| router.kind().is_some_and(|kind| kind.is_conversation())) && route_path().strip_prefix("/agents/").and_then(|path| path.split('/').next())
            .is_some_and(|id| directory.with(|result| matches!(result, Some(Ok(data)) if data.agents.iter().any(|agent| agent.id == id && !agent.hidden))))
    });
    let plus = icons.plus.clone();
    let tabs = [("Agents", "agents", false), ("Projects", "projects", true)]
        .into_iter()
        .map(|(label, id, project)| {
            let selected = move || projects_tab.get() == project;
            view! {
                <button type="button" role="tab" class="k-tabs__tab"
                    id=format!("workspace-tab-{id}") aria-controls=format!("workspace-panel-{id}")
                    tabindex=move || if selected() { 0 } else { -1 }
                    aria-selected=move || if selected() { "true" } else { "false" }
                    data-state=move || if selected() { "active" } else { "inactive" }
                    on:click=move |_| choose_tab(project)>{label}
                    <span class="k-tabs__count">{move || if project { project_count() } else { agent_count() }}</span>
                </button>
            }
        })
        .collect_view();
    let switcher_icons = icons.clone();
    let switcher_data = switcher::Data {
        directory,
        machines,
        projects,
        base_path: Signal::derive(current_url),
        new_conversation: conversation_creation,
        new_project: project_commands.create,
        online,
        attention,
    };
    let (update_capsule, update_dialog) = crate::system::updates::workspace();
    view! {
        <div class="app bs-root leptos-workspace" class:is-sidebar-collapsed=hidden class:is-welcome=welcome
            data-phone-page=move || phone_page.get().name()>
            <button type="button" class="sidebar-reveal k-icon-btn icon-btn--bordered" hidden=move || !hidden() || phone() || welcome()
                node_ref=reveal aria-label="Expand sidebar" aria-keyshortcuts="Control+b Meta+b" on:click=move |_| toggle_sidebar()>
                <span class="appearance-icon" inner_html=panel_icon></span>
            </button>
            <button type="button" class="sidebar-backdrop" hidden=move || !viewport.get() || !narrow_open.get()
                tabindex="-1" aria-label="Close workspace navigation" on:click=move |_| close_sidebar()></button>
            <button type="button" class="phone-back icon-btn icon-btn--bordered" aria-label="Back to agents"
                // The inbox has its own way up, to its chat.
                hidden=move || phone_page.get() != PhonePage::Detail
                    || router.is_some_and(|router| matches!(router.kind(), Some(crate::router::RouteKind::Inbox(_))))
                on:click=move |_| if let Some(router) = router { router.up("/"); }>
                <crate::connection_ui::Icon name="chevron-left" />
            </button>
            <aside class="sidebar bs-root" node_ref=sidebar tabindex="-1" aria-label="Workspace navigation" hidden=hidden>
                <div class="sidebar__titlebar">
                    <span class="sidebar__bots-label">"Minarbot"</span>
                    <div class="sidebar__controls">
                        <details class="sidebar-create" node_ref=create_menu>
                            <summary class="k-icon-btn" node_ref=create_trigger aria-label="Create new" title="Create new"><span class="appearance-icon" inner_html=plus></span></summary>
                            <div class="k-pop k-menu">
                                <button type="button" class="k-menu__item" hidden=move || !conversation_creation.get() on:click=move |_| {
                                    if let Some(menu) = create_menu.get_untracked() { menu.set_open(false); }
                                    start_conversation();
                                }>"New conversation"</button>
                                <button type="button" class="k-menu__item" disabled=move || !directory_ready()
                                    on:click=move |_| open_lifecycle(DialogTarget::Create(None))><crate::connection_ui::Icon name="plus" />"New agent"</button>
                                <button type="button" class="k-menu__item" disabled=move || !directory_ready()
                                    on:click=move |_| open_lifecycle(DialogTarget::Import)><crate::connection_ui::Icon name="download" />"Import template"</button>
                                <button type="button" class="k-menu__item" on:click=move |_| {
                                    if let Some(menu) = create_menu.get_untracked() { menu.set_open(false); }
                                    if let Some(trigger) = create_trigger.get_untracked() { let _ = trigger.focus(); }
                                    new_project();
                                }><crate::connection_ui::Icon name="folder" />"New project"</button>
                                <a class="k-menu__item" href=move || settings_link("/settings/machines")>"Add a machine"</a>
                            </div>
                        </details>
                        <button type="button" class="k-icon-btn" aria-label="Collapse sidebar" on:click=move |_| toggle_sidebar()><span class="appearance-icon" inner_html=icons.panel></span></button>
                    </div>
                </div>
                <div class="sidebar__tabs"><div class="k-tabs">
                    <div class="k-tabs__list" role="tablist" aria-label="Sidebar"
                        on:keydown=move |event| settings::move_focus(&event, "[role=tablist]", true)>{tabs}</div>
                    <div class="sidebar__search">
                        <span class="appearance-icon" inner_html=icons.search></span>
                        <input class="k-input" type="search"
                            aria-label=move || if projects_tab.get() { "Search projects" } else { "Search agents" }
                            placeholder=move || if projects_tab.get() { "Search projects" } else { "Search agents" }
                            prop:value=move || search().get()
                            on:input=move |event| search().set(event_target_value(&event)) />
                        <button type="button" class="k-icon-btn" aria-label="Filter sidebar" popovertarget="workspace-filters" node_ref=filters_trigger
                            aria-pressed=move || if online.get() || attention.get() { "true" } else { "false" }
                            hidden=move || projects_tab.get()
                            on:click=move |event| {
                                event.prevent_default();
                                if let (Some(trigger), Some(menu)) = (filters_trigger.get_untracked(), filters.get_untracked()) {
                                    crate::connection_ui::toggle_popover(&menu, &trigger);
                                }
                            }><span class="appearance-icon" inner_html=icons.filter></span></button>
                    </div>
                    // Outside the search field, so its input styles and focus ring stay off the menu.
                    <div id="workspace-filters" popover="auto" class="k-pop k-menu sidebar-filters" node_ref=filters>
                        <label class="k-menu__item"><input type="checkbox" prop:checked=online on:change=move |event| online.set(event_target_checked(&event)) />"Only online"</label>
                        <label class="k-menu__item"><input type="checkbox" prop:checked=attention on:change=move |event| attention.set(event_target_checked(&event)) />"Needs you"</label>
                    </div>
                    <div class="sidebar__scroll">
                        <div id="workspace-panel-agents" role="tabpanel" aria-labelledby="workspace-tab-agents" hidden=projects_tab>
                            <nav class="machine-groups" aria-label="Machines">
                                <details class="machine-group" open>
                                    <summary class="machine-group__header">
                                        <span class="machine-group__chevron" inner_html=chevron_icon.get_value()></span>
                                        <span class="appearance-icon" inner_html=monitor.clone()></span><span class="machine-group__name">"This device"</span>
                                        <span class="machine-group__count" aria-label=move || format!("{} agents", local_agent_count())>{local_agent_count}</span>
                                    </summary>
                                    <div class="machine-group__content"><nav class="bot-list" aria-label="Choose agent">{agent_rows}
                                        <Show when=move || agent_search.with(String::is_empty) && !attention.get() && directory.with(|data| matches!(data, Some(Ok(data)) if data.agents.is_empty()))>
                                            <button type="button" class="bot-list__empty" on:click=move |_| lifecycle.open(DialogTarget::Create(None))>
                                                <span class="bot-list__empty-plus"><crate::connection_ui::Icon name="plus" /></span>
                                                <span><span class="bot-row__name">"New agent"</span></span>
                                            </button>
                                        </Show>
                                    </nav></div>
                                </details>
                                {remote_rows}
                                {crate::system::kit::error(lifecycle.error)}
                                <a class="bot-list__empty" href=move || settings_link("/settings/machines") hidden=move || attention.get() || machines.with(|value|
                                    !matches!(value, Some(Ok(machines)) if machines.machines.is_empty()))>
                                    <span class="appearance-icon" inner_html=monitor.clone()></span><span><span class="bot-row__name">"Pair a machine"</span></span>
                                </a>
                                {hidden_agents}
                            </nav>
                        </div>
                        <div id="workspace-panel-projects" role="tabpanel" aria-labelledby="workspace-tab-projects" hidden=move || !projects_tab.get()>
                            <nav class="project-navigation" aria-label="Projects">
                                {project_rows}
                                <button type="button" class="project-navigation__new" on:click=move |_| new_project()>
                                    <crate::connection_ui::Icon name="plus" /><span>"New project"</span>
                                </button>
                                <Show when=move || projects_tab.get()>{move || management::archived_projects(project_commands)}</Show>
                                {project_commands.recovery()}
                            </nav>
                        </div>
                    </div>
                </div></div>
                {update_capsule}
                <div class="sidebar__footer">
                    <div class="sidebar__fade" aria-hidden="true"></div>
                    <a class="provider-status" aria-label=provider_status title=provider_status href=move || settings_link("/settings/providers")><i class:is-on=provider_ready aria-hidden="true"></i></a>
                    <nav class="sidebar__automation" aria-label="Automation" class:is-folded=move || !automation_open.get()>
                        <div class="sidebar__automation-links" id="sidebar-automation-links" hidden=move || !automation_open.get()>
                            {automation_link("/routines", "Routines", icons.routines)}
                            {automation_link("/workflows", "Workflows", icons.workflows)}
                            {automation_link("/calendar", "Automation calendar", icons.calendar)}
                        </div>
                        <button type="button" class="k-icon-btn sidebar__automation-toggle" aria-controls="sidebar-automation-links"
                            aria-expanded=move || automation_open.get().to_string()
                            aria-label=move || if automation_open.get() { "Hide automation" } else { "Show automation" }
                            title=move || if automation_open.get() { "Hide automation" } else { "Show automation" }
                            on:click=move |_| toggle_automation()>
                            <crate::connection_ui::Icon name="chevron-left" />
                        </button>
                    </nav>
                    <button type="button" class="k-icon-btn" aria-label="Quick switcher (Ctrl/Cmd+K)" title="Quick switcher (Ctrl/Cmd+K)"
                        aria-keyshortcuts="Control+k Meta+k" on:click=move |_| open_switcher()>
                        <span class="appearance-icon" inner_html=icons.quick_search.clone()></span>
                    </button>
                    <button type="button" class="k-icon-btn" aria-label="Help" title="Help" on:click=move |_| {
                        if let Some(dialog) = help.get_untracked() { let _ = dialog.show_modal(); }
                    }><span class="appearance-icon" inner_html=icons.book></span></button>
                    <a class="k-icon-btn sidebar-settings" aria-label="Settings" title="Settings" href=move || settings_link("/settings/general")><span class="appearance-icon" inner_html=icons.settings></span></a>
                </div>
                <Show when=move || !viewport.get() && !phone()>
                    {crate::panel_resize::handle(crate::panel_resize::Pane::Sidebar)}
                </Show>
            </aside>
            {update_dialog}
            {
                #[cfg(not(feature = "hub"))]
                {switcher::mount(switcher_requested, switcher, switcher_data, switcher_icons)}
                #[cfg(feature = "hub")]
                {switcher::render(switcher, switcher_data, switcher_icons)}
            }
            <dialog class="k-dialog k-dialog--lg workspace-dialog" node_ref=help aria-labelledby="workspace-help-title" closedby="any">
                <div class="k-dialog__head"><h2 class="k-dialog__title" id="workspace-help-title">"Keyboard shortcuts"</h2>
                    <form method="dialog"><button type="submit" class="k-icon-btn k-dialog__close" aria-label="Close" autofocus><span class="appearance-icon" inner_html=icons.close></span></button></form>
                </div>
                <div class="k-dialog__body legacy"><div class="k-page bs-root help-page"><section class="k-section">
                    <div class="k-section__head"><h2 class="k-section__title">"Workspace"</h2></div>
                    <div class="k-card">
                    {[("Ctrl/Cmd + Shift + O", "New conversation"), ("Ctrl/Cmd + K", "Quick switcher"),
                        ("Ctrl/Cmd + F", "Find in conversation"), ("Ctrl/Cmd + ,", "Settings"),
                        ("Ctrl/Cmd + B", "Toggle sidebar"), ("Ctrl/Cmd + Shift + B", "Toggle conversation panel"),
                        ("Ctrl/Cmd + 1", "Agents"), ("Ctrl/Cmd + 2", "Projects"), ("F6", "Focus message composer"),
                        ("Enter", "Send or queue message"), ("Shift + Enter", "New line"), ("Esc", "Close search or dialog")]
                        .into_iter().map(|(key, action)| view! {
                            <div class="k-row"><div class="k-row__main"><span class="k-row__text"><span class="k-row__title">{action}</span></span></div>
                                <span class="k-row__trailing"><kbd>{key}</kbd></span></div>
                        }).collect_view()}
                </div></section></div></div>
            </dialog>
            {
                #[cfg(not(feature = "hub"))]
                {agent_profile::mount(lifecycle)}
            }
            {agent_confirmation}
            {project_commands.dialogs(Signal::derive(move || projects.with(|data| data.as_ref().and_then(|result| result.as_ref().ok()).map_or_else(String::new, |data| data.root.clone()))))}
            <div class="leptos-workspace__outlet" inert=move || viewport.get() && narrow_open.get()>
                {header.map(|header| view! { <header class="leptos-workspace__header">{header()}</header> })}
                <Show when=move || phone() && router.is_some_and(|router| router.page().and_then(|url| router.kind_of(&url)) == Some(crate::router::RouteKind::Automation))>
                    <nav class="phone-segments" aria-label="Automations">
                        {[("/routines", "Routines"), ("/workflows", "Workflows"), ("/calendar", "Calendar")].into_iter().map(|(path, label)| view! {
                            <a class="phone-segments__item" href=path aria-current=move || (route_path() == path).then_some("page")>{label}</a>
                        }).collect_view()}
                    </nav>
                </Show>
                {children()}
            </div>
            <Show when=move || !welcome() && matches!(phone_page.get(), PhonePage::List | PhonePage::Tab)>
                {phone_tabs()}
            </Show>
        </div>
    }
}
