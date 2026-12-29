mod computer;
mod computer_request;
mod delegations;
mod run;
mod swarm;
mod swarm_api;
mod swarm_data;
mod swarm_fallback;
mod swarm_feed;
mod swarm_files;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod swarm_gif;
mod swarm_gif_canvas;
mod swarm_graph;
mod swarm_graph_layout;
mod swarm_hive;
mod swarm_network;
mod swarm_overview;
mod swarm_overview_preview;
mod swarm_rich_text;
mod swarm_workers;
mod vulp_monitor;
mod vulp_tasks;

use super::*;

pub(super) use computer::{computer_panel, computer_panel_modal, ComputerStatus, ComputerWait};
pub(super) use computer_request::computer_request;
pub use rich_blocks::form_reply;
pub(super) use rich_blocks::{component_data, ComponentReply};

fn rich_reply(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let html = Memo::new(move |_| row.with(|turn| turn.html.clone()));
    let apps = Memo::new(move |_| row.with(|turn| turn.apps.clone()));
    let components = Memo::new(move |_| row.with(|turn| turn.components.clone()));
    view! {
        <For each=move || html.get().into_iter().take(4) key=|reply| reply.id.clone()
            children=move |reply| frames::rich_frame(chat, reply, false) />
        <For each=move || apps.get().into_iter().take(4) key=|reply| reply.id.clone()
            children=move |reply| frames::rich_frame(chat, reply, true) />
        {move || components.get().into_iter().map(|value| cards::component(chat, value)).collect_view()}
    }
}

pub fn exchanges(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    delegations::exchanges(chat, row)
}

