use super::*;

pub(super) fn body(text: String, base: String) -> impl IntoView {
    view! { <div class="markdown" inner_html=markdown(&text, &base, None)></div> }
}

pub(super) fn body_reply(text: String, base: String) -> impl IntoView {
    view! { <div class="markdown" inner_html=markdown_reply(&text, &base, None)></div> }
}

pub(super) fn body_reply_scoped(
    text: String,
    base: String,
    workspace_connected: Signal<bool>,
) -> impl IntoView {
    view! { <div class="markdown" inner_html=move || markdown_reply_scoped(&text, &base, None, workspace_connected.get())></div> }
}

/// A readable name for a tool step: a shell command or file edit by its
/// action, any other tool by its own name in sentence case.
pub(super) fn step_title(name: &str) -> String {
    match name {
        "commandExecution" | "exec_command" | "Bash" | "bash" => "Run shell".into(),
        "fileChange" | "apply_patch" | "Edit" | "MultiEdit" => "Edit files".into(),
        _ => {
            let title = name
                .rsplit("__")
                .next()
                .unwrap_or(name)
                .replace(['_', '-'], " ");
            let mut letters = title.chars();
            letters.next().map_or_else(String::new, |first| {
                format!("{}{}", first.to_uppercase(), letters.as_str())
            })
        }
    }
}

pub(super) fn activity_label(turn: &Turn, now: f64) -> String {
    if turn.active() {
        match turn.approval_subject() {
            Some("surface") => return "Waiting for your response".into(),
            Some("form") => return "Waiting for your input".into(),
            Some(_) => return "Waiting for approval".into(),
            None => {}
        }
        if turn.waiting_for_answer() {
            return "Waiting for your answer".into();
        }
        if turn.waiting_for.is_some() {
            return "Waiting for delegation".into();
        }
        if turn.paused != 0 {
            return "Paused".into();
        }
    }
    let start = turn
        .activity
        .started_at
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            turn.activity
                .work_calls()
                .next()
                .map(|call| call.created.as_str())
        })
        .or((turn.status != "cancelled").then_some(turn.created.as_str()));
    let end = if turn.status == "cancelled" {
        turn.activity.stopped_at.as_deref().map(js_sys::Date::parse)
    } else if turn.live_activity() {
        Some(now)
    } else {
        turn.activity.last_work_finished().map(js_sys::Date::parse)
    };
    let duration = end.zip(start).and_then(|(end, start)| {
        let elapsed = (end - js_sys::Date::parse(start)) / 1000.0;
        elapsed
            .is_finite()
            .then(|| match elapsed.max(0.0).floor() as u64 {
                0 => "<1s".to_owned(),
                seconds @ 1..=59 => format!("{seconds}s"),
                seconds => format!("{}m {}s", seconds / 60, seconds % 60),
            })
    });
    let (short, long) = match turn.status.as_str() {
        "done" => ("Worked for <1s", "Worked for"),
        "cancelled" => ("Stopped", "Stopped after"),
        "failed" => ("Failed", "Failed after"),
        "interrupted" => ("Interrupted", "Interrupted after"),
        // A turn left waiting shows how long, so a stalled queue is visible.
        "queued" => {
            let waited = ((now - js_sys::Date::parse(&turn.created)) / 1000.0).max(0.0);
            return match waited.is_finite().then_some(waited.floor() as u64) {
                Some(seconds @ 60..=3599) => format!("Queued for {}m", seconds / 60),
                Some(seconds @ 3600..) => {
                    format!("Queued for {}h {}m", seconds / 3600, seconds % 3600 / 60)
                }
                _ => "Queued".into(),
            };
        }
        _ => ("Working…", "Working…"),
    };
    duration.map_or_else(|| short.into(), |time| format!("{long} {time}"))
}

pub(super) fn attachment(file: FileRef, base: String) -> impl IntoView {
    let path = format!("{base}/files/{}", file.id);
    let name = file.name;
    let download = name.clone();
    view! { <a class="k-link" href=path download=download>{name}</a> }
}

