use super::*;

pub(super) fn avatar(agent: Option<Agent>, name: &str, channel: bool, size: u8) -> impl IntoView {
    let image = agent
        .as_ref()
        .filter(|agent| agent.avatar_revision > 0 && protocol::id(&agent.id))
        .map(|agent| {
            crate::machine_scope::api(&format!(
                "/api/agents/{}/avatar/image?v={}",
                agent.id, agent.avatar_revision
            ))
        });
    let face = if channel {
        "#".into_any()
    } else {
        crate::mascot::face(agent.as_ref().map_or(name, |agent| agent.name.as_str()))
    };
    view! {
        <span class="avatar bs-avatar" class:is-channel=channel style:width=format!("{size}px") style:height=format!("{size}px") style:font-size=format!("{}px", (size as f32 * 0.42).round()) aria-hidden="true">
            {image.map(|src| view! { <img src=src alt="" /> }.into_any()).unwrap_or(face)}
        </span>
    }
}

pub(super) fn header(
    chat: Chat,
    config: ConversationConfig,
    search_dialog: NodeRef<leptos::html::Dialog>,
    memory_open: RwSignal<bool>,
    summary_open: RwSignal<bool>,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let menu = NodeRef::<leptos::html::Details>::new();
    let trigger = NodeRef::<leptos::html::Summary>::new();
    let title = config.name.clone();
    let project = config
        .thread
        .as_ref()
        .and_then(|thread| thread.project.clone())
        .or_else(|| config.room.as_ref().and_then(|room| room.project.clone()))
        .filter(|id| protocol::id(id));
    let section_settings = config.channel && project.is_none();
    // A project conversation names its project in the pill, as a section
    // does, so it is clear where Back to project leads.
    let project_name = RwSignal::new(None::<String>);
    if let Some(id) = project.clone().filter(|_| {
        config
            .thread
            .as_ref()
            .is_some_and(|thread| thread.project.is_some())
    }) {
        let path = crate::machine_scope::api(&format!("/api/projects/{id}"));
        leptos::task::spawn_local(async move {
            if let Ok(value) = crate::api::read::<Value>(&path).await {
                project_name.try_set(value["name"].as_str().map(str::to_owned));
            }
        });
    }
    let workspace = config.agent.as_ref().is_some_and(|agent| !agent.builtin);
    let builtin = config.agent.as_ref().is_some_and(|agent| agent.builtin);
    let channel = config.channel;
    let embedded = use_context::<EmbeddedStep>().is_some();
    let named = config.thread.is_some() && !embedded;
    let settings = RwSignal::new(false);
    let toggle_details = move || chat.set_details(!chat.details.get_untracked());
    let keys = window_event_listener(leptos::ev::keydown, move |event| {
        if document()
            .query_selector("dialog:modal")
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        if !(event.ctrl_key() || event.meta_key()) {
            return;
        }
        if event.shift_key() && event.key().eq_ignore_ascii_case("b") {
            event.prevent_default();
            toggle_details();
        } else if event.key().eq_ignore_ascii_case("f") {
            event.prevent_default();
            history::begin_find(chat);
        }
    });
    on_cleanup(move || keys.remove());
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let header_actions = (!channel && !embedded)
        .then(|| {
            let lifecycle = lifecycle?;
            let agent = config.agent.as_ref()?;
            let scoped = match &config.machine {
                Some(machine) => lifecycle.on_machine(machine.clone()),
                None => lifecycle,
            };
            Some(crate::agent_profile::row_actions(
                scoped,
                agent.id.clone(),
                agent.name.clone(),
                agent.hidden,
                agent.visibility_revision,
                agent.builtin,
            ))
        })
        .flatten();
    let profile_agent = config.agent.as_ref().map(|agent| agent.id.clone());
    let local = config.machine.is_none();
    let machine = StoredValue::new(config.machine.clone());
    let automations = crate::machine_scope::owned(config.machine.clone());
    let workflow_owner = StoredValue::new(profile_agent.clone().filter(|_| !embedded && !builtin));
    let preload_workflows = move |include_library| {
        workflow_owner.with_value(|owner| {
            if let Some(owner) = owner.as_ref().filter(|_| automations.get_untracked()) {
                crate::app::preload_scoped_workflows();
                if include_library {
                    crate::automation::prefetch_library(machine.get_value().as_deref(), owner);
                }
            }
        });
    };
    let main_chat = config.thread.is_none();
    let direct_main = !channel && !named && !embedded && config.agent.is_some();
    let project_href = project
        .as_ref()
        .map(|id| chat.page(&format!("/projects/{id}")));
    let has_project = project.is_some();
    view! {
        <header class="chat__header">
            <div class="chat__header-center">
            {project_href.map(|href| view! {
                <nav class="chat__breadcrumb" aria-label="Project breadcrumb">
                    <a class="chat__crumb-link" href=href title="Open project overview">
                        <crate::connection_ui::Icon name="folder" />
                        <span>{move || project_name.get().unwrap_or_else(|| "Project".to_owned())}</span>
                    </a>
                    <span class="chat__crumb-sep" aria-hidden="true">"/"</span>
                </nav>
            })}
            <details class="chat__pill-anchor chat-pilot-menu" node_ref=menu on:keydown=move |event| {
                if event.key() == "Escape" && menu.get_untracked().is_some_and(|menu| menu.open()) {
                    event.prevent_default();
                    if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                    if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                }
            }>
                <summary class="chat__pill" node_ref=trigger
                    on:focus=move |_| preload_workflows(false)
                    on:mouseenter=move |_| preload_workflows(false)
                    on:click=move |_| {
                    if menu.get_untracked().is_some_and(|menu| !menu.open()) {
                        preload_workflows(true);
                    }
                }>
                    {avatar(config.agent, &config.name, config.channel, 24)}
                    <span class="chat__pill-name">{
                        let title = title.clone();
                        move || {
                            if has_project {
                                title.clone()
                            } else {
                                project_name.get().map_or_else(|| title.clone(), |project| format!("{project} / {title}"))
                            }
                        }
                    }</span>
                    <span class="appearance-icon chat__pill-chev" inner_html=icons.chevron></span>
                </summary>
                <nav class="k-pop chat-pilot-menu__items" aria-label=format!("Menu {title}")>
                    {project.as_ref().map(|id| view! {
                        <a class="k-menu__item" href=chat.page(&format!("/projects/{id}?projectTab=memory"))>{crate::system::kit::icon(icons.book.clone())}"Project memory"</a>
                    })}
                    {project.map(|id| view! { <a class="k-menu__item" href=chat.page(&format!("/projects/{id}"))><crate::connection_ui::Icon name="arrow-left" />"Back to project"</a> })}
                    {section_settings.then(|| view! {
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                            let _ = web_sys::Event::new("minarbot:section-settings").and_then(|event| window().dispatch_event(&event));
                        }><span class="appearance-icon" inner_html=icons.settings.clone()></span>"Section settings"</button>
                    })}
                    <button type="button" class="k-menu__item" on:click=move |_| {
                        if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                        history::begin_find(chat);
                    }><span class="appearance-icon" inner_html=icons.search.clone()></span>"Find messages"</button>
                    {builtin.then(|| {
                        let target = StoredValue::new(profile_agent.clone().unwrap_or_default());
                        view! {
                            <button type="button" class="k-menu__item" on:click=move |_| {
                                if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                                if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                                if let Some(lifecycle) = lifecycle {
                                    lifecycle.edit(chat.machine(), target.get_value());
                                } else {
                                    chat.guide_connection.set(true);
                                }
                            }><crate::connection_ui::Icon name="plug" />"AI connection"</button>
                        }
                    })}
                    {named.then(|| view! {
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            settings.set(true);
                        }>{crate::system::kit::icon(icons.settings.clone())}"Conversation settings"</button>
                    })}
                    {channel.then(|| view! {
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            memory_open.set(true);
                        }>{crate::system::kit::icon(icons.book.clone())}"Section memory"</button>
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            summary_open.set(true);
                        }>{crate::system::kit::icon(icons.summary.clone())}"History summary"</button>
                    })}
                    {direct_main.then(|| view! {
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            memory_open.set(true);
                        }>{crate::system::kit::icon(icons.book.clone())}"Agent memory"</button>
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            summary_open.set(true);
                        }>{crate::system::kit::icon(icons.summary.clone())}"History summary"</button>
                    })}
                    <button type="button" class="k-menu__item" on:click=move |_| {
                        if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                        if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                        controls::dialog_open(search_dialog);
                    }><crate::connection_ui::Icon name="history" />"Search chat history"</button>
                    {workspace.then(|| view! {
                        <button type="button" class="k-menu__item" on:click=move |_| {
                            if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                            chat.workspace.set(true);
                        }><span class="appearance-icon" inner_html=icons.folder.clone()></span>"Workspace files"</button>
                    })}
                    <button type="button" class="k-menu__item" on:click=move |_| {
                        if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                        toggle_details();
                        if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                    }><span class="appearance-icon" inner_html=icons.panel.clone()></span>
                      {move || if chat.details.get() { "Hide panel" } else { "Show panel" }}</button>
                    {profile_agent.map(|id| {
                        let target = StoredValue::new(id);
                        view! {
                            <div class="k-menu__sep" role="separator"></div>
                            {main_chat.then(|| view! { <button type="button" class="k-menu__item" on:click=move |_| {
                                if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                                if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                                if let Some(lifecycle) = lifecycle { lifecycle.edit(chat.machine(), target.get_value()); }
                            }><crate::connection_ui::Icon name="edit" />"Edit profile"</button> })}
                            <Show when=move || !builtin && automations.get()>
                            <a class="k-menu__item" href=target.with_value(|agent| routines::create(agent))><crate::connection_ui::Icon name="plus" />"New routine"</a>
                            <a class="k-menu__item" href=target.with_value(|agent| routines::manage(agent))><crate::connection_ui::Icon name="schedule" />"Routines"</a>
                            <a class="k-menu__item" href=target.with_value(|agent| routines::workflow_url(agent))><crate::connection_ui::Icon name="workflow" />"Workflows"</a>
                            </Show>
                            {(local && !builtin).then(|| view! {
                            <button type="button" class="k-menu__item" on:click=move |_| {
                                if let Some(menu) = menu.get_untracked() { menu.set_open(false); }
                                if let Some(trigger) = trigger.get_untracked() { let _ = trigger.focus(); }
                                if let Some(lifecycle) = lifecycle { lifecycle.open(crate::agent_profile::DialogTarget::Export(target.get_value())); }
                            }><crate::connection_ui::Icon name="download" />"Export template"</button>
                            })}
                        }
                    })}
                </nav>
            </details>
            </div>
            <div class="chat__header-right">
                {header_actions}
                <button type="button" class="icon-btn icon-btn--bordered" aria-label="Show details"
                    title="Show details (Ctrl/Cmd+Shift+B)" aria-keyshortcuts="Control+Shift+B Meta+Shift+B"
                    hidden=move || chat.details.get() on:click=move |_| chat.set_details(true)>
                    <span class="appearance-icon" inner_html=icons.panel></span>
                </button>
            </div>
        </header>
        {named.then(|| view! {
            <crate::system::kit::Dialog id="memory-conversation-settings" title=crate::system::kit::text("Conversation settings")
                open=Signal::from(settings) on_close=move || settings.set(false)>
                <div class="k-stack">
                    <button type="button" class="k-btn k-btn--secondary k-btn--md" on:click=move |_| { settings.set(false); memory_open.set(true); }>
                        {crate::system::kit::icon(icons.book)}{if has_project { "Conversation memory" } else { "Agent memory" }}
                    </button>
                    <button type="button" class="k-btn k-btn--secondary k-btn--md" on:click=move |_| { settings.set(false); summary_open.set(true); }>
                        {crate::system::kit::icon(icons.summary)}"History summary"
                    </button>
                </div>
            </crate::system::kit::Dialog>
        })}
    }
}
