use super::{
    header::header,
    polling::{polling, subscribe, Feed},
    turn::turn_view,
    *,
};

/// Mount inside the conversation region of the Leptos shell.
/// Key this component by conversation scope when changing routes.
pub fn shell(config: ConversationConfig) -> impl IntoView {
    provide_context(crate::machine_scope::MachineScope(config.machine.clone()));
    let chat = Chat::new(config.clone());
    let (has_earlier, earlier_messages) = remote::earlier(chat);
    let memory_open = RwSignal::new(false);
    let summary_open = RwSignal::new(false);
    let project_side = config
        .thread
        .as_ref()
        .is_some_and(|thread| thread.project.is_some());
    let memory_path = StoredValue::new(if config.channel || project_side {
        format!("{}/memory", config.base)
    } else {
        config
            .agent
            .as_ref()
            .map(|agent| crate::machine_scope::api(&format!("/api/agents/{}/memory", agent.id)))
            .unwrap_or_default()
    });
    let channel = config.channel;
    let archived = (channel || project_side) && config.archived;
    let context = memory::context_dialog(config.base.clone(), summary_open);
    let workspace = StoredValue::new(
        config
            .agent
            .as_ref()
            .map(|agent| (agent.id.clone(), agent.name.clone())),
    );
    results::connect(chat);
    let guide = config.agent.clone().filter(|agent| agent.builtin);
    let snapshots = StoredValue::new(HashMap::new());
    let feed = Feed::new();
    subscribe(chat, snapshots, feed);
    super::pulse::provide(chat);
    let visible = RwSignal::new(!document().hidden());
    crate::connection_ui::on_visibility(move || visible.set(!document().hidden()));
    let generation = RwSignal::new(0_u64);
    Effect::new(move |_| {
        chat.focus.track();
        chat.history.track();
        chat.finding.track();
        chat.refresh.track();
        generation.update(|value| *value += 1);
        if !visible.get() {
            return;
        }
        let abort = StoredValue::new_local(web_sys::AbortController::new().ok());
        on_cleanup(move || {
            abort.try_with_value(|controller| {
                if let Some(controller) = controller {
                    controller.abort();
                }
            });
        });
        polling(
            chat,
            snapshots,
            feed,
            generation,
            generation.get_untracked(),
            abort,
        );
    });
    read_aloud::playback();
    let focus_request = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("minarbot:focus-request"),
        // After the route settles: a conversation being left is gone by then.
        move |_| {
            request_animation_frame(move || {
                if !chat.focus.is_disposed() {
                    chat.focus_requested();
                }
            });
        },
    );
    on_cleanup(move || focus_request.remove());
    if config.agent.as_ref().is_some_and(|agent| !agent.hidden) {
        let create = move || {
            chat.new_thread.set(true);
            chat.tab.set("chats");
            chat.set_details(true);
        };
        let request = window_event_listener(
            leptos::ev::Custom::<web_sys::Event>::new("minarbot:new-conversation"),
            move |_| create(),
        );
        let shortcut = window_event_listener(leptos::ev::keydown, move |event| {
            if (event.ctrl_key() || event.meta_key())
                && event.shift_key()
                && event.key().eq_ignore_ascii_case("o")
                && document()
                    .query_selector("dialog:modal")
                    .ok()
                    .flatten()
                    .is_none()
            {
                event.prevent_default();
                create();
            }
        });
        on_cleanup(move || {
            request.remove();
            shortcut.remove();
        });
    }
    let search_dialog = NodeRef::<leptos::html::Dialog>::new();
    let room_settings = config
        .room
        .clone()
        .filter(|room| room.project.is_none())
        .map(|room| rooms::settings(room, NodeRef::new()));
    let rows = Memo::new(move |_| {
        let mut rows = chat.turns.with(|rows| rows.clone().unwrap_or_default());
        if chat.focus.with(String::is_empty) && chat.before().is_none() {
            chat.optimistic
                .with(|pending| rows.extend(pending.iter().cloned()));
        }
        rows
    });
    let visible = Memo::new(move |_| {
        rows.with(|rows| {
            let focus = chat.focus.get();
            // A delivered steer shows inside the turn it joined.
            let joined = |turn: &Turn| {
                turn.delivered_steer()
                    && rows
                        .iter()
                        .any(|target| turn.dispatch_target.as_ref() == Some(&target.id))
            };
            rows.iter()
                .filter(|turn| {
                    turn.id == focus
                        || (!chat.queued(turn)
                            && !joined(turn)
                            && (turn.status != "cancelled"
                                || turn
                                    .error
                                    .as_deref()
                                    .is_some_and(|error| error.starts_with("Stopped"))
                                || !turn.activity.calls.is_empty()
                                || turn.room.is_some())
                            && turn.room.as_ref().is_none_or(|room| {
                                room["root"] == turn.id
                                    || !rows.iter().any(|root| room["root"] == root.id)
                            }))
                })
                .map(|turn| turn.id.clone())
                .collect::<Vec<_>>()
        })
    });
    let timeline = NodeRef::<leptos::html::Section>::new();
    let content = NodeRef::<leptos::html::Div>::new();
    let follow = RwSignal::new(true);
    Effect::new(move |_| {
        let Some(timeline) = timeline.get() else {
            return;
        };
        let stops = StoredValue::new_local(tab_stops::bind(&timeline));
        on_cleanup(move || stops.dispose());
    });
    rooms::read(chat, follow);
    // Where the transcript was last scrolled to, and its height then.
    let last_scroll = RwSignal::new(0);
    let last_height = RwSignal::new(0);
    // When the person last scrolled by hand, and whether they hold the scrollbar.
    let scrolled_at = StoredValue::new(f64::NEG_INFINITY);
    let held = StoredValue::new(false);
    let by_hand =
        move || held.get_value() || js_sys::Date::now() - scrolled_at.get_value() < 1000.0;
    let stamp = move || scrolled_at.set_value(js_sys::Date::now());
    let release = window_event_listener(leptos::ev::pointerup, move |_| held.set_value(false));
    on_cleanup(move || release.remove());
    let scroll_to_bottom = move |node: &web_sys::HtmlElement| {
        node.set_scroll_top(node.scroll_height());
        last_scroll.set(node.scroll_top());
        last_height.set(node.client_height());
    };
    Effect::new(move |_| {
        let (Some(timeline), Some(content)) = (timeline.get(), content.get()) else {
            return;
        };
        let target = timeline.clone();
        let resize = Closure::<dyn FnMut()>::new(move || {
            if follow.get_untracked()
                && chat.focus.with_untracked(String::is_empty)
                && chat.history.with_untracked(Vec::is_empty)
                && !chat.finding.get_untracked()
            {
                scroll_to_bottom(&target);
            }
        });
        if let Ok(observer) = web_sys::ResizeObserver::new(resize.as_ref().unchecked_ref()) {
            observer.observe(&timeline);
            observer.observe(&content);
            let handle = StoredValue::new_local((observer, resize));
            on_cleanup(move || handle.with_value(|(observer, _)| observer.disconnect()));
        }
    });
    let pane = NodeRef::<leptos::html::Main>::new();
    super::pane_width::observe(pane);
    let navigation = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        let loaded = chat.turns.with(Option::is_some);
        let move_focus = chat.move_focus.get();
        if !loaded {
            return;
        }
        request_animation_frame(move || {
            if chat.turns.is_disposed() {
                return;
            }
            let focus = chat.focus.get_untracked();
            let before = chat.history.with_untracked(|pages| pages.last().copied());
            if move_focus && chat.move_focus.get_untracked() {
                let target = if !focus.is_empty() {
                    let card = chat.focus_card.get_value();
                    let target = document()
                        .get_element_by_id(&format!("room-reply-{focus}"))
                        .or_else(|| document().get_element_by_id(&format!("turn-{focus}")));
                    target
                        .and_then(|target| {
                            document()
                                .get_element_by_id(&card)
                                .filter(|element| target.contains(Some(element)))
                                .or(Some(target))
                        })
                        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
                } else if before.is_some() {
                    navigation
                        .get_untracked()
                        .map(|node| node.unchecked_into::<web_sys::HtmlElement>())
                } else {
                    document()
                        .query_selector(".transcript article.is-latest")
                        .ok()
                        .flatten()
                        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
                };
                if let Some(target) = target {
                    target.scroll_into_view();
                    let options = web_sys::FocusOptions::new();
                    options.set_prevent_scroll(true);
                    let _ = target.focus_with_options(&options);
                }
                chat.move_focus.set(false);
            }
            if focus.is_empty()
                && before.is_none()
                && !chat.finding.get_untracked()
                && follow.get_untracked()
            {
                if let Some(node) = timeline.get_untracked() {
                    scroll_to_bottom(&node);
                }
            }
        });
    });
    let label = format!("Conversation {}", config.name);
    let subtitle = if guide.is_some() {
        Some("What work do you want to set up?".into())
    } else {
        config
            .agent
            .as_ref()
            .and_then(|agent| agent.role.clone())
            .filter(|role| !role.is_empty())
    };
    let empty_name = config
        .agent
        .as_ref()
        .map_or_else(|| config.name.clone(), |agent| agent.name.clone());
    let to_latest = move || {
        if !chat.focus.with_untracked(String::is_empty)
            || !chat.history.with_untracked(Vec::is_empty)
        {
            chat.turns.set(None);
            chat.focus.set(String::new());
            chat.history.set(Vec::new());
            chat.move_focus.set(true);
        }
        follow.set(true);
        if let Some(node) = timeline.get_untracked() {
            scroll_to_bottom(&node);
        }
    };
    let icons = use_context::<Icons>().unwrap_or_default();
    view! {
        {move || (chat.workspace.get() && !memory_open.get()).then(|| workspace.get_value())
            .flatten().map(|(agent, name)| files::workspace_page(chat, agent, name))}
        <div class="chat-row conversation-layout bs-root" hidden=move || chat.workspace.get() || memory_open.get() on:click=move |event| results::follow(chat, event)>
            <main class="chat conversation-chat" class:is-finding=chat.finding aria-label=label node_ref=pane>
                {history::find(chat, timeline, follow)}
                <div class="transcript-wrap">
                <section class="transcript" aria-label="Conversation history" node_ref=timeline
                    on:wheel=move |_| stamp() on:touchmove=move |_| stamp() on:keydown=move |_| stamp()
                    on:pointerdown=move |_| { held.set_value(true); stamp(); } on:scroll=move |_| {
                    if let Some(node) = timeline.get_untracked() {
                        // Layout changes scroll too: the composer growing and shrinking back, or
                        // messages arriving, can move the view up between two scroll events. Only
                        // the person scrolling up, away from the end, stops it following.
                        let height = node.client_height();
                        let top = node.scroll_top();
                        let resized = height != last_height.get_untracked();
                        last_height.set(height);
                        let away = !resized && top < last_scroll.get_untracked() && by_hand();
                        if follow.get_untracked() && !away {
                            if node.scroll_height() - height - top >= 1 { scroll_to_bottom(&node); } else { last_scroll.set(top); }
                            return;
                        }
                        last_scroll.set(top);
                        follow.set(node.scroll_height() - height - top < 32);
                    }
                }>
                    <div class="transcript__col" node_ref=content>
                        <div class="history-banner" role="status" hidden=move || chat.focus.with(String::is_empty) && chat.before().is_none()>
                            <span>{move || if chat.focus.with(String::is_empty) { "Older history" } else if chat.config.with_value(|config| config.channel) { "Task family" } else { "Selected message" }}</span>
                            <button type="button" class="link-btn" on:click=move |_| to_latest()>"Back to latest messages"</button>
                        </div>
                        <div class="history-navigation" aria-label="History navigation" node_ref=navigation tabindex="-1"
                            hidden=move || !chat.focus.with(String::is_empty) || chat.finding.get() || chat.before().is_none() && rows.with(|rows| rows.iter().filter(|turn| turn.history_page != Some(0)).count() < 100)>
                            <button type="button" class="link-btn" hidden=move || rows.with(|rows| rows.iter().filter(|turn| turn.history_page != Some(0)).count() < 100)
                                on:click=move |_| {
                                    if let Some(seq) = rows.with_untracked(|rows| rows.iter().find(|turn| turn.history_page != Some(0)).map(|turn| turn.seq)) {
                                        follow.set(false); chat.move_focus.set(true); chat.turns.set(None); chat.history.update(|pages| pages.push(seq));
                                    }
                                }>"Older messages"</button>
                            <button type="button" class="link-btn" hidden=move || chat.before().is_none() on:click=move |_| {
                                follow.set(true); chat.move_focus.set(true); chat.turns.set(None); chat.history.update(|pages| { pages.pop(); });
                            }>"Newer messages"</button>
                        </div>
                        {history::fork(chat)}
                        {earlier_messages}
                        <p class="empty-chat__sub" role="status" hidden=move || chat.turns.with(Option::is_some)>"Loading conversation..."</p>
                        <p class="chat-notice is-error" role="alert" hidden=move || chat.read_error.with(String::is_empty)>{chat.read_error}" History will be retried."</p>
                        <p class="empty-chat__sub" role="status" hidden=move || chat.before().is_none() || chat.turns.with(|rows| rows.as_ref().is_none_or(|rows| !rows.is_empty()))>
                            "Start of history reached. Select Newer messages to return."
                        </p>
                        <div class="empty-chat" hidden=move || has_earlier.get() || chat.before().is_some() || chat.turns.with(|rows| rows.as_ref().is_none_or(|rows| !rows.is_empty())) || chat.config.with_value(|config| config.thread.as_ref().is_some_and(|thread| thread.fork.is_some()))>
                            {avatar(config.agent.clone(), &config.name, config.channel, 64)}
                            <div class="empty-chat__title">{empty_name}</div>
                            {subtitle.map(|role| view! { <div class="empty-chat__sub">{role}</div> })}
                            {config.channel.then(|| view! {
                                <div class="empty-chat__sub section-memory-hint">"Section memory is separate from direct agent DMs."</div>
                            })}
                            {(config.agent.as_ref().is_some_and(|a| a.id == crate::workspace_route::VULP_AGENT_ID) && !config.channel).then(|| {
                                let active_hint = crate::video_hints::HintPopup::new();
                                view! {
                                    <div class="empty-chat__starters" role="group" aria-label="Starter prompts">
                                        {[
                                            "Create a new project and set up a coding agent for it",
                                            "Check my provider health and Minarbot settings",
                                            "Show me what agents or swarms are active right now",
                                        ].into_iter().map(|prompt| {
                                            view! {
                                                <button type="button" class="empty-chat__starter"
                                                    on:click=move |_| chat.draft(prompt.to_owned())>{prompt}</button>
                                            }
                                        }).collect_view()}
                                    </div>
                                    <div class="empty-chat__tour">
                                        <button type="button" class="first-run__tour-btn"
                                            on:click=move |_| active_hint.open(crate::video_hints::HintTopic::Tour)>
                                            <span aria-hidden="true">"▶"</span><span>"Watch the 2-min tour"</span>
                                        </button>
                                    </div>
                                    {active_hint.modal()}
                                }
                            })}
                        </div>
                        <For each=move || visible.get() key=|id| id.clone()
                            children=move |id| {
                                let row = RwSignal::new(rows.with_untracked(|rows| rows.iter().find(|row| row.id == id).cloned()).unwrap_or_else(|| unreachable!()));
                                let key = id.clone();
                                Effect::new(move |_| {
                                    // Clones only a turn that changed.
                                    if let Some(next) = rows.with(|rows| rows.iter().find(|row| row.id == key).filter(|next| row.with_untracked(|previous| previous != *next)).cloned()) {
                                        row.set(next);
                                    }
                                });
                                let latest_id = id.clone();
                                let latest = Memo::new(move |_| rows.with(|turns| turns.last().is_some_and(|turn| turn.id == latest_id)));
                                turn_view(chat, row, id, latest)
                            } />
                        <div></div>
                    </div>
                </section>
                {minimap::minimap(rows, timeline, content, follow, last_scroll)}
                <div class="transcript-jump" hidden=move || follow.get() || chat.before().is_some() || !chat.focus.with(String::is_empty) || chat.finding.get()>
                    <button type="button" class="k-icon-btn jump-btn" aria-label="Jump to latest" on:click=move |_| to_latest()><span class="appearance-icon" inner_html=icons.chevron></span></button>
                </div>
                </div>
                {controls::composer(chat, Memo::new(move |_| {
                    let mut latest = chat.latest.get();
                    chat.optimistic.with(|pending| latest.extend(pending.iter().cloned()));
                    latest
                }))}
                {guide.filter(|_| chat.machine().is_none()).map(|agent| guide::connection(agent, chat.guide_connection, move |agent| {
                    chat.guide_ready.try_set(Some(agent.runnable));
                    request_animation_frame(move || history::focus_element(".composer__input"));
                }))}
                {header(chat, config, search_dialog, memory_open, summary_open)}
            </main>
            {details_panel::right_panel(chat)}
        </div>
        {history::search_all(chat, search_dialog)}
        {room_settings}
        {context}
        <Show when=move || memory_open.get()>
            <main class="chat page-view bs-root"><div class="page-scroll"><div class="page legacy">
                {memory::panel(memory_path.get_value(), channel, archived, Callback::new(move |()| {
                    memory_open.set(false);
                    memory::focus_chat_menu();
                }))}
            </div></div></main>
        </Show>
    }
}