fn copy_action(text: impl Fn() -> String + 'static, label: &'static str) -> impl IntoView {
    let icon = use_context::<Icons>().unwrap_or_default().copy;
    let feedback = RwSignal::new("");
    let copied = move || feedback.get() == "Copied";
    view! {
        <span class="chat-action-tooltip">
        <button type="button" class="k-icon-btn copy-action-btn"
            class:is-copied=copied
            aria-label=move || if copied() { "Copied" } else { label }
            on:click=move |_| {
                let text = text();
                leptos::task::spawn_local(async move {
                    match crate::clipboard::copy_text(&text).await {
                        Ok(_) => { feedback.try_set("Copied"); }
                        Err(_) => { feedback.try_set("Text could not be copied."); }
                    }
                    set_timeout(move || { feedback.try_set(""); }, Duration::from_millis(1500));
                });
            }>
            <span class="appearance-icon" hidden=copied inner_html=icon></span>
            <span class="appearance-icon copy-action-btn__check" hidden=move || !copied()><crate::connection_ui::Icon name="check" /></span>
        </button>
        <span class="k-tooltip" role="tooltip">{move || if copied() { "Copied" } else { label }}</span>
        </span>
        {move || match feedback.get() {
            "" => None,
            "Copied" => Some(view! { <span class="copy-feedback" role="status">"Copied"</span> }.into_any()),
            reason => Some(view! { <span class="message-error" role="alert">{reason}</span> }.into_any()),
        }}
    }
}

pub(super) fn answer_actions(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let turn_id = row.with_untracked(|turn| turn.id.clone());
    let inspect_turn = turn_id.clone();
    let endpoint = format!("{}/turns/{turn_id}/fork", chat.base());
    let key = format!("minarbot:fork:{turn_id}");
    let finished = move || {
        row.with(|turn| {
            turn.activity
                .last_work_finished()
                .map(str::to_owned)
                .unwrap_or_else(|| turn.created.clone())
        })
    };
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    view! {
        <div class="answer-actions" role="group" aria-label="Reply actions"
            hidden=move || !row.with(|turn| matches!(turn.status.as_str(), "done" | "cancelled" | "failed" | "interrupted"))>
            {copy_action(move || row.with(|turn| turn.reply.clone().or_else(|| turn.partial.as_ref().map(|partial| partial.text.clone())).or_else(|| turn.error.clone()).unwrap_or_default()), "Copy reply")}
            <span class="chat-action-tooltip">
            <button type="button" class="k-icon-btn" aria-label="Fork from here" disabled=busy on:click=move |_| {
                if busy.get_untracked() { return }
                let Some(id) = saved(&key).or_else(uuid).filter(|id| protocol::id(id)) else { error.set("Fork recovery could not be read.".into()); return };
                if !save(&key, &id) { error.set("Fork request could not be saved.".into()); return }
                let endpoint = endpoint.clone();
                let key = key.clone();
                busy.set(true);
                leptos::task::spawn_local(async move {
                    match post::<Thread>(&endpoint, &serde_json::json!({"id": id}).to_string()).await {
                        Ok(thread) if protocol::id(&thread.agent) && protocol::id(&thread.id) => {
                            let _ = remove(&key);
                            crate::router::open(&chat.page(&format!("/agents/{}/conversations/{}", thread.agent, thread.id)));
                        }
                        Ok(_) => { error.try_set("Fork response was invalid.".into()); }
                        Err(reason) => { error.try_set(reason.message); }
                    }
                    busy.try_set(false);
                });
            }><span class="appearance-icon" inner_html=icons.fork.clone()></span></button>
            <span class="k-tooltip" role="tooltip">"Fork from here"</span>
            </span>
            <span class="chat-action-tooltip">
            <button type="button" class="k-icon-btn" aria-label="Inspect run"
                on:click=move |_| chat.inspect(inspect_turn.clone())>
                <span class="appearance-icon" inner_html=icons.inspect.clone()></span>
            </button>
            <span class="k-tooltip" role="tooltip">"Inspect run"</span>
            </span>
            <time class="message-time" datetime=finished>{move || message_time(&finished())}</time>
            {move || (!error.with(String::is_empty)).then(|| view! { <span class="message-error" role="alert">{error}</span> })}
        </div>
    }
}

