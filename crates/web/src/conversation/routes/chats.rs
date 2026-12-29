use super::*;
use serde_json::json;

#[derive(Clone, Copy)]
struct RowContext {
    chat_icon: StoredValue<String>,
    more: StoredValue<String>,
    busy: RwSignal<bool>,
    pending: RwSignal<Option<String>>,
    open_action: Callback<(Thread, &'static str)>,
}

fn row_view(
    thread: Thread,
    current: Option<&str>,
    base: &str,
    ctx: RowContext,
    badge_label: Option<&'static str>,
    show_project_meta: bool,
) -> impl IntoView {
    let RowContext {
        chat_icon,
        more,
        busy,
        pending,
        open_action,
    } = ctx;
    let selected = current == Some(thread.id.as_str());
    let label = format!("Actions for {}", thread.name);
    let attention = thread.needs_you;
    let archived = thread.archived != 0;
    let active = thread.active;
    let name = thread.name.clone();
    let project_meta = show_project_meta
        .then(|| thread.project_name.clone())
        .flatten()
        .filter(|name| !name.is_empty());
    let href = link(&format!("{base}/conversations/{}", thread.id));
    let rename = thread.clone();
    let archive = thread.clone();
    let delete = thread.clone();
    let dot_class = if attention != 0 {
        Some("status-dot is-attention")
    } else if active {
        Some("status-dot is-working")
    } else {
        None
    };
    view! {
        <div class="conversation-row" data-conversation-id=thread.id.clone() class:is-current=selected>
            <a class="panel-row panel-row--link" class:is-current=selected aria-current=selected.then_some("true") href=href>
                <span class="appearance-icon" inner_html=chat_icon.get_value()></span>
                <span class="panel-row__text">
                    <span class="panel-row__title">{name}</span>
                    {(badge_label.is_some() || project_meta.is_some() || archived).then(|| view! {
                        <span class="panel-row__meta">
                            {badge_label.map(|kind| view! { <span class="k-badge is-neutral">{kind}</span> })}
                            {project_meta.map(|project| view! { <span>{project}</span> })}
                            {archived.then(|| view! { <span>"Archived"</span> })}
                        </span>
                    })}
                </span>
                {dot_class.map(|cls| view! {
                    <span class=format!("chat-row__dot {cls}") aria-hidden="true"></span>
                })}
                {(attention != 0).then(|| view! {
                    <span class="needs-you-badge"><span class="k-badge is-warn" aria-label="Needs you">{attention}</span></span>
                })}
            </a>
            <details class="chat-pilot-menu chat-list-menu">
                <summary class="k-icon-btn" aria-label=label title="More actions">
                    <span class="appearance-icon" inner_html=more.get_value()></span>
                </summary>
                <div class="k-pop k-menu">
                    <button class="k-menu__item" type="button" disabled=move || busy.get() || pending.with(Option::is_some)
                        on:click=move |_| open_action.run((rename.clone(), "rename"))>"Rename"</button>
                    <button class="k-menu__item" type="button" disabled=move || busy.get() || pending.with(Option::is_some)
                        on:click=move |_| open_action.run((archive.clone(), if archived { "restore" } else { "archive" }))>
                        {if archived { "Restore" } else { "Archive" }}
                    </button>
                    <div class="k-menu__sep" role="separator"></div>
                    <button class="k-menu__item is-danger" type="button" disabled=move || busy.get() || pending.with(Option::is_some)
                        on:click=move |_| open_action.run((delete.clone(), "delete"))>"Delete"</button>
                </div>
            </details>
        </div>
    }
}

pub(super) fn render(chat: Chat, edit_profile: Callback<()>) -> impl IntoView {
    let config = chat.config.get_value();
    if config.channel {
        let lead = config.room.as_ref().and_then(|room| room.lead.as_deref());
        return view! {
            <div class="right-panel__body">
                <p class="k-field__hint section-memory-hint" role="note">"Memory here stays scoped to this section — agents do not carry over private DM memory."</p>
                <ul class="right-panel__members" aria-label="Section members">
                    {config.members.into_iter().map(|member| {
                        let role = if lead == Some(member.id.as_str()) { "Lead" } else { member.role.as_deref().unwrap_or_default() };
                        let picture = avatar(Some(member.clone()), &member.name, false, 32);
                        view! { <li>{picture}<div>
                            <strong><a class="section-member-link" href=chat.page(&format!("/agents/{}", member.id))>{member.name.clone()}</a></strong>
                            <span>{role.to_owned()}</span>
                        </div></li> }
                    }).collect_view()}
                </ul>
            </div>
            {config.room.filter(|room| room.project.is_some()).map(|room| view! { <div class="details__sections details-activity">{routines::section(room.id, chat.machine())}</div> })}
        }.into_any();
    }
    let Some(agent) = config.agent else {
        return ().into_any();
    };
    if use_context::<EmbeddedStep>().is_some() {
        let name = agent.name.clone();
        let role = agent
            .role
            .clone()
            .filter(|role| !role.is_empty())
            .unwrap_or_else(|| "Agent".into());
        let model = agent.model.clone();
        return view! {
            <div class="details__scroll">
                <div class="details__identity">
                    {avatar(Some(agent), &name, false, 36)}
                    <div class="details__identity-text">
                        <div class="details__name">{name}</div>
                        <div class="details__who-sub">{role}</div>
                        <span class="details__model">{model}</span>
                    </div>
                </div>
            </div>
        }
        .into_any();
    }
    let owned = crate::machine_scope::owned(chat.machine());
    let upcoming = (!agent.builtin).then(|| agent.id.clone());
    let base = StoredValue::new(crate::machine_scope::agent_on(
        chat.machine().as_deref(),
        &agent.id,
        &agent.name,
    ));
    let api = StoredValue::new(chat.api(&format!("/api/agents/{}/threads", agent.id)));
    let list = crate::connection_ui::query::<Vec<Thread>>(move || api.get_value());
    let threads = Signal::derive(move || list.data.get().unwrap_or_default());
    let error = RwSignal::new(String::new());
    let show_archived = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let current = config.thread.map(|thread| thread.id);
    let main = current.is_none();
    let load = move || list.reload.run(());
    let owner = chat
        .machine()
        .map_or_else(|| agent.id.clone(), |id| format!("{id}:{}", agent.id));
    let key = StoredValue::new(format!("minarbot:thread-command:{owner}"));
    let pending = RwSignal::new(saved(&key.get_value()));
    let selected = StoredValue::new(current.clone());
    let thread_cache = use_context::<ThreadCache>();
    let conversation_reload = use_context::<ConversationReload>();
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let editing = RwSignal::new(None::<(Thread, &'static str)>);
    // A fork or rename can come from another open Minarbot.
    crate::conversation::pulse::follow(Box::new(move || {
        if chat.details.get_untracked()
            && chat.tab.get_untracked() == "chats"
            && !busy.get_untracked()
            && !list.busy.get_untracked()
            && editing.with_untracked(Option::is_none)
        {
            list.reload.run(());
        }
    }));
    let new_name = RwSignal::new(String::new());
    let open_action = Callback::new(move |(thread, action): (Thread, &'static str)| {
        if thread.active && action == "delete" {
            error.set("Stop unfinished turns before deleting this conversation.".into());
            return;
        }
        new_name.set(thread.name.clone());
        editing.set(Some((thread, action)));
        if let Some(dialog) = dialog.get_untracked() {
            let _ = dialog.show_modal();
        }
    });
    let discard_pending = move || {
        let key = key.get_value();
        if remove(&key) {
            pending.set(None);
            error.set(String::new());
            load();
        } else {
            error.set("Saved conversation change could not be cleared.".into());
        }
    };
    let execute = move |new: Option<Value>| {
        if busy.get_untracked() {
            return;
        }
        let key = key.get_value();
        let raw = if let Some(raw) = pending.get_untracked() {
            if new.is_some() {
                return;
            }
            raw
        } else {
            let Some(new) = new else { return };
            new.to_string()
        };
        let Ok(command) = serde_json::from_str::<Value>(&raw) else {
            let _ = remove(&key);
            pending.set(None);
            error.set("Saved conversation change could not be read and was cleared.".into());
            return;
        };
        let Some(path) = command["path"].as_str().map(str::to_owned) else {
            let _ = remove(&key);
            pending.set(None);
            return;
        };
        let body = &command["data"];
        let create = path == api.get_value();
        let known = threads.with_untracked(|rows| {
            rows.iter().any(|thread| {
                path == chat.api(&format!("/api/threads/{}/edit", thread.id))
                    || path == chat.api(&format!("/api/threads/{}/delete", thread.id))
            })
        });
        if !create && !known {
            if remove(&key) {
                pending.set(None);
            }
            error.set(
                "Saved conversation change was cleared because that conversation no longer exists."
                    .into(),
            );
            return;
        }
        if !body["id"].as_str().is_some_and(protocol::id) || !save(&key, &raw) {
            error.set("Check saved conversation change before retrying.".into());
            return;
        }
        busy.set(true);
        pending.set(Some(raw));
        error.set(String::new());
        let body = body.to_string();
        leptos::task::spawn_local(async move {
            let result = post::<Thread>(&path, &body).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match result {
                Ok(thread) => {
                    if let Some(cache) = thread_cache {
                        cache.set(None);
                    }
                    if remove(&key) {
                        pending.set(None);
                    }
                    if let Some(dialog) = dialog.get_untracked() {
                        dialog.close();
                    }
                    let agent_base = base.get_value();
                    if create {
                        let route = format!("{agent_base}/conversations/{}", thread.id);
                        crate::router::open(&route);
                    } else if selected.with_value(|id| id.as_ref() == Some(&thread.id)) {
                        if thread.archived != 0 || thread.deleted != 0 {
                            crate::router::open(&agent_base);
                        } else {
                            document().set_title(&format!("{} · Minarbot", thread.name));
                            load();
                            if let Some(ConversationReload(rev)) = conversation_reload {
                                rev.update(|n| *n = n.wrapping_add(1));
                            }
                        }
                    } else {
                        load();
                    }
                }
                Err(reason) => {
                    if reason.definitive && remove(&key) {
                        pending.set(None);
                    }
                    error.set(reason.message);
                }
            }
        });
    };
    let create = move || {
        let Some(id) = uuid() else { return };
        execute(Some(
            json!({"path": api.get_value(), "data": {"id": id, "name": "New conversation"}}),
        ));
    };
    Effect::new(move |_| {
        if chat.new_thread.get() {
            chat.new_thread.set(false);
            create();
        }
    });
    let icons = use_context::<Icons>().unwrap_or_default();
    let role = agent
        .role
        .as_deref()
        .filter(|role| !role.is_empty())
        .unwrap_or("Agent")
        .to_owned();
    let model = agent.model.clone();
    let name = agent.name.clone();
    let more = StoredValue::new(icons.more.clone());
    let chat_icon = StoredValue::new(icons.chats.clone());
    let row_ctx = RowContext {
        chat_icon,
        more,
        busy,
        pending,
        open_action,
    };
    let folder_icon = StoredValue::new(icons.folder.clone());
    let chevron_icon = StoredValue::new(icons.chevron.clone());
    let main_menu = NodeRef::<leptos::html::Details>::new();
    let main_menu_trigger = NodeRef::<leptos::html::Summary>::new();
    let base_link = base.get_value();
    view! {
        <div class="details__scroll">
        <div class="details__identity">
            {avatar(Some(agent.clone()), &name, false, 36)}
            <div class="details__identity-text">
                <div class="details__name" title=name.clone()>{name.clone()}</div>
                <div class="details__who-sub" title=role.clone()>{role.clone()}</div>
                {model.map(|model| {
                    let title = model.clone();
                    view! { <span class="details__model" title=title>{model}</span> }
                })}
            </div>
        </div>
        <div class="details__sections">
        <section aria-label="Agent conversations">
            <div class="section-label section-label--row">
                <span>"Conversations"</span>
                <div class="details-list-actions">
                    <details class="chat-pilot-menu chat-list-menu">
                        <summary class="k-icon-btn" aria-label="Conversation filters" title="Filter"><span class="appearance-icon" inner_html=icons.filter></span></summary>
                        <div class="k-pop k-menu"><label class="k-menu__item"><input type="checkbox" prop:checked=show_archived on:change=move |event| show_archived.set(event_target_checked(&event)) />"Show archived"</label></div>
                    </details>
                    <button type="button" class="k-icon-btn" aria-label="New conversation" title="New conversation"
                        disabled=move || busy.get() || pending.with(Option::is_some) on:click=move |_| create()><span class="appearance-icon" inner_html=icons.attach></span></button>
                </div>
            </div>
            <p class="message-error" role="alert" hidden=move || list.error.with(String::is_empty)>{list.error}</p>
            <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            <div class="k-row-actions" hidden=move || pending.with(Option::is_none)>
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy on:click=move |_| execute(None)>"Retry change"</button>
                <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=busy on:click=move |_| discard_pending()>"Discard"</button>
            </div>
            <div class="panel-card">
                <div class="conversation-row" data-conversation-id="main" class:is-current=main>
                    <a class="panel-row panel-row--link" class:is-current=main aria-current=main.then_some("true") href=link(&base_link)>
                        <span class="appearance-icon" inner_html=icons.chats></span><span class="panel-row__title">"Main chat"</span>
                    </a>
                    <details class="chat-pilot-menu chat-list-menu" node_ref=main_menu><summary class="k-icon-btn" aria-label="Actions for Main chat" title="More actions" node_ref=main_menu_trigger>
                        <span class="appearance-icon" inner_html=more.get_value()></span></summary>
                        <div class="k-pop k-menu">
                            <button class="k-menu__item" type="button" on:click=move |_| {
                                if let Some(menu) = main_menu.get_untracked() { menu.set_open(false); }
                                if let Some(trigger) = main_menu_trigger.get_untracked() { let _ = trigger.focus(); }
                                edit_profile.run(());
                            }>"Edit profile"</button>
                        </div>
                    </details>
                </div>
                {move || {
                    let base = base.get_value();
                    let cur = selected.get_value();
                    threads
                        .get()
                        .into_iter()
                        .filter(|t| (t.archived == 0 || show_archived.get()) && t.project.is_none() && !t.delivery && t.automation.is_none())
                        .map(|thread| row_view(thread, cur.as_deref(), &base, row_ctx, None, false))
                        .collect_view()
                }}
            </div>
            {move || {
                let base = base.get_value();
                let cur = selected.get_value();
                let visible: Vec<Thread> = threads
                    .get()
                    .into_iter()
                    .filter(|t| t.archived == 0 || show_archived.get())
                    .collect();
                let mut project_groups: Vec<(String, String, Vec<Thread>)> = Vec::new();
                let mut automated: Vec<Thread> = Vec::new();
                for thread in visible {
                    if thread.delivery || thread.automation.is_some() {
                        automated.push(thread);
                    } else if let Some(pid) = thread.project.clone() {
                        let pname = thread
                            .project_name
                            .clone()
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| "Project".into());
                        if let Some(group) = project_groups.iter_mut().find(|(id, _, _)| id == &pid) {
                            group.2.push(thread);
                        } else {
                            project_groups.push((pid, pname, vec![thread]));
                        }
                    }
                }
                let auto_open = automated
                    .iter()
                    .any(|t| cur.as_deref() == Some(t.id.as_str()) || t.needs_you != 0);
                let auto_count = automated.len();
                let project_views = project_groups
                    .into_iter()
                    .map(|(_, pname, items)| {
                        let base = base.clone();
                        let cur = cur.clone();
                        view! {
                            <div class="chats-group">
                                <div class="chats-group__head">
                                    <span class="appearance-icon" inner_html=folder_icon.get_value()></span>
                                    <span>{pname}</span>
                                </div>
                                <div class="panel-card">
                                    {items.into_iter().map(|thread| {
                                        row_view(thread, cur.as_deref(), &base, row_ctx, None, false)
                                    }).collect_view()}
                                </div>
                            </div>
                        }
                    })
                    .collect_view();
                let auto_view = (!automated.is_empty()).then(|| {
                    view! {
                        <details class="chats-group chats-group__details" open=auto_open>
                            <summary class="chats-group__summary">
                                <span class="appearance-icon k-collapsible__chev" inner_html=chevron_icon.get_value()></span>
                                <span>{format!("Subtasks & automations ({auto_count})")}</span>
                            </summary>
                            <div class="panel-card">
                                {automated.into_iter().map(|thread| {
                                    let badge = match thread.automation.as_deref() {
                                        Some("workflow") => Some("Workflow"),
                                        Some("routine") => Some("Routine"),
                                        _ => Some("Subtask"),
                                    };
                                    row_view(thread, cur.as_deref(), &base, row_ctx, badge, true)
                                }).collect_view()}
                            </div>
                        </details>
                    }
                });
                view! { {project_views}{auto_view} }
            }}
            <dialog node_ref=dialog class="conversation-dialog" aria-labelledby="conversation-change-title"
                on:cancel=move |event: web_sys::Event| { if busy.get_untracked() { event.prevent_default(); } }>
                <form class="k-stack" on:submit=move |event| {
                    event.prevent_default();
                    let Some((thread, action)) = editing.get_untracked() else { return };
                    let Some(id) = uuid() else { return };
                    let name = new_name.get_untracked();
                    let operation = if action == "delete" { "delete" } else { "edit" };
                    let body = if action == "delete" { json!({"id": id, "revision": thread.revision}) } else {
                        json!({"id": id, "revision": thread.revision, "name": name.trim(), "archived": action == "archive" || action == "rename" && thread.archived != 0})
                    };
                    execute(Some(json!({"path": chat.api(&format!("/api/threads/{}/{operation}", thread.id)), "data": body})));
                }>
                    <h3 id="conversation-change-title" class="conversation-dialog__title">
                        {move || editing.with(|entry| entry.as_ref().map_or("Conversation", |(_, action)| match *action {
                            "delete" => "Delete conversation",
                            "archive" => "Archive conversation",
                            "restore" => "Restore conversation",
                            _ => "Rename conversation",
                        }))}
                    </h3>
                    <label class="k-field" hidden=move || editing.with(|entry| entry.as_ref().is_none_or(|(_, action)| *action != "rename"))>
                        <span>"Conversation name"</span>
                        <input class="k-input" id="conversation-rename-input" name="name" maxlength="80" required prop:value=new_name
                            on:input=move |event| new_name.set(event_target_value(&event)) />
                    </label>
                    <p class="conversation-dialog__desc" hidden=move || editing.with(|entry| entry.as_ref().is_none_or(|(_, action)| *action == "rename"))>
                        {move || editing.with(|entry| entry.as_ref().map(|(_, action)| match *action {
                            "delete" => "Delete this conversation and its history? This cannot be undone.",
                            "archive" => "Archive this conversation and stop unfinished work?",
                            "restore" => "Restore this conversation to your active list?",
                            _ => "",
                        }))}
                    </p>
                    <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
                    <div class="k-row-actions">
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy
                            on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { dialog.close(); } }>"Cancel"</button>
                        <button type="submit"
                            class=move || if editing.with(|e| e.as_ref().is_some_and(|(_, a)| *a == "delete")) {
                                "k-btn k-btn--sm k-btn--danger"
                            } else {
                                "k-btn k-btn--sm k-btn--primary"
                            }
                            disabled=busy>
                            {move || editing.with(|entry| entry.as_ref().map_or("Confirm", |(_, action)| match *action {
                                "delete" => "Delete",
                                "archive" => "Archive",
                                "restore" => "Restore",
                                _ => "Save",
                            }))}
                        </button>
                    </div>
                </form>
            </dialog>
        </section>
        </div>
        </div>
        {upcoming.map(|agent| view! { <Show when=move || owned.get()><div class="details__sections details-activity">{routines::upcoming(agent.clone())}</div></Show> })}
    }.into_any()
}
