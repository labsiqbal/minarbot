use super::*;
use find_ranges::{clear_matches, find_matches, select_match};

pub(super) fn focus_element(selector: &str) {
    if let Some(node) = document()
        .query_selector(selector)
        .ok()
        .flatten()
        .and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = node.focus();
    }
}

pub(super) fn destination(agent: &str, thread: Option<&str>, room: Option<&str>) -> Option<String> {
    if let Some(room) = room {
        return protocol::id(room).then(|| format!("/rooms/{room}"));
    }
    if !protocol::id(agent) {
        return None;
    }
    match thread {
        Some(thread) if protocol::id(thread) => {
            Some(format!("/agents/{agent}/conversations/{thread}"))
        }
        None => Some(format!("/agents/{agent}")),
        _ => None,
    }
}

pub(super) fn date(value: f64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(value))
        .to_locale_string("en-US", &wasm_bindgen::JsValue::UNDEFINED)
        .into()
}

#[derive(Clone, Deserialize)]
struct ForkContext {
    summary: Option<String>,
    inherited: Option<String>,
    turns: Vec<InheritedTurn>,
}

#[derive(Clone, Deserialize)]
struct InheritedTurn {
    text: String,
    reply: Option<String>,
}

fn inherited(
    context: ForkContext,
    base: &str,
    workspace_connected: Signal<bool>,
    workspace_root: Signal<Option<String>>,
    depth: u8,
) -> AnyView {
    let earlier = context
        .inherited
        .filter(|_| depth < 8)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .map(|value| inherited(value, base, workspace_connected, workspace_root, depth + 1));
    view! {
        <section class="fork-history" aria-label="Inherited messages">
            {earlier}
            {context.summary.map(|text| view! { <div class="message-body legacy">{turn::body_reply_scoped(text, base.into(), workspace_connected, workspace_root)}</div> })}
            {context.turns.into_iter().map(|turn| view! {
                <div class="turn-block">
                    <div class="human-message" tabindex="-1" aria-label="Your message">
                        {(!turn.text.trim().is_empty()).then(|| view! { <div class="human-bubble message-plain">{turn.text}</div> })}
                        <div class="turn-meta human-meta"></div>
                    </div>
                    {turn.reply.filter(|text| !text.is_empty()).map(|text| view! { <div class="agent-message message-body legacy">{turn::body_reply_scoped(text, base.into(), workspace_connected, workspace_root)}</div> })}
                </div>
            }).collect_view()}
        </section>
    }.into_any()
}

pub(super) fn fork(chat: Chat) -> impl IntoView {
    let Some(thread) = chat.config.with_value(|config| config.thread.clone()) else {
        return ().into_any();
    };
    let Some(origin) = thread.fork else {
        return ().into_any();
    };
    let endpoint = StoredValue::new(chat.api(&format!("/api/threads/{}/fork-context", thread.id)));
    let context = RwSignal::new(None::<ForkContext>);
    let error = RwSignal::new(String::new());
    let load = move || {
        error.set(String::new());
        let path = endpoint.get_value();
        leptos::task::spawn_local(async move {
            match get::<Option<ForkContext>>(&path).await {
                Ok(value) => {
                    context.try_set(value);
                }
                Err(reason) => {
                    error.try_set(reason.message);
                }
            }
        });
    };
    load();
    let href = destination(
        &origin.source_agent,
        (origin.source_kind == "thread").then_some(origin.source_id.as_str()),
        (origin.source_kind == "channel").then_some(origin.source_id.as_str()),
    )
    .map(|path| chat.page(&path))
    .filter(|_| protocol::id(&origin.cutoff_turn))
    .map(|path| format!("{path}?focus={}", origin.cutoff_turn));
    view! {
        {move || context.get().map(|value| inherited(value, &chat.base(), Signal::from(chat.workspace_connected), Signal::from(chat.workspace_root), 0))}
        <div class="fork-origin" aria-label="Fork origin" title=date(js_sys::Date::parse(&origin.created))>
            <span>"Forked from " {if let Some(href) = href {
                view! { <a class="link-btn" href=href>{origin.source_name}</a> }.into_any()
            } else { origin.source_name.into_any() }}</span>
        </div>
        <p role="status" hidden=move || context.with(Option::is_some) || !error.with(String::is_empty)>"Loading inherited messages…"</p>
        <div hidden=move || error.with(String::is_empty)>
            <span class="message-error" role="alert">{error}</span>
            <button type="button" class="link-btn" on:click=move |_| load()>"Retry inherited messages"</button>
        </div>
    }.into_any()
}