fn delegation_links(chat: Chat, turn: &Turn) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for entry in &turn.exchanges {
        let settled = entry["settled"].as_i64().unwrap_or(0) != 0;
        let status = entry["status"].as_str().unwrap_or_default();
        let needs_you = entry["needsYou"].as_bool().unwrap_or(false);
        let active_child = !settled
            || matches!(status, "queued" | "running" | "waiting")
            || needs_you;
        if !active_child {
            continue;
        }
        let agent = entry["deliveryAgent"]
            .as_str()
            .or_else(|| entry["agent"].as_str())
            .filter(|id| protocol::id(id));
        let thread = entry["deliveryThread"]
            .as_str()
            .or_else(|| entry["thread"].as_str())
            .filter(|id| protocol::id(id));
        let Some((agent, thread)) = agent.zip(thread) else {
            continue;
        };
        let name = entry["name"].as_str().unwrap_or("Agent").to_owned();
        let href = chat.page(&format!("/agents/{agent}/conversations/{thread}"));
        if !out
            .iter()
            .any(|(_, existing, _): &(String, String, bool)| existing == &href)
        {
            out.push((name, href, needs_you));
        }
    }
    out
}

pub(super) fn turn_view(
    chat: Chat,
    row: RwSignal<Turn>,
    id: String,
    latest: Memo<bool>,
) -> impl IntoView {
    if let Some(report) = row.with_untracked(|turn| turn.routine_report.clone()) {
        return view! {
            <article class="turn-block" class:is-latest=move || latest.get() id=format!("turn-{id}") tabindex="0">
                {routines::report(chat, row, report)}
            </article>
        }.into_any();
    }
    let inspect_id = id.clone();
    let room_root = move || {
        row.with(|turn| {
            turn.room
                .as_ref()
                .is_some_and(|room| room["root"] == turn.id)
        })
    };
    let icons = use_context::<Icons>().unwrap_or_default();
    let now = RwSignal::new(js_sys::Date::now());
    Effect::new(move |_| {
        if row.with(Turn::live_activity) {
            let interval = set_interval_with_handle(
                move || now.set(js_sys::Date::now()),
                Duration::from_secs(1),
            )
            .ok();
            on_cleanup(move || {
                if let Some(interval) = interval {
                    interval.clear();
                }
            });
        }
    });
    let base = chat.base();
    let text_base = base.clone();
    let streaming = Memo::new(move |_| row.with(|turn| turn.reply.is_none() && turn.streaming()));
    let label = move || {
        if streaming.get() {
            "Streaming answer"
        } else {
            "Agent reply"
        }
    };
    let working = move || row.with(|turn| turn.status == "running" && turn.live_activity());
    let failed = move || row.with(|turn| matches!(turn.status.as_str(), "failed" | "interrupted"));
    let inspect = move |_| chat.inspect(inspect_id.clone());
    let inspect_icon = StoredValue::new(icons.inspect.clone());
    let inspect = Callback::new(inspect);
    let chevron = StoredValue::new(icons.chevron.clone());
    let computer_wait = Memo::new(move |_| {
        row.with(|turn| {
            let wait = turn.computer_wait.clone()?;
            if !protocol::id(&turn.agent) {
                return None;
            }
            let name = turn
                .agent_name
                .clone()
                .unwrap_or_else(|| chat.config.with_value(|config| config.name.clone()));
            Some((wait, turn.agent.clone(), name))
        })
    });
    let timeline = Memo::new(move |_| {
        if room_root() {
            return Vec::new();
        }
        row.with(timeline::build)
    });
    let has_work_groups = Memo::new(move |_| {
        timeline.with(|blocks| {
            blocks
                .iter()
                .any(|block| matches!(block, timeline::TimelineBlock::Work(_)))
        })
    });
    let timeline_keys = Memo::new(move |_| {
        timeline.with(|blocks| {
            blocks
                .iter()
                .filter(|block| !matches!(block, timeline::TimelineBlock::Commentary(c) if c.is_final))
                .map(timeline::TimelineBlock::key)
                .collect::<Vec<_>>()
        })
    });
    let answer = Memo::new(move |_| {
        if room_root() {
            return String::new();
        }
        timeline.with(|blocks| {
            blocks
                .iter()
                .rev()
                .find_map(|block| match block {
                    timeline::TimelineBlock::Commentary(c) if c.is_final => Some(c.text.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        })
    });
    let outputs = Memo::new(move |_| row.with(|turn| turn.generated.clone()));
    let blocks = Memo::new(move |_| {
        answer.with(|text| {
            if !outputs.with(Vec::is_empty) {
                return vec![(0, text.clone())];
            }
            markdown_blocks(text)
                .into_iter()
                .enumerate()
                .collect::<Vec<_>>()
        })
    });
    let prompt = Memo::new(move |_| row.with(|turn| turn.text.clone()));
    let joined = id.clone();
    let added = Memo::new(move |_| {
        chat.turns.with(|rows| {
            rows.iter()
                .flatten()
                .filter(|turn| {
                    turn.delivered_steer() && turn.dispatch_target.as_ref() == Some(&joined)
                })
                .map(|turn| (turn.id.clone(), turn.text.clone(), turn.created.clone()))
                .collect::<Vec<_>>()
        })
    });
    view! {
        <article class="turn-block" class:is-latest=move || latest.get() id=format!("turn-{id}") tabindex="0"
            on:keydown=move |event| {
                if !matches!(event.key().as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End")
                    || event.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                        .is_some_and(|target| target.closest("input,textarea,select,[contenteditable=true],[role=menu],[role=dialog],[role=listbox],dialog").ok().flatten().is_some())
                { return; }
                let Some(article) = event.current_target().and_then(|target| target.dyn_into::<web_sys::HtmlElement>().ok()) else { return; };
                let Ok(actions) = article.query_selector_all("button:not(:disabled),a[href],input:not(:disabled),textarea:not(:disabled),select:not(:disabled),[contenteditable=true],summary") else { return; };
                let actions = (0..actions.length()).filter_map(|index| actions.item(index))
                    .filter_map(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
                    .filter(|node| node.get_bounding_client_rect().width() > 0.0 && window().get_computed_style(node).ok().flatten().is_none_or(|style| style.get_property_value("visibility").ok().as_deref() != Some("hidden")))
                    .collect::<Vec<_>>();
                if actions.is_empty() { return; }
                event.prevent_default();
                let current = document().active_element().and_then(|node| actions.iter().position(|action| action.is_same_node(Some(&node))));
                let next = match event.key().as_str() {
                    "Home" => 0,
                    "End" => actions.len() - 1,
                    "ArrowRight" => current.map_or(0, |index| (index + 1) % actions.len()),
                    _ => current.map_or(actions.len() - 1, |index| (index + actions.len() - 1) % actions.len()),
                };
                let _ = actions[next].focus();
            }>
            <div class="human-message" tabindex="-1" aria-label="Your message"
                hidden=move || row.with(|turn| turn.goal_continuation)>
                <div class="human-bubble message-plain" hidden=move || prompt.with(|text| text.trim().is_empty())>{prompt}</div>
                {move || row.with(|turn| turn.files.iter().filter(|file| !file.deleted).cloned().map(|file| attachment(file, base.clone())).collect_view())}
                <div class="turn-meta human-meta">
                    <time class="message-time" datetime=move || row.with(|turn| turn.created.clone())>{move || row.with(|turn| message_time(&turn.created))}</time>
                    {move || row.with(|turn| {
                        if let Some(name) = turn.origin.as_ref().filter(|origin| origin["kind"] == "peer").and_then(|origin| origin["name"].as_str()) {
                            Some(format!("From {name}"))
                        } else if turn.workflow_run.is_some() { Some("Workflow".to_owned()) }
                        else if turn.parent.is_some() { Some("Subtask".to_owned()) }
                        else { None }
                    }).map(|label| view! { <span class="message-origin">{label}</span> })}
                    {move || row.with(|turn| turn.parent.clone().filter(|id| protocol::id(id)).filter(|_| turn.origin.is_none())).map(|parent| {
                        let href = format!("#turn-{parent}");
                        view! { <a class="link-btn link-btn--small" href=href on:click=move |event| { event.prevent_default(); chat.focus_turn(&parent); }>"View parent task"</a> }
                    })}
                    {move || row.with(|turn| turn.origin.as_ref().and_then(|origin| history::destination(origin["agent"].as_str().unwrap_or_default(), origin["thread"].as_str(), origin["channel"].as_str()))).map(|href| chat.page(&href)).map(|href| {
                        view! { <a class="link-btn link-btn--small" href=href>"Open requester conversation"</a> }
                    })}
                    {copy_action(move || row.with_untracked(|turn| turn.text.clone()), "Copy message")}
                </div>
            </div>
            <For each=move || added.get() key=|(id, ..)| id.clone()
                children=move |(_, text, created)| {
                    let copy = text.clone();
                    view! {
                        <div class="human-message" tabindex="-1" aria-label="Added while replying">
                            <div class="human-bubble message-plain">{text}</div>
                            <div class="turn-meta human-meta">
                                <time class="message-time" datetime=created.clone()>{message_time(&created)}</time>
                                <span class="message-origin">"Added while replying"</span>
                                {copy_action(move || copy.clone(), "Copy message")}
                            </div>
                        </div>
                    }
                } />
            <Show when=move || row.with(|turn| turn.goal_continuation)>
                <p class="message-muted goal-continuation">"Goal continued"</p>
            </Show>
            <Show when=room_root>{rooms::discussion(chat, row)}</Show>
            <div class="agent-message" hidden=room_root>
                <div class="message-column">
                    <div class="agent-identity" hidden=move || chat.config.with_value(|config| !config.channel || config.members.len() < 2)>
                        <strong class="message-name">{move || row.with(|turn| turn.agent_name.clone()).unwrap_or_else(|| chat.config.with_value(|c| c.name.clone()))}</strong>
                    </div>
                    <Show when=move || !has_work_groups.get()>
                        <div class="turn-activity">
                            <div class="turn-activity__header">
                                <span class="activity-label">
                                    <span class="activity-working" aria-hidden="true" hidden=move || !working()></span>
                                    {move || row.with(|turn| activity_label(turn, now.get()))}
                                </span>
                                <button type="button" class="link-btn link-btn--small turn-activity__inspect" aria-label="Inspect run" hidden=move || !failed() on:click=move |event| inspect.run(event)>"Inspect"</button>
                            </div>
                            <button type="button" class="link-btn link-btn--small conversation-inspect" aria-label="Inspect run" title="Inspect run"
                                hidden=failed on:click=move |event| inspect.run(event)>
                                <span class="appearance-icon" inner_html=inspect_icon.get_value()></span>
                            </button>
                        </div>
                    </Show>
                    {render_timeline_scoped(timeline, timeline_keys, row, now, Some((inspect, inspect_icon)), chevron, text_base.clone(), Signal::from(chat.workspace_connected))}
                    <div class="message-body" hidden=move || answer.with(String::is_empty) && outputs.with(Vec::is_empty) && row.with(|turn| turn.html.is_empty() && turn.apps.is_empty() && turn.components.is_empty() && turn.error.is_none() && turn.dispatch_label.is_none() && turn.approval_subject().is_none() && turn.events.is_empty() && turn.waiting_for.is_none())>
                        {panels::rich_replies(chat, row)}
                        {move || row.with(|turn| (turn.dispatch_mode.as_deref() == Some("steer") && turn.active())
                            .then_some(turn.dispatch_label.clone()).flatten().map(|text| (text, turn.dispatch_target.clone()))).map(|(text, target)| view! {
                            <p class="dispatch-receipt">{text}{target.filter(|id| protocol::id(id)).map(|id| view! {
                                " · "<button type="button" class="link-btn link-btn--small" on:click=move |_| chat.focus_turn(&id)>"View target turn"</button>
                            })}</p>
                        })}
                        <div aria-label=label hidden=move || answer.with(String::is_empty) && outputs.with(Vec::is_empty)>
                            <div class="legacy stream-markdown">
                                <For each=move || blocks.get() key=|(index, block): &(usize, String)| (*index, block.clone())
                                    children=move |(_, block)| {
                                        let scope = text_base.clone();
                                        view! { <div class="markdown" inner_html=move || markdown_reply_scoped(&block, &scope, serde_json::to_string(&outputs.get()).ok().as_deref(), chat.workspace_connected.get())></div> }
                                    } />
                            </div>
                            <span class="stream-caret" aria-hidden="true" hidden=move || !streaming.get()></span>
                        </div>
                        {move || row.with(|turn| {
                            if let Some(error) = turn.error.clone().filter(|_| turn.status != "cancelled") {
                                let show_inspect = has_work_groups.get();
                                view! {
                                    <div class="message-error-row">
                                        <p class="message-error"><span class="appearance-icon" inner_html=icons.alert.clone()></span>{error}</p>
                                        {show_inspect.then(|| view! {
                                            <button type="button" class="link-btn link-btn--small turn-activity__inspect" aria-label="Inspect run" on:click=move |event| inspect.run(event)>"Inspect"</button>
                                        })}
                                    </div>
                                }.into_any()
                            } else if let Some(subject) = turn.approval_subject() {
                                match subject {
                                    "form" => None::<AnyView>.into_any(),
                                    "surface" => Some(view! { <p class="message-muted"><span>"Complete the card to continue."</span></p> }).into_any(),
                                    subject => Some(view! { <p class="message-muted"><span>{format!("Review the {subject} to continue.")}</span></p> }).into_any(),
                                }
                            } else if turn.events.iter().any(|event| event["status"] == "waiting") {
                                view! { <p class="message-muted"><span>"Waiting for a signed event."</span></p> }.into_any()
                            } else if turn.waiting_for.is_some() {
                                let links = delegation_links(chat, turn);
                                view! {
                                    <div class="delegation-wait-note">
                                        <span class="message-muted">{if links.is_empty() { "Waiting for child task results." } else { "Waiting for delegation:" }}</span>
                                        {links.into_iter().map(|(name, href, needs_you)| view! {
                                            <span class="delegation-wait-item">
                                                <a class="link-btn link-btn--small" href=href>{format!("Open {name} task")}</a>
                                                {needs_you.then(|| view! { <span class="k-badge k-badge--warn">"Needs approval"</span> })}
                                            </span>
                                        }).collect_view()}
                                    </div>
                                }.into_any()
                            } else {
                                None::<AnyView>.into_any()
                            }
                        })}
                    </div>
                    {move || row.with(|turn| {
                        let subject = turn.approval_subject();
                        let user_card = matches!(subject, Some("form" | "surface"));
                        let label = if turn.active() && subject == Some("surface") { "Waiting for your response" }
                            else if turn.active() && subject == Some("form") { "Waiting for your input" }
                            else if turn.active() && subject.is_some() { "Waiting for approval" }
                            else if turn.active() && turn.waiting_for_answer() { "Waiting for your answer" }
                            else if turn.active() && turn.waiting_for.is_some() { "Waiting for delegation" }
                            else if turn.active() && turn.paused != 0 { "Paused" }
                            else if turn.routing.as_deref() == Some("pending") && turn.status == "running" { "Selecting recipient" }
                            else if turn.routing.as_deref() == Some("clarify") { "Needs clarification" }
                            else if turn.routing.as_deref() == Some("none") { "No task needed" }
                            else if turn.waiting_for.is_some() && turn.status == "queued" { "Waiting for delegation" }
                            else { "" };
                        let text = match (label, turn.activity.fallback_model.is_some()) {
                            ("", true) if turn.status == "done" => "Done · Fallback model used".into(),
                            ("", true) => "Fallback model used".into(),
                            (_, true) => format!("{label} · Fallback model used"),
                            (_, false) => label.into(),
                        };
                        (!label.is_empty() || turn.activity.fallback_model.is_some()).then(|| view! {
                            <div class="turn-meta agent-meta"><span class="turn-status" class:is-attention=user_card || turn.waiting_for_answer() || turn.paused != 0
                                class:is-working=subject.is_some() && !user_card><i aria-hidden="true"></i>{text}</span></div>
                        })
                    })}
                    {move || computer_wait.get().map(|(wait, agent, name)| panels::computer_request(agent, name, wait))}
                    {panels::exchanges(chat, row)}
                    {message_actions::events(chat, row)}
                    {history::coordination(chat, row)}
                    {history::guidance(chat, row)}
                    {controls::turn_controls(chat, row, false)}
                </div>
            </div>
        </article>
    }.into_any()
}

struct StepRow {
    title: String,
    summary: Option<String>,
    state: Option<&'static str>,
    failed: bool,
    count: usize,
}

fn coalesce_steps(steps: &[timeline::TimelineStep]) -> Vec<StepRow> {
    let mut rows: Vec<StepRow> = Vec::with_capacity(steps.len());
    for step in steps {
        let is_wait = step.title.eq_ignore_ascii_case("wait task");
        if is_wait {
            if let Some(last) = rows.last_mut().filter(|last| {
                last.title.eq_ignore_ascii_case("wait task")
                    && last.summary == step.summary
                    && last.state == step.state
                    && last.failed == step.failed
            }) {
                last.count += 1;
                continue;
            }
        }
        rows.push(StepRow {
            title: step.title.clone(),
            summary: step.summary.clone(),
            state: step.state,
            failed: step.failed,
            count: 1,
        });
    }
    rows
}

pub(super) fn render_timeline(
    timeline: Memo<Vec<timeline::TimelineBlock>>,
    keys: Memo<Vec<String>>,
    row: RwSignal<Turn>,
    now: RwSignal<f64>,
    inspect: Option<(Callback<web_sys::MouseEvent>, StoredValue<String>)>,
    chevron: StoredValue<String>,
    scope: String,
) -> impl IntoView {
    render_timeline_scoped(
        timeline,
        keys,
        row,
        now,
        inspect,
        chevron,
        scope,
        Signal::stored(true),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_timeline_scoped(
    timeline: Memo<Vec<timeline::TimelineBlock>>,
    keys: Memo<Vec<String>>,
    row: RwSignal<Turn>,
    now: RwSignal<f64>,
    inspect: Option<(Callback<web_sys::MouseEvent>, StoredValue<String>)>,
    chevron: StoredValue<String>,
    scope: String,
    workspace_connected: Signal<bool>,
) -> impl IntoView {
    let first_work_key = move || {
        timeline.with(|blocks| {
            blocks
                .iter()
                .find_map(|block| matches!(block, timeline::TimelineBlock::Work(_)).then(|| block.key()))
        })
    };
    let last_work_key = move || {
        timeline.with(|blocks| {
            blocks
                .iter()
                .rev()
                .find_map(|block| matches!(block, timeline::TimelineBlock::Work(_)).then(|| block.key()))
        })
    };
    view! {
        <div class="turn-timeline" hidden=move || keys.with(Vec::is_empty)>
            <For each=move || keys.get() key=|key| key.clone()
                children=move |key| {
                    if key.starts_with("work:") {
                        let work_key = StoredValue::new(key);
                        let with_group = move |f: &dyn Fn(&timeline::WorkGroup) -> String| {
                            let wk = work_key.get_value();
                            timeline.with(|blocks| {
                                blocks
                                    .iter()
                                    .find_map(|block| match block {
                                        timeline::TimelineBlock::Work(g) if block.key() == wk => {
                                            Some(f(g))
                                        }
                                        _ => None,
                                    })
                                    .unwrap_or_default()
                            })
                        };
                        let live_group = move || {
                            let wk = work_key.get_value();
                            timeline.with(|blocks| {
                                blocks.iter().any(|block| {
                                    matches!(
                                        block,
                                        timeline::TimelineBlock::Work(g)
                                            if block.key() == wk
                                                && g.live
                                                && row.with(|turn| turn.status == "running" && turn.live_activity())
                                    )
                                })
                            })
                        };
                        let steps_view = move || {
                            let wk = work_key.get_value();
                            timeline.with(|blocks| {
                                blocks.iter().find_map(|block| match block {
                                    timeline::TimelineBlock::Work(g) if block.key() == wk => Some(
                                        coalesce_steps(&g.steps)
                                            .into_iter()
                                            .map(|step| {
                                                let heading = if step.count > 1 {
                                                    format!("{} (×{})", step.title, step.count)
                                                } else {
                                                    step.title.clone()
                                                };
                                                let summary = step
                                                    .summary
                                                    .filter(|s| !s.trim().is_empty() && s.trim() != step.title.trim());
                                                let state = step.state;
                                                let state_kind = match state {
                                                    Some("Failed" | "Declined") => "failed",
                                                    Some("Waiting" | "Interrupted" | "Stopped") => "warn",
                                                    Some("Running") => "running",
                                                    _ => "ok",
                                                };
                                                view! {
                                                    <li class="timeline-step" class:is-failed=step.failed>
                                                        <span class="timeline-step__title">{heading}</span>
                                                        {summary.map(|summary| {
                                                            let full = summary.clone();
                                                            view! {
                                                                <span class="timeline-step__summary" title=full>{summary}</span>
                                                            }
                                                        })}
                                                        {state.map(|state| view! {
                                                            <span class="timeline-step__state" data-state=state_kind>{state}</span>
                                                        })}
                                                    </li>
                                                }
                                            })
                                            .collect_view(),
                                    ),
                                    _ => None,
                                })
                            })
                        };
                        view! {
                            <div class="turn-activity timeline-work-row">
                                <details class="turn-activity__details timeline-work">
                                    <summary class="turn-activity__header" role="button">
                                        <span class="k-collapsible__trigger">
                                            <span class="activity-label">
                                                <span class="activity-working" aria-hidden="true" hidden=move || !live_group()></span>
                                                {move || with_group(&|g| {
                                                    let is_last = last_work_key().as_deref() == Some(work_key.get_value().as_str());
                                                    row.with(|turn| timeline::group_label(turn, g, is_last, now.get()))
                                                })}
                                            </span>
                                            <span class="appearance-icon k-collapsible__chev" inner_html=chevron.get_value()></span>
                                        </span>
                                    </summary>
                                    <ol class="activity-list" aria-label="Turn activity">
                                        {steps_view}
                                    </ol>
                                </details>
                                {inspect.map(|(inspect_cb, inspect_icon)| {
                                    view! {
                                        <button type="button" class="link-btn link-btn--small conversation-inspect" aria-label="Inspect run" title="Inspect run"
                                            hidden=move || {
                                                let wk = work_key.get_value();
                                                first_work_key().as_deref() != Some(wk.as_str())
                                                    && last_work_key().as_deref() != Some(wk.as_str())
                                            }
                                            on:click=move |event| inspect_cb.run(event)>
                                            <span class="appearance-icon" inner_html=inspect_icon.get_value()></span>
                                        </button>
                                    }
                                })}
                            </div>
                        }.into_any()
                    } else {
                        let comment_key = key.clone();
                        let scope = scope.clone();
                        let text = move || {
                            let connected = workspace_connected.get();
                            timeline.with(|blocks| {
                                blocks
                                    .iter()
                                    .find_map(|block| match block {
                                        timeline::TimelineBlock::Commentary(c)
                                            if block.key() == comment_key =>
                                        {
                                            Some(markdown_reply_scoped(&c.text, &scope, None, connected))
                                        }
                                        _ => None,
                                    })
                                    .unwrap_or_default()
                            })
                        };
                        let caret_key = key.clone();
                        let streaming = move || {
                            timeline.with(|blocks| {
                                blocks.iter().any(|block| {
                                    matches!(
                                        block,
                                        timeline::TimelineBlock::Commentary(c)
                                            if block.key() == caret_key && c.streaming
                                    )
                                })
                            })
                        };
                        view! {
                            <div class="timeline-commentary">
                                <div class="legacy stream-markdown">
                                    <div class="markdown" inner_html=text></div>
                                </div>
                                <span class="stream-caret" aria-hidden="true" hidden=move || !streaming()></span>
                            </div>
                        }.into_any()
                    }
                } />
        </div>
    }
}