pub(super) fn right_panel_impl(chat: Chat) -> impl IntoView {
    let browser_tabs = browser_panel::BrowserTabs::new(chat);
    provide_context(browser_tabs);
    let computer_popup = computer_popup::ComputerPopup::new();
    provide_context(computer_popup);
    let context = RwSignal::new(None::<Result<files::Context, String>>);
    let files_page = RwSignal::new(None::<Result<Vec<files::PanelFile>, String>>);
    let git = RwSignal::new(None::<Result<changes::Status, String>>);
    let agents_directory = RwSignal::new(None::<Result<swarm_data::AgentDirectory, String>>);
    let swarm_list = RwSignal::new(None::<Result<swarm_api::SwarmListResponse, String>>);
    let selected_swarm_id = RwSignal::new(None::<String>);
    let swarm_refresh = RwSignal::new(0_u32);
    let refresh = RwSignal::new(0_u32);
    let swarm_opened = RwSignal::new(chat.tab.get_untracked() == "swarm");
    let swarm_wide = RwSignal::new(false);

    let swarm_listener = window_event_listener(
        leptos::ev::Custom::<web_sys::CustomEvent>::new("minarbot:open-swarm"),
        move |event| {
            let detail = event.detail();
            let id = detail.as_string().or_else(|| {
                js_sys::Reflect::get(&detail, &"swarmId".into())
                    .ok()
                    .and_then(|v| v.as_string())
            });
            if let Some(id) = id.filter(|s| !s.trim().is_empty()) {
                selected_swarm_id.set(Some(id));
            }
            swarm_opened.set(true);
            swarm_refresh.update(|n| *n = n.wrapping_add(1));
            chat.select_tab("swarm");
            chat.set_details(true);
        },
    );
    on_cleanup(move || swarm_listener.remove());
    Effect::new(move |_| {
        if chat.tab.get() == "swarm" {
            swarm_opened.set(true);
        }
    });

    files::watch(
        move || {
            if chat.details.get() {
                format!("{}/swarms", chat.base())
            } else {
                String::new()
            }
        },
        swarm_refresh,
        swarm_list,
    );

    let swarm_meta = Memo::new(move |_| {
        let turns = swarm::merged_turns(chat);
        let snap = chat.config.with_value(|config| {
            swarm_data::SwarmSnapshot::build(&turns, config.agent.as_ref(), &config.name, &[])
        });
        let backend = swarm_list.with(|value| {
            value
                .as_ref()
                .and_then(|res| res.as_ref().ok())
                .map(|list| {
                    let has = !list.swarms.is_empty();
                    let active: usize = list.swarms.iter().map(|s| s.active_count).sum();
                    let workers: usize = list.swarms.iter().map(|s| s.worker_count).sum();
                    let badge = if active > 0 {
                        Some((active, "is-info"))
                    } else if workers > 0 {
                        Some((workers, "is-neutral"))
                    } else if has {
                        Some((list.swarms.len(), "is-neutral"))
                    } else {
                        None
                    };
                    (has, badge)
                })
                .unwrap_or((false, None))
        });
        let has_swarm = snap.has_swarm || backend.0;
        let badge = match (backend.1, snap.tab_badge()) {
            (Some((n, "is-info")), _) => Some((n, "is-info")),
            (_, Some((n, "is-warn"))) => Some((n, "is-warn")),
            (Some(b), _) => Some(b),
            (None, b) => b,
        };
        (has_swarm, badge)
    });

    let section_computer_member = RwSignal::new(chat.config.with_value(|config| {
        config
            .channel
            .then(|| config.members.first().map(|member| member.id.clone()))
            .flatten()
    }));
    let owned = crate::machine_scope::owned(chat.machine());
    let computer = Memo::new(move |_| {
        chat.result
            .with(|result| result.as_ref().and_then(|target| target.agent.clone()))
            .or_else(|| {
                context.with(|value| {
                    value
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .and_then(|value| value.computer.clone())
                })
            })
            .or_else(|| section_computer_member.get())
            .filter(|id| protocol::id(id) && owned.get())
    });
    let status = RwSignal::new(None::<Result<ComputerStatus, String>>);
    files::watch(
        move || {
            if chat.details.get() {
                format!("{}/panel", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        context,
    );
    files::watch(
        move || {
            if chat.details.get() {
                format!("{}/panel/files", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        files_page,
    );
    files::watch(
        move || {
            if chat.details.get()
                && context.with(|value| {
                    value
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .is_some_and(|context| context.workspace.is_some())
                })
            {
                format!("{}/panel/git", chat.base())
            } else {
                String::new()
            }
        },
        refresh,
        git,
    );
    files::watch(
        move || match computer.get().filter(|_| chat.details.get()) {
            Some(agent) => chat.api(&format!("/api/agents/{agent}/computer")),
            None => String::new(),
        },
        refresh,
        status,
    );
    let available = move || {
        status.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .is_some_and(|status| status.available)
        })
    };
    let current_tab = Memo::new(move |_| {
        let tab = chat.result.with(|target| {
            target
                .as_ref()
                .map_or_else(|| chat.tab.get(), results::ResultTarget::tab)
        });
        // Only the owner's machines show their Computers and Tasks.
        if owned.get() || !matches!(tab, "computer" | "monitor" | "tasks") {
            tab
        } else {
            "chats"
        }
    });
    files::watch(
        move || {
            if chat.details.get() && current_tab.get() == "swarm" {
                chat.api("/api/agents")
            } else {
                String::new()
            }
        },
        refresh,
        agents_directory,
    );
    let browser_mounted = RwSignal::new(false);
    let browser_active = Memo::new(move |_| {
        chat.details.get()
            && (current_tab.get() == "browser"
                || (current_tab.get() == "preview"
                    && chat.result.with(|target| {
                        target
                            .as_ref()
                            .is_some_and(|t| t.view == results::Kind::Url)
                    })))
    });
    Effect::new(move |_| {
        if browser_active.get() {
            browser_mounted.set(true);
        }
    });
    let remembered_file = RwSignal::new(None::<files::Preview>);
    Effect::new(move |_| {
        if let Some(target) = chat
            .result
            .get()
            .filter(|target| target.view == results::Kind::File)
        {
            remembered_file.set(Some(files::Preview {
                path: target.path,
                name: target.name,
                transcribe: false,
            }));
        }
    });
    let selected_tab = move || match current_tab.get() {
        "preview" | "diff" => "files",
        tab => tab,
    };
    let icons = use_context::<Icons>().unwrap_or_default();
    let channel = chat.config.with_value(|c| c.channel);
    let (agent, thread) = chat
        .config
        .with_value(|config| (config.agent.clone(), config.thread.clone()));
    let is_vulp = agent.as_ref().is_some_and(|agent| agent.builtin);
    let tasks = is_vulp.then(|| vulp_tasks::Tasks::new(chat, owned));
    let tabs = [
        (
            "chats",
            if channel { "Members" } else { "Chats" },
            if channel { icons.members } else { icons.chats },
        ),
        ("tasks", "Tasks", vulp_tasks::TASKS_ICON.to_owned()),
        ("swarm", "Swarm", swarm_data::SWARM_ICON.to_owned()),
        ("files", "Files", icons.files),
        ("browser", "Browser", icons.globe.clone()),
        if is_vulp {
            ("monitor", "Monitor", vulp_monitor::MONITOR_ICON.to_owned())
        } else {
            ("computer", "Computer", icons.computer)
        },
        ("run", "Run", icons.inspect.clone()),
    ];
    let thread_settings = NodeRef::<leptos::html::Dialog>::new();
    let settings_label = if thread.is_some() {
        "Conversation settings"
    } else {
        "Edit profile"
    };
    let thread_open = thread.is_some();
    let lifecycle = use_context::<crate::agent_profile::Lifecycle>();
    let profile = Callback::new({
        let id = agent.as_ref().map(|agent| agent.id.clone());
        move |()| {
            if let (Some(lifecycle), Some(id)) = (lifecycle, &id) {
                lifecycle.edit(chat.machine(), id.clone());
            }
        }
    });
    let settings_icon = icons.settings;
    let drawer = NodeRef::<leptos::html::Dialog>::new();
    let narrow = RwSignal::new(details_overlay());
    let embedded = use_context::<EmbeddedStep>().is_some();
    // A workflow step's panel sits inside the step, not beside the chat.
    let widths = use_context::<crate::panel_resize::Widths>().filter(|_| !embedded);
    let router = crate::router::get();
    let restore_pane = RwSignal::new(false);
    let dialog_open = move || {
        lifecycle.is_some_and(crate::agent_profile::Lifecycle::dialog_open)
            || router.is_some_and(|router| {
                matches!(router.kind(), Some(crate::router::RouteKind::Settings(_)))
            })
    };
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        let overlay = details_overlay();
        // A side pane must never capture focus from Settings or an agent profile
        // when switching between a drawer and a desktop panel.
        if overlay != narrow.get_untracked() && ((embedded && overlay) || untrack(dialog_open)) {
            if !embedded && chat.details.get_untracked() {
                restore_pane.set(true);
            }
            chat.details.set(false);
        }
        narrow.set(overlay);
    });
    on_cleanup(move || resize.remove());
    // Even a non-modal dialog opened later can consume the first Escape.
    Effect::new(move |_| {
        if restore_pane.get() && !dialog_open() {
            if narrow.get() && !chat.details.get() {
                return;
            }
            restore_pane.set(false);
            if !narrow.get() {
                chat.details.set(true);
            }
        }
    });
    Effect::new(move |previous: Option<bool>| {
        let overlay = narrow.get();
        let open = chat.details.get() && (!overlay || !dialog_open());
        if let Some(drawer) = drawer.get() {
            if drawer.open()
                && (!open || previous.is_some_and(|was_overlay| was_overlay != overlay))
            {
                drawer.close();
            }
            if open && !drawer.open() {
                if !overlay
                    || drawer
                        .query_selector(".secure-entry-dialog:modal")
                        .is_ok_and(|modal| modal.is_some())
                {
                    drawer.set_open(true);
                } else {
                    let connected = drawer.is_connected();
                    let show = move || {
                        if chat.details.try_get_untracked() != Some(true)
                            || untrack(dialog_open)
                            || !drawer.is_connected()
                            || drawer.open()
                            || drawer.show_modal().is_err()
                        {
                            return;
                        }
                        if let Ok(Some(tab)) =
                            drawer.query_selector("[role=tab][aria-selected=true]")
                        {
                            if let Ok(tab) = tab.dyn_into::<web_sys::HtmlElement>() {
                                let _ = tab.focus();
                            }
                        }
                    };
                    if connected {
                        show();
                    } else {
                        request_animation_frame(show);
                    }
                }
            }
        }
        if let Some(widths) = widths {
            request_animation_frame(move || widths.fit());
        }
        overlay
    });
    view! {
        <div class="right-panel-backdrop conversation-panel-backdrop" aria-hidden="true"></div>
        <dialog class="conversation-panel-shell" class:is-overlay=narrow class:is-resizable=widths.is_some()
            class:is-swarm-wide=move || swarm_wide.get() && current_tab.get() == "swarm" && !narrow.get()
            node_ref=drawer aria-label="Conversation panel"
            on:pointerdown=move |event: web_sys::PointerEvent| {
                if event
                    .target()
                    .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
                    .is_some_and(|el| el.closest(".panel-resize-handle").ok().flatten().is_some())
                {
                    swarm_wide.set(false);
                }
            }
            on:cancel=move |event: web_sys::Event| { event.prevent_default(); chat.set_details(false); }>
        {widths.map(|_| view! {
            <Show when=move || !narrow.get()>
                {crate::panel_resize::handle(crate::panel_resize::Pane::Details)}
            </Show>
        })}
        <aside class="details right-panel conversation-panel bs-root" aria-label="Conversation details">
            <div class="k-tabs">
                <div class="right-panel__header">
                    <div class="k-tabs__list" role="tablist" aria-label="Conversation panel" aria-orientation="horizontal"
                        on:keydown=move |event| crate::settings::move_focus(&event, "[role=tablist]", true)>
                        {tabs.into_iter().filter(|(tab, _, _)| match *tab {
                            "tasks" => tasks.is_some(),
                            _ => true,
                        }).map(|(tab, label, icon)| view! {
                            <button type="button" role="tab" class="k-tabs__tab" title=label
                                data-state=move || if selected_tab() == tab { "active" } else { "inactive" }
                                aria-selected=move || (selected_tab() == tab).to_string() tabindex=move || if selected_tab() == tab { 0 } else { -1 }
                                hidden=move || {
                                    (tab == "computer" && !available() && current_tab.get() != "computer")
                                        || (matches!(tab, "monitor" | "tasks") && !owned.get())
                                        || (tab == "run" && chat.run.with(String::is_empty))
                                        || (tab == "swarm"
                                            && !swarm_opened.get()
                                            && current_tab.get() != "swarm"
                                            && !swarm_meta.with(|(has_swarm, _)| *has_swarm))
                                }
                                on:click=move |_| chat.select_tab(tab)>
                                <span class="appearance-icon" inner_html=icon></span>
                                <span class="right-panel__tab-label">{label}</span>
                                {tasks.filter(|_| tab == "tasks").map(vulp_tasks::tab_badge)}
                                {(tab == "swarm").then_some(move || {
                                    swarm_meta.with(|(_, badge)| *badge).map(|(count, tone)| view! {
                                        <span class=format!("k-badge right-panel__tab-badge {tone}")>{count.to_string()}</span>
                                    })
                                })}
                            </button>
                        }).collect_view()}
                    </div>
                    <div class="right-panel__actions">
                        {agent.as_ref().filter(|_| !embedded).map(|_| view! {
                            <button type="button" class="k-icon-btn" aria-label=settings_label title=settings_label on:click=move |_| { if thread_open { controls::dialog_open(thread_settings); } else { profile.run(()); } }>
                                <span class="appearance-icon" inner_html=settings_icon.clone()></span>
                            </button>
                        })}
                        <button type="button" class="k-icon-btn" aria-label="Close details" title="Close details" on:click=move |_| chat.set_details(false)>
                            <span class="appearance-icon" inner_html=icons.close></span>
                        </button>
                    </div>
                </div>
                {move || {
                    let error = [context.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned()),
                        files_page.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned()),
                        git.with(|value| value.as_ref().and_then(|result| result.as_ref().err()).cloned())].into_iter().flatten().next();
                    error.map(|error| view! { <div class="right-panel__error">{files::retry(error, refresh)}</div> })
                }}
                <div class="k-tabs__panel" role="tabpanel" aria-label=selected_tab>
                    <Show when=move || browser_mounted.get()>
                        <div class="right-panel__browser-host"
                            style:display=move || if browser_active.get() { "" } else { "none" }
                            hidden=move || !browser_active.get()>
                            {move || browser_panel::panel(chat, owned.get(), computer, status)}
                        </div>
                    </Show>
                    {move || {
                        if !chat.details.get() || browser_active.get() { return ().into_any() }
                        match current_tab.get() {
                            "swarm" => swarm::panel(
                                chat,
                                agents_directory,
                                swarm_wide,
                                narrow,
                                selected_swarm_id,
                                swarm_list,
                                swarm_refresh,
                            )
                            .into_any(),
                            "files" => files::panel(chat, context, git, files_page, refresh, remembered_file).into_any(),
                            "diff" => changes::panel(chat, git).into_any(),
                            "preview" => context.with(|value| value.as_ref().and_then(|result| result.as_ref().ok()).cloned())
                                .map_or_else(|| files::loading("Loading preview...").into_any(), |context| files::artifacts(chat, context).into_any()),
                            "tasks" => tasks.map(vulp_tasks::panel).into_any(),
                            "monitor" if is_vulp => {
                                vulp_monitor::panel(chat, computer_popup, profile).into_any()
                            }
                            "computer" => {
                                if let Some(target) = chat.result.get().filter(|target| target.view == results::Kind::Computer) {
                                    browser_panel::result_preview(chat, target, computer, status).into_any()
                                } else if channel {
                                    let members = chat.config.with_value(|c| c.members.clone());
                                    view! {
                                        <div class="right-panel__computer k-stack">
                                            <div class="right-panel__body">
                                                <label class="k-field">
                                                    <span class="k-field__label">"Member computer"</span>
                                                    <span class="connection-select">
                                                        <select class="k-input k-select" aria-label="Choose member computer"
                                                            prop:value=move || section_computer_member.get().unwrap_or_default()
                                                            on:change=move |ev| {
                                                                let id = event_target_value(&ev);
                                                                if !id.is_empty() {
                                                                    section_computer_member.set(Some(id));
                                                                }
                                                            }>
                                                            {members.iter().map(|m| view! {
                                                                <option value=m.id.clone()>{m.name.clone()}</option>
                                                            }).collect_view()}
                                                        </select>
                                                        <span class="k-select__chev"><crate::connection_ui::Icon name="chevron-down" /></span>
                                                    </span>
                                                    <span class="k-field__hint">"Each agent keeps an isolated desktop; bound project folders mount under ~/Project."</span>
                                                </label>
                                            </div>
                                            {move || computer.get().map(|agent_id| {
                                                let member_name = chat.config.with_value(|c| {
                                                    c.members
                                                        .iter()
                                                        .find(|m| m.id == agent_id)
                                                        .map_or_else(|| "Agent".to_owned(), |m| m.name.clone())
                                                });
                                                computer_panel(agent_id, member_name, false, None)
                                            })}
                                        </div>
                                    }.into_any()
                                } else {
                                    computer.get().map(|agent| view! { <div class="right-panel__computer">{computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, None)}</div> }).into_any()
                                }
                            }
                            "run" => view! { <div class="right-panel__body">{run::panel(chat)}</div> }.into_any(),
                            _ => routes::chats(chat, profile).into_any(),
                        }
                    }}
                </div>
            </div>
        </aside>
        {agent.map(|agent| view! {
            {thread.map(|thread| controls::edit_dialog(agent, Some(thread), thread_settings))}
        })}
        </dialog>
        {computer_popup::modal(computer_popup)}
    }
}

pub(super) fn details_overlay() -> bool {
    window()
        .match_media("(max-width: 767px)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches())
}

pub fn rich_replies(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    rich_reply(chat, row)
}