#[derive(Clone, Deserialize)]
struct SearchResults {
    items: Vec<SearchHit>,
}

#[derive(Clone, Deserialize)]
struct SearchHit {
    unit: SearchUnit,
}

#[derive(Clone, Deserialize)]
struct SearchUnit {
    text: String,
    source: Value,
}

fn strip_markdown_snippet(text: &str) -> String {
    let mut cleaned = Vec::new();
    for raw_line in text.lines() {
        let mut line = raw_line.trim();
        if line.starts_with("```") {
            continue;
        }
        while let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        }
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        if hashes > 0 && line.as_bytes().get(hashes) == Some(&b' ') {
            line = line[hashes..].trim_start();
        }
        for prefix in ["- [x] ", "- [X] ", "- [ ] ", "- ", "* ", "+ "] {
            if let Some(rest) = line.strip_prefix(prefix) {
                line = rest.trim_start();
                break;
            }
        }
        if !line.is_empty() {
            cleaned.push(strip_inline_markdown(line));
        }
    }
    let joined = cleaned
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        joined
    }
}

fn strip_inline_markdown(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close_bracket = i + 1 + close_bracket;
                if chars.get(close_bracket + 1) == Some(&'(') {
                    if let Some(close_paren) =
                        chars[close_bracket + 2..].iter().position(|&c| c == ')')
                    {
                        let label: String = chars[i + 1..close_bracket].iter().collect();
                        out.push_str(&strip_inline_markdown(&label));
                        i = close_bracket + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        if matches!(chars[i], '`' | '*') {
            i += 1;
            continue;
        }
        if chars[i] == '~' && chars.get(i + 1) == Some(&'~') {
            i += 2;
            continue;
        }
        if chars[i] == '_' && chars.get(i + 1) == Some(&'_') {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub(super) fn search_all(chat: Chat, dialog: NodeRef<leptos::html::Dialog>) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let results = RwSignal::new(None::<Vec<SearchHit>>);
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let agent = StoredValue::new(
        chat.config
            .with_value(|config| config.agent.as_ref().map(|agent| agent.id.clone())),
    );
    let icons = use_context::<Icons>().unwrap_or_default();
    view! {
        <dialog class="k-dialog k-dialog--lg workspace-dialog" node_ref=dialog aria-labelledby="history-search-title">
            <div class="k-dialog__head">
                <h2 class="k-dialog__title" id="history-search-title">"Search chat history"</h2>
                <form method="dialog"><button type="submit" class="k-icon-btn" aria-label="Close"><span class="appearance-icon" inner_html=icons.close></span></button></form>
            </div>
            <div class="k-dialog__body k-stack">
                <form class="k-inline" role="search" on:submit=move |event| {
                    event.prevent_default();
                    let text = query.get_untracked();
                    if text.trim().is_empty() || busy.get_untracked() { return; }
                    let Ok(params) = web_sys::UrlSearchParams::new() else { return; };
                    params.set("q", text.trim());
                    let base = agent.with_value(|agent| agent.as_ref().map_or_else(|| chat.base(), |id| chat.api(&format!("/api/agents/{id}"))));
                    let path = format!("{base}/history/search?{}", params.to_string().as_string().unwrap_or_default());
                    results.set(None);
                    error.set(String::new());
                    busy.set(true);
                    leptos::task::spawn_local(async move {
                        match get::<SearchResults>(&path).await {
                            Ok(value) => { results.try_set(Some(value.items)); }
                            Err(reason) => { error.try_set(reason.message); }
                        }
                        busy.try_set(false);
                    });
                }>
                    <input type="search" class="k-input" aria-label="Search chat history" maxlength="200" required autofocus
                        prop:value=query on:input=move |event| query.set(event_target_value(&event)) />
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=busy>"Search"</button>
                </form>
                <p role="status" hidden=move || !busy.get()>"Searching…"</p>
                <p role="alert" class="message-error" hidden=move || error.with(String::is_empty)>{error}</p>
                {move || results.get().map(|hits| if hits.is_empty() {
                    view! { <p role="status" class="k-field__hint">"No matching messages"</p> }.into_any()
                } else {
                    view! { <ul class="k-stack chat-search-results">{hits.into_iter().map(|hit| {
                        let source = hit.unit.source;
                        let snippet = strip_markdown_snippet(&hit.unit.text);
                        let href = agent.with_value(|agent| {
                            let turn = source["id"].as_str().filter(|id| protocol::id(id))?;
                            let path = destination(
                                source["agent"].as_str().or(agent.as_deref()).unwrap_or_default(),
                                source["thread"].as_str(),
                                source["channel"].as_str(),
                            )
                            .map(|path| chat.page(&path))
                            .or_else(|| {
                                chat.config
                                    .with_value(|config| {
                                        config
                                            .channel
                                            .then(|| config.room.as_ref().map(|r| r.id.clone()))
                                            .flatten()
                                    })
                                    .map(|id| chat.page(&format!("/rooms/{id}")))
                            })?;
                            Some(format!("{path}?focus={turn}"))
                        });
                        view! { <li>{if let Some(href) = href {
                            view! { <a class="k-link" href=href>{snippet}</a> }.into_any()
                        } else { snippet.into_any() }}</li> }
                    }).collect_view()}</ul> }.into_any()
                })}
            </div>
        </dialog>
    }
}

/// What Find in the conversation found: every matching turn counted, the
/// newest ones listed first, older ones loaded as the owner goes back.
#[derive(Clone, Deserialize)]
struct Found {
    count: usize,
    matches: Vec<Match>,
    more: bool,
}

#[derive(Clone, Deserialize)]
struct Match {
    id: String,
    seq: u64,
    /// The history page that shows the match, or none for the latest one.
    page: Option<u64>,
}

/// Find in conversation. The server finds the matching turns, so a long
/// conversation costs no more than a short one; going to a match loads the
/// page of history around it, where its text is highlighted.
pub(super) fn find(
    chat: Chat,
    viewport: NodeRef<leptos::html::Section>,
    follow: RwSignal<bool>,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let input = NodeRef::<leptos::html::Input>::new();
    let found = RwSignal::new(None::<Found>);
    // The match shown: 0 is the newest.
    let index = RwSignal::new(0_usize);
    let target = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    // Each query asks anew; answers to an older one are dropped.
    let asked = StoredValue::new(0_u64);
    // The match the transcript last scrolled to.
    let shown = StoredValue::new(None::<String>);
    let show = move |at: usize| {
        let Some(found) = found.with_untracked(|found| {
            found
                .as_ref()
                .and_then(|found| found.matches.get(at).cloned())
        }) else {
            return;
        };
        index.set(at);
        follow.set(false);
        shown.set_value(None);
        target.set(Some(found.id));
        let page = found.page.into_iter().collect::<Vec<_>>();
        if chat.history.with_untracked(|pages| *pages != page) {
            chat.turns.set(None);
            chat.history.set(page);
        }
    };
    let load = move |query: String, before: Option<u64>| {
        let generation = asked.get_value();
        let Ok(params) = web_sys::UrlSearchParams::new() else {
            return;
        };
        params.set("q", &query);
        if let Some(before) = before {
            params.set("before", &before.to_string());
        }
        let path = format!(
            "{}/turns/find?{}",
            chat.base(),
            params.to_string().as_string().unwrap_or_default()
        );
        busy.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            let result = get::<Found>(&path).await;
            if asked.try_get_value() != Some(generation) {
                return;
            }
            busy.try_set(false);
            match result {
                Ok(page) => {
                    let next = found
                        .with_untracked(Option::is_some)
                        .then(|| index.get_untracked() + 1);
                    found.update(|found| match found {
                        Some(found) if before.is_some() => {
                            found.count = page.count;
                            found.more = page.more;
                            found.matches.extend(page.matches);
                        }
                        _ => *found = Some(page),
                    });
                    show(next.filter(|_| before.is_some()).unwrap_or(0));
                }
                Err(reason) => {
                    error.try_set(reason.message);
                }
            }
        });
    };
    // Moves to an older match (`true`) or a newer one.
    let step = move |older: bool| {
        if !error.with_untracked(String::is_empty) || busy.get_untracked() {
            if !busy.get_untracked() {
                asked.update_value(|value| *value += 1);
                found.set(None);
                load(chat.query.get_untracked(), None);
            }
            return;
        }
        let at = index.get_untracked();
        let (loaded, more, oldest) = found.with_untracked(|found| {
            found.as_ref().map_or((0, false, None), |found| {
                (
                    found.matches.len(),
                    found.more,
                    found.matches.last().map(|hit| hit.seq),
                )
            })
        });
        if !older {
            if at > 0 {
                show(at - 1);
            }
        } else if at + 1 < loaded {
            show(at + 1);
        } else if more {
            load(chat.query.get_untracked(), oldest);
        }
    };
    Effect::new(move |_| {
        if chat.finding.get() {
            request_animation_frame(move || {
                if let Some(input) = input.try_get_untracked().flatten() {
                    let _ = input.focus();
                }
            });
        } else {
            clear_matches();
        }
    });
    // Asks the server once typing pauses.
    Effect::new(move |_| {
        let query = chat.query.get();
        let finding = chat.finding.get();
        asked.update_value(|value| *value += 1);
        let generation = asked.get_value();
        found.set(None);
        target.set(None);
        index.set(0);
        busy.set(false);
        error.set(String::new());
        if !finding || query.trim().is_empty() {
            return;
        }
        set_timeout(
            move || {
                if asked.try_get_value() == Some(generation) {
                    load(query, None);
                }
            },
            Duration::from_millis(250),
        );
    });
    // Highlights the query in the turns on screen and brings the match's
    // turn into view once its page has loaded.
    Effect::new(move |_| {
        chat.turns.track();
        let id = target.get();
        let query = chat.query.get_untracked();
        request_animation_frame(move || {
            if chat.finding.try_get_untracked() != Some(true) {
                return;
            }
            let (Some(id), Some(view)) = (id, viewport.get_untracked()) else {
                clear_matches();
                return;
            };
            let Some(turn) = document()
                .get_element_by_id(&format!("turn-{id}"))
                .or_else(|| document().get_element_by_id(&format!("room-reply-{id}")))
            else {
                return;
            };
            let scroll = shown.with_value(|shown| shown.as_ref() != Some(&id));
            shown.set_value(Some(id));
            let ranges = find_matches(&view, &query);
            let current = ranges.iter().find(|range| {
                range
                    .start_container()
                    .is_ok_and(|node| turn.contains(Some(&node)))
            });
            select_match(&view, current, scroll);
            if current.is_none() && scroll {
                // Its text differs on screen, as Markdown does: show the turn.
                turn.scroll_into_view();
            }
        });
    });
    on_cleanup(clear_matches);
    let close = move || {
        chat.query.set(String::new());
        chat.finding.set(false);
        focus_element("#message");
    };
    let count = move || {
        if !error.with(String::is_empty) {
            return error.get();
        }
        found.with(|found| match found {
            Some(found) if found.count > 0 => format!("{} of {}", index.get() + 1, found.count),
            _ => "0 of 0".into(),
        })
    };
    view! {
        <form class="message-find bs-root" role="search" aria-label="Find in conversation"
            hidden=move || !chat.finding.get()
            on:submit=move |event| { event.prevent_default(); step(true); }
            on:keydown=move |event| {
                if event.key() == "Escape" { event.prevent_default(); event.stop_propagation(); close(); }
                if event.key() == "Enter" && event.shift_key() && !super::controls::composing(&event) { event.prevent_default(); step(false); }
            }>
            <span class="appearance-icon" inner_html=icons.search></span>
            <input node_ref=input aria-label="Find in conversation" type="text" role="searchbox" maxlength="200"
                prop:value=chat.query on:input=move |event| chat.query.set(event_target_value(&event)) />
            <span class="message-find__count" role="status">{count}</span>
            <button type="submit" class="k-icon-btn" aria-label="Older match"
                disabled=move || found.with(|found| found.as_ref().is_none_or(|found| index.get() + 1 >= found.count))>
                <span class="appearance-icon" inner_html=icons.up></span></button>
            <button type="button" class="k-icon-btn" aria-label="Newer match" disabled=move || index.get() == 0
                on:click=move |_| step(false)><span class="appearance-icon" inner_html=icons.chevron></span></button>
            <button type="button" class="k-icon-btn" aria-label="Close search" on:click=move |_| close()><span class="appearance-icon" inner_html=icons.close></span></button>
        </form>
    }
}

pub(super) fn begin_find(chat: Chat) {
    if !chat.focus.with_untracked(String::is_empty) || !chat.history.with_untracked(Vec::is_empty) {
        chat.turns.set(None);
    }
    chat.move_focus.set(false);
    chat.history.set(Vec::new());
    chat.focus.set(String::new());
    chat.finding.set(true);
}

pub(super) fn coordination(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let actions = Memo::new(move |_| row.with(|turn| turn.coordination.clone()));
    let chevron = use_context::<Icons>().unwrap_or_default().chevron;
    view! {
        <details class="k-collapsible conversation-disclosure" hidden=move || actions.with(Vec::is_empty)>
            <summary class="k-collapsible__trigger" role="button">
                <span class="k-collapsible__title">{move || format!("Task coordination ({})", actions.with(Vec::len))}</span>
                <span class="appearance-icon k-collapsible__chev" inner_html=chevron></span>
            </summary>
            {move || actions.get().into_iter().map(|action| {
                let owner = action["owner_name"].as_str().unwrap_or("Agent");
                let target = action["target_name"].as_str().unwrap_or("Agent");
                let verb = if action["kind"] == "delegate_task" { "delegated to" } else { "reassigned to" };
                let title = format!("{owner} {verb} {target}.");
                let prompt = action["prompt"].as_str().unwrap_or_default().to_owned();
                let child = action["child"].as_str().filter(|id| protocol::id(id)).map(str::to_owned);
                view! { <div class="k-stack">
                    <div class="k-section__title">{title}</div><div class="message-plain">{prompt}</div>
                    {child.map(|id| view! { <button type="button" class="k-btn k-btn--sm k-btn--ghost" on:click=move |_| chat.focus_turn(&id)>"View subtask"</button> })}
                </div> }
            }).collect_view()}
        </details>
    }
}

pub(super) fn guidance(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let links = Memo::new(move |_| row.with(|turn| turn.activity.dispatch.clone()));
    move || {
        links.get().into_iter().filter_map(|link| {
        if link["mode"] != "steer" { return None; }
        let id = link["source_turn"].as_str().filter(|id| protocol::id(id))?.to_owned();
        Some(view! { <button type="button" class="link-btn link-btn--small" on:click=move |_| chat.focus_turn(&id)>"Guidance linked to running turn"</button> })
    }).collect_view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_raw_markdown_markers_from_search_snippets() {
        let raw = "## **Project name:** `Vela Sound`\n- [x] Ready with [brief](brief.md)";
        assert_eq!(
            strip_markdown_snippet(raw),
            "Project name: Vela Sound Ready with brief"
        );
    }
}
