use super::{
    phone::PhonePage,
    sidebar_rows::{
        agent_counts, agents_nav_item, device_switcher, project_rows, vulpine_brand_crest,
        workspace_folded_meta,
    },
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
    {
        crate::session::watch_device();
        crate::session::watch_updates();
    }
    let directory = RwSignal::new(None::<Result<Directory, String>>);
    provide_context(directory.read_only());
    let lifecycle = Lifecycle::new(directory);
    provide_context(lifecycle);
    let (confirm_agent, agent_confirmation) =
        crate::system::kit::named_confirmation("agent-lifecycle-confirm");
    provide_context(confirm_agent);
    let projects = RwSignal::new(None::<Result<Projects, String>>);
    let remote_projects = RwSignal::new(RemoteProjectsMap::new());
    provide_context(projects.read_only());
    provide_context(remote_projects.read_only());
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
    let lifecycle_err = lifecycle.error;
    Effect::new(move |prev: Option<String>| {
        let current = route_path.get();
        if prev.as_ref().is_some_and(|p| p != &current) {
            lifecycle_err.set(String::new());
        }
        current
    });
    let lifecycle_timer =
        StoredValue::new_local(None::<leptos::leptos_dom::helpers::TimeoutHandle>);
    Effect::new(move |_| {
        let msg = lifecycle_err.get();
        lifecycle_timer.update_value(|slot| {
            if let Some(prev) = slot.take() {
                prev.clear();
            }
            if !msg.is_empty() {
                if let Ok(handle) = set_timeout_with_handle(
                    move || {
                        let _ = lifecycle_err.try_maybe_update(|cur| {
                            if *cur == msg {
                                cur.clear();
                                (true, ())
                            } else {
                                (false, ())
                            }
                        });
                    },
                    std::time::Duration::from_secs(6),
                ) {
                    *slot = Some(handle);
                }
            }
        });
    });
    let initial_device = machine_from_path(&route_path.get_untracked())
        .map_or(DeviceFilter::All, DeviceFilter::Remote);
    let selected_device = RwSignal::new(initial_device);
    provide_context(SelectedDevice(selected_device));
    remote_guide::provide(selected_device, machines.read_only());
    let phone_projects = RwSignal::new(false);
    provide_context(PhoneProjects(phone_projects));

    Effect::new(move |_| {
        let path = route_path.get();
        if let Some(machine_id) = machine_from_path(&path) {
            if selected_device.get_untracked() != DeviceFilter::Remote(machine_id.clone()) {
                selected_device.set(DeviceFilter::Remote(machine_id));
            }
        } else if matches!(selected_device.get_untracked(), DeviceFilter::Remote(_)) {
            selected_device.set(DeviceFilter::ThisDevice);
        }
    });

    let collapsed = RwSignal::new(preference(COLLAPSED).as_deref() == Some("1"));
    let narrow = || {
        window()
            .match_media("(max-width: 767px)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches())
    };
    let narrow_open = RwSignal::new(false);
    let phone = move || router.is_some_and(crate::router::Router::phone);
    let phone_page = Memo::new(move |_| {
        if !phone() {
            return PhonePage::None;
        }
        if router.is_some_and(|router| {
            matches!(router.kind(), Some(crate::router::RouteKind::Settings(_)))
        }) {
            return PhonePage::Tab;
        }
        if phone_projects.get() {
            return PhonePage::List;
        }
        match router.and_then(|router| router.page().and_then(|url| router.kind_of(&url))) {
            Some(crate::router::RouteKind::AgentList) => PhonePage::List,
            Some(crate::router::RouteKind::AgentsBoard(_)) => PhonePage::Tab,
            Some(
                crate::router::RouteKind::Conversation
                | crate::router::RouteKind::Inbox(_)
                | crate::router::RouteKind::Project(..),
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
    let directory_generation = RwSignal::new(0u32);
    let refresh_directory = move || {
        let generation = directory_generation.get_untracked().wrapping_add(1);
        directory_generation.set(generation);
        leptos::task::spawn_local(async move {
            let next = api::read("/api/agents").await;
            if directory_generation.try_get_untracked() == Some(generation) {
                directory.try_set(Some(next));
            }
        });
    };
    provide_context(DirectoryRefresh(Callback::new(move |()| {
        refresh_directory()
    })));
    let fetch_remote_projects = remote_projects::watch(machines.read_only(), remote_projects);
    let projects_reading = RwSignal::new(false);
    let projects_failed = RwSignal::new(false);
    let refresh_local_projects = move || {
        if projects_reading.get_untracked() {
            return;
        }
        projects_reading.set(true);
        leptos::task::spawn_local(async move {
            let next = api::read::<Projects>("/api/projects").await;
            projects_reading.try_set(false);
            projects_failed.try_set(next.is_err());
            projects.try_maybe_update(|current| {
                let next = Some(next);
                if *current == next {
                    return (false, ());
                }
                *current = next;
                (true, ())
            });
        });
    };
    let refresh_projects = crate::connection_ui::UiAction::new(move |()| {
        refresh_local_projects();
        fetch_remote_projects(true);
    });
    let project_commands = Commands::new(refresh_projects);
    provide_context(project_commands);
    let target_remote_machine = Signal::derive(move || match selected_device.get() {
        DeviceFilter::Remote(id) => Some(id),
        DeviceFilter::All | DeviceFilter::ThisDevice => None,
    });
    let can_manage_selected_projects = Signal::derive(move || match selected_device.get() {
        DeviceFilter::Remote(id) => machines.with(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|list| list.machines.iter().find(|m| m.id == id))
                .is_some_and(|m| m.status == "online" && m.agent_access)
        }),
        DeviceFilter::All | DeviceFilter::ThisDevice => true,
    });
    let new_project = move || {
        if !can_manage_selected_projects.get_untracked() {
            return;
        }
        project_commands.open_create(target_remote_machine.get_untracked());
    };
    let summaries_reading = RwSignal::new(false);
    let summaries_failed = RwSignal::new(false);
    let refresh_summaries = move || {
        if summaries_reading.get_untracked() {
            return;
        }
        summaries_reading.set(true);
        leptos::task::spawn_local(async move {
            let result = api::read::<Summaries>("/api/sidebar/summary").await;
            summaries_reading.try_set(false);
            summaries_failed.try_set(result.is_err());
            if let Ok(data) = result {
                summaries.try_maybe_update(|current| {
                    if *current == data.summaries {
                        return (false, ());
                    }
                    *current = data.summaries;
                    (true, ())
                });
            }
        });
    };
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
            let available = next.as_ref().is_some_and(Result::is_ok);
            machines.try_maybe_update(|current| {
                if *current == next {
                    return (false, ());
                }
                *current = next;
                (true, ())
            });
            // Recheck grants before polling a peer, including on window focus.
            if available {
                fetch_remote_projects(false);
            }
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
        refresh_summaries();
        refresh_machines();
    };
    retry();
    crate::connection_ui::poll_with_backoff(
        5000,
        move || (!summaries_reading.get_untracked()).then(|| summaries_failed.get_untracked()),
        refresh_summaries,
    );
    crate::connection_ui::poll_with_backoff(
        10_000,
        move || (!projects_reading.get_untracked()).then(|| projects_failed.get_untracked()),
        refresh_local_projects,
    );
    let projects_changed = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("minarbot:projects-changed"),
        move |_| refresh_projects.run(()),
    );
    on_cleanup(move || projects_changed.remove());
    let machines_changed = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("minarbot:machines-changed"),
        move |_| {
            read_machines(true);
            refresh_directory();
        },
    );
    on_cleanup(move || machines_changed.remove());
    crate::connection_ui::poll_with_backoff(
        5000,
        move || {
            (!machines_reading.get_untracked())
                .then(|| machines.with_untracked(|data| data.as_ref().is_some_and(Result::is_err)))
        },
        refresh_machines,
    );
    let search = RwSignal::new(String::new());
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
    provide_context(pending);
    Effect::new(move |seen: Option<bool>| {
        let has_data = pending.with(Option::is_some);
        if seen.is_some() && has_data {
            refresh_summaries();
            refresh_local_projects();
        }
        has_data
    });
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
    Effect::new(move |previous: Option<String>| {
        let path = route_path.get();
        if previous.as_ref().is_some_and(|previous| previous != &path) {
            narrow_open.set(false);
            phone_projects.set(false);
        }
        path
    });
    let route_path = move || route_path.get();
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
    let settings_link =
        move |section| settings::workspace_url(section, &current_url(), Some(machines.read_only()));
    let automation_link = move |path: &'static str, label: &'static str, icon: String| {
        view! {
            <button type="button" class="sidebar__automation-item" aria-label=label title=label aria-current=move || (route_path() == path).then_some("page")
                on:click=move |_| {
                    narrow_open.set(false);
                    phone_projects.set(false);
                    crate::router::open(path);
                }><span class="appearance-icon" inner_html=icon></span>{if label == "Automation calendar" { "Calendar" } else { label }}</button>
        }
    };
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
    Effect::new(move |_| {
        let _ = (hidden(), route_path());
        request_animation_frame(move || widths.fit());
    });
    let folder_icon = StoredValue::new(icons.folder.clone());
    let open_icon = StoredValue::new(icons.folder_open.clone());
    let section_icon = StoredValue::new(icons.hash.clone());
    let project_rows = project_rows(
        selected_device,
        search,
        online,
        attention,
        pending,
        projects,
        remote_projects,
        machines,
        retry,
        route_path,
        project_commands,
        folder_icon,
        open_icon,
        section_icon,
    );
    let provider_machine =
        move || settings::workspace_target(&current_url(), Some(machines.read_only()));
    let provider_ready = move || {
        if provider_machine().is_some() {
            return false;
        }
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
        if let Some(id) = provider_machine() {
            machines.with(|list| {
                list.as_ref()
                    .and_then(|list| list.as_ref().ok())
                    .and_then(|list| list.machines.iter().find(|machine| machine.id == id))
                    .map_or_else(
                        || "Providers on the paired machine".to_owned(),
                        |machine| format!("Providers on {}", machine.name),
                    )
            })
        } else if provider_ready() {
            "Provider configured".to_owned()
        } else {
            "Provider not configured".to_owned()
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
    let create_agent_target = move || match selected_device.get_untracked() {
        DeviceFilter::Remote(id) => machines.with_untracked(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|list| list.machines.iter().find(|m| m.id == id))
                .map_or(DialogTarget::Create(None), |m| {
                    if m.agent_access {
                        DialogTarget::Machine(m.id.clone(), None)
                    } else {
                        DialogTarget::Create(Some(m.id.clone()))
                    }
                })
        }),
        DeviceFilter::All | DeviceFilter::ThisDevice => DialogTarget::Create(None),
    };
    let directory_ready = move || directory.with(|data| data.as_ref().is_some_and(Result::is_ok));
    let conversation_creation = Signal::derive(move || {
        router.is_some_and(|router| router.kind().is_some_and(|kind| kind.is_conversation()))
            && route_path()
                .strip_prefix("/agents/")
                .and_then(|path| path.split('/').next())
                .is_some_and(|id| {
                    directory.with(|result| {
                        matches!(result, Some(Ok(data)) if data.agents.iter().any(|agent| agent.id == id && !agent.hidden))
                    })
                })
    });
    let plus = icons.plus.clone();
    let message_icon = icons.message.clone();
    let quick_search_icon = icons.quick_search.clone();
    let switcher_icons = icons.clone();
    let switcher_data = switcher::Data {
        directory,
        machines,
        remote_guide: expect_context(),
        projects,
        remote_projects,
        base_path: Signal::derive(current_url),
        new_conversation: conversation_creation,
        new_project: project_commands.create,
        online,
        attention,
    };
    let (update_capsule, update_dialog, is_nightly) = crate::system::updates::workspace();
    let add_machine_href = move || settings_link("/settings/machines");
    let agent_counts = agent_counts(selected_device, directory, summaries, pending, machines);
    view! {
        <div class="app bs-root leptos-workspace" class:is-sidebar-collapsed=hidden class:is-welcome=welcome
            data-phone-page=move || phone_page.get().name()>
            <button type="button" class="sidebar-reveal k-icon-btn icon-btn--bordered" hidden=move || !hidden() || phone() || welcome()
                node_ref=reveal aria-label="Expand sidebar" aria-keyshortcuts="Control+b Meta+b" on:click=move |_| toggle_sidebar()>
                <span class="appearance-icon" inner_html=panel_icon></span>
            </button>
            <button type="button" class="sidebar-backdrop" hidden=move || !viewport.get() || !narrow_open.get()
                tabindex="-1" aria-label="Close workspace navigation" on:click=move |_| close_sidebar()></button>
            <button type="button" class="phone-back icon-btn icon-btn--bordered" aria-label="Back"
                hidden=move || phone_page.get() != PhonePage::Detail
                    || router.is_some_and(|router| matches!(router.kind(), Some(crate::router::RouteKind::Inbox(_))))
                on:click=move |_| if let Some(router) = router {
                    let path = route_path();
                    let parent = if let Some(m) = machine_from_path(&path) {
                        if path.contains("/projects/") {
                            "/".to_owned()
                        } else {
                            format!("/machines/{m}/agents")
                        }
                    } else if path.starts_with("/agents/") {
                        "/agents".to_owned()
                    } else {
                        "/".to_owned()
                    };
                    router.up(&parent);
                }>
                <crate::connection_ui::Icon name="chevron-left" />
            </button>
            <aside class="sidebar bs-root" node_ref=sidebar tabindex="-1" aria-label="Workspace navigation" hidden=hidden>
                <div class="sidebar__titlebar">
                    {vulpine_brand_crest()}
                    {minarbot_title(is_nightly)}
                    <div class="sidebar__controls">
                        {sidebar_rows::history_nav_arrows(router)}
                        <button type="button" class="k-icon-btn" aria-label="Quick switcher (Ctrl/Cmd+K)" title="Quick switcher (Ctrl/Cmd+K)"
                            aria-keyshortcuts="Control+k Meta+k" on:click=move |_| open_switcher()>
                            <span class="appearance-icon" inner_html=quick_search_icon></span>
                        </button>
                        <details class="sidebar-create" node_ref=create_menu>
                            <summary class="k-icon-btn" node_ref=create_trigger aria-label="Create new" title="Create new"><span class="appearance-icon" inner_html=plus></span></summary>
                            <div class="k-pop k-menu">
                                <button type="button" class="k-menu__item" hidden=move || !conversation_creation.get() on:click=move |_| {
                                    if let Some(menu) = create_menu.get_untracked() { menu.set_open(false); }
                                    start_conversation();
                                }><span class="appearance-icon" aria-hidden="true" inner_html=message_icon></span>"New conversation"</button>
                                <button type="button" class="k-menu__item" disabled=move || !directory_ready()
                                    on:click=move |_| open_lifecycle(create_agent_target())><crate::connection_ui::Icon name="plus" />"New agent"</button>
                                <button type="button" class="k-menu__item" disabled=move || !directory_ready()
                                    on:click=move |_| open_lifecycle(DialogTarget::Import)><crate::connection_ui::Icon name="download" />"Import template"</button>
                                <button type="button" class="k-menu__item" disabled=move || !can_manage_selected_projects.get() on:click=move |_| {
                                    if let Some(menu) = create_menu.get_untracked() { menu.set_open(false); }
                                    if let Some(trigger) = create_trigger.get_untracked() { let _ = trigger.focus(); }
                                    new_project();
                                }><crate::connection_ui::Icon name="folder" />"New project"</button>
                                <a class="k-menu__item" href=move || settings_link("/settings/machines")><crate::connection_ui::Icon name="server" />"Add a machine"</a>
                            </div>
                        </details>
                        <button type="button" class="k-icon-btn" aria-label="Collapse sidebar" on:click=move |_| toggle_sidebar()><span class="appearance-icon" inner_html=icons.panel></span></button>
                    </div>
                </div>
                {device_switcher(selected_device, machines, route_path, add_machine_href)}
                <div class="sidebar__tabs"><div class="k-tabs">
                    <div class="sidebar__scroll">
                        {sidebar_rows::vulp_nav_item(selected_device, directory, summaries, pending, lifecycle, route_path, move || {
                            narrow_open.set(false);
                            phone_projects.set(false);
                        })}
                        <details id="workspace-panel-projects" class="sidebar__section" open>
                            <summary class="sidebar__section-head">
                                <span>"Projects"</span>
                                <span class="sidebar__section-actions">
                                    <button type="button" class="k-icon-btn sidebar__section-add"
                                        aria-label="New project" title="New project"
                                        disabled=move || !can_manage_selected_projects.get()
                                        on:click=move |event: web_sys::MouseEvent| {
                                            event.prevent_default();
                                            event.stop_propagation();
                                            new_project();
                                        }>
                                        <crate::connection_ui::Icon name="plus" />
                                    </button>
                                    <span class="sidebar__section-chev" aria-hidden="true"><crate::connection_ui::Icon name="chevron-down" /></span>
                                </span>
                            </summary>
                            <nav class="project-navigation" aria-label="Projects">
                                {project_rows}
                                {project_commands.recovery()}
                                <div hidden=move || {
                                    let p = route_path();
                                    p == "/agents" || p.ends_with("/agents")
                                }>
                                    {crate::system::kit::error(lifecycle.error)}
                                </div>
                            </nav>
                        </details>
                    </div>
                </div></div>
                <nav class="sidebar__automation" aria-label="Workspace" class:is-folded=move || !automation_open.get()>
                    <button type="button" class="sidebar__automation-head" aria-controls="sidebar-automation-links"
                        aria-expanded=move || automation_open.get().to_string()
                        aria-label=move || if automation_open.get() { "Hide workspace" } else { "Show workspace" }
                        on:click=move |_| toggle_automation()>
                        <span class="sidebar__automation-title">"Workspace"</span>
                        <span class="sidebar__automation-head-end">
                            {workspace_folded_meta(automation_open, agent_counts)}
                            <crate::connection_ui::Icon name="chevron-down" />
                        </span>
                    </button>
                    <div class="sidebar__automation-links" id="sidebar-automation-links" hidden=move || !automation_open.get()>
                        {agents_nav_item(selected_device, machines, agent_counts, route_path, move || {
                            narrow_open.set(false);
                            phone_projects.set(false);
                        })}
                        {automation_link("/routines", "Routines", icons.routines)}
                        {automation_link("/workflows", "Workflows", icons.workflows)}
                        {automation_link("/calendar", "Automation calendar", icons.calendar)}
                    </div>
                </nav>
                {update_capsule}
                <div class="sidebar__footer">
                    <div class="sidebar__fade" aria-hidden="true"></div>
                    <a class="provider-status" aria-label=provider_status title=provider_status href=move || settings_link("/settings/providers")><i class:is-on=provider_ready class:is-remote=move || provider_machine().is_some() aria-hidden="true"></i></a>
                    <button type="button" class="k-icon-btn" aria-label="Help" title="Help" on:click=move |_| {
                        if let Some(dialog) = help.get_untracked() { let _ = dialog.show_modal(); }
                    }><span class="appearance-icon" inner_html=icons.book></span></button>
                    <a class="k-icon-btn" aria-label="Pair a machine" title="Pair a machine" href=move || settings_link("/settings/machines")><span class="appearance-icon" inner_html=monitor></span></a>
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
                        ("F6", "Focus message composer"),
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

#[cfg(feature = "workspace")]
fn minarbot_title(is_nightly: impl Fn() -> bool + Send + Sync + Copy + 'static) -> impl IntoView {
    super::minarbots::minarbot_menu(is_nightly)
}

/// The hosted Hub has no other Minarbots to switch to.
#[cfg(not(feature = "workspace"))]
fn minarbot_title(is_nightly: impl Fn() -> bool + Send + Sync + Copy + 'static) -> impl IntoView {
    view! {
        <span class="sidebar__bots-label">"Minarbot"</span>
        <span class="k-badge" hidden=move || !is_nightly()>"NIGHTLY"</span>
    }
}
