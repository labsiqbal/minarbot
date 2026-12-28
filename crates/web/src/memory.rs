mod knowledge;
mod notes;

use crate::{connection_ui as ui, system::kit};
use leptos::{html, prelude::*};
use serde::Deserialize;
#[cfg(feature = "workspace")]
use wasm_bindgen::JsCast;

const TABS: [(&str, &str); 3] = [
    ("notes", "Notes"),
    ("learned", "Learned"),
    ("questions", "Standing questions"),
];

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Page<T, Cursor> {
    items: Vec<T>,
    next_after: Option<Cursor>,
}

fn params(query: &str, after: &str, kind: Option<&str>) -> String {
    let Ok(params) = web_sys::UrlSearchParams::new() else {
        return String::new();
    };
    params.append("query", query);
    if let Some(kind) = kind {
        params.append("kind", kind);
    }
    params.append("after", after);
    params.to_string().as_string().unwrap_or_default()
}

fn visible_poll<T: Send + Sync + 'static>(
    root: NodeRef<html::Div>,
    query: ui::Query<T>,
    enabled: impl Fn() -> bool + 'static,
) {
    query.poll(5000, move || {
        enabled()
            && root.get_untracked().is_some_and(|root| {
                let rect = root.get_bounding_client_rect();
                let height = window()
                    .inner_height()
                    .ok()
                    .and_then(|h| h.as_f64())
                    .unwrap_or_default();
                rect.height() > 0.0 && rect.bottom() > 0.0 && rect.top() < height
            })
    });
}

fn retry(error: RwSignal<String>, reload: Callback<()>) -> impl IntoView {
    view! {
        <Show when=move || !error.with(String::is_empty)>
            <kit::Alert tone="error" actions=kit::content(move || view! {
                <kit::Button label=kit::text("Retry") size="sm" on_click=move || reload.run(()) />
            })>{error}</kit::Alert>
        </Show>
    }
}

fn pager<Cursor: Clone + Send + Sync + 'static>(
    cursors: RwSignal<Vec<Cursor>>,
    next: Signal<Option<Cursor>>,
    locked: Signal<bool>,
    labels: (&'static str, &'static str),
    load: Callback<()>,
) -> impl IntoView {
    let icons = kit::icons();
    view! {
        <div class="k-pager" hidden=move || cursors.with(Vec::is_empty) && next.with(Option::is_none)>
            <button type="button" class="k-icon-btn" aria-label=labels.0 title=labels.0
                disabled=move || locked.get() || cursors.with(Vec::is_empty)
                on:click=move |_| { cursors.update(|items| { items.pop(); }); load.run(()); }>{kit::icon(icons.left.clone())}</button>
            <button type="button" class="k-icon-btn" aria-label=labels.1 title=labels.1
                disabled=move || locked.get() || next.with(Option::is_none)
                on:click=move |_| { if let Some(cursor) = next.get_untracked() { cursors.update(|items| items.push(cursor)); load.run(()); } }>{kit::icon(icons.right)}</button>
        </div>
    }
}

#[cfg(feature = "workspace")]
pub(crate) fn panel(
    path: String,
    channel: bool,
    archived: bool,
    close: Callback<()>,
) -> impl IntoView {
    notes_panel(path, channel, archived, close, None)
}

fn notes_panel(
    path: String,
    channel: bool,
    archived: bool,
    close: Callback<()>,
    dialog_open: Option<RwSignal<bool>>,
) -> impl IntoView {
    crate::lazy_view::load("Memory", move || {
        memory_panel(path.clone(), channel, archived, close, dialog_open)
    })
}

#[leptos::wasm_split::wasm_split(memory, wasm_split_path = leptos::wasm_split, fallible)]
fn memory_panel(
    path: String,
    channel: bool,
    archived: bool,
    close: Callback<()>,
    dialog_open: Option<RwSignal<bool>>,
) -> crate::lazy_view::ChunkView {
    let project = path.contains("/api/projects/");
    let thread = path.contains("/api/threads/");
    let path = StoredValue::new(path);
    let tab = RwSignal::new("notes");
    if let Some(open) = dialog_open {
        Effect::new(move |_| {
            if !open.get() {
                tab.set("notes");
            }
        });
    }
    let heading = NodeRef::<html::H1>::new();
    let (confirm, confirmation) = kit::confirmation();
    provide_context(confirm);
    let stored = RwSignal::new(true);
    let close = move || {
        if stored.get_untracked() {
            close.run(());
        } else {
            kit::ask(
                Some(confirm),
                "Leave and discard changes?",
                "Draft has not been saved in the browser.",
                "Leave",
                true,
                move || close.run(()),
            );
        }
    };
    if project {
        return Ok(view! {
            <div class="k-stack">
                <p class="k-field__hint">"All project members can read these notes across sections and side conversations. Pin a decision to include it in every reply. Keep credentials in Environment."</p>
                {notes::panel(path.get_value(),archived,stored,Signal::derive(||true),heading,None)}
                {confirmation}
            </div>
        }.into_any());
    }
    if dialog_open.is_none() {
        Effect::new(move |_| {
            if heading.get().is_some() {
                request_animation_frame(move || {
                    if let Some(heading) = heading.try_get().flatten() {
                        let _ = heading.focus();
                    }
                });
            }
        });
    }
    let back_label = if dialog_open.is_some() {
        "Profile"
    } else {
        "Chat"
    };
    Ok(view! {
        <div class="k-page bs-root">
            <crate::connection_ui::BackLink label=back_label click=Callback::new(move |()| close()) />
            <header class="k-page-head">
                <div class="k-page-head__text">
                    <h1 node_ref=heading tabindex="-1">"Minarbot Memory"</h1>
                    <p>{if channel { "Shared section memory" } else if thread { "Notes for this conversation only" } else { "Private agent memory" }}</p>
                </div>
            </header>
            {archived.then(|| view! { <kit::Alert>"Restore this conversation to change memory."</kit::Alert> })}
            <div class="k-tabs">
                <div class="k-tabs__list" role="tablist" aria-label="Memory views" aria-orientation="horizontal"
                    on:keydown=move |event| {
                        if !matches!(event.key().as_str(), "ArrowUp" | "ArrowDown") {
                            crate::settings::move_focus(&event, "[role=tablist]", true);
                        }
                    }>
                    {TABS.map(|(id, label)| view! {
                        <button type="button" role="tab" id=format!("memory-tab-{id}") class="k-tabs__tab"
                            data-state=move || if tab.get() == id { "active" } else { "inactive" }
                            aria-selected=move || (tab.get() == id).to_string()
                            tabindex=move || if tab.get() == id { 0 } else { -1 }
                            on:click=move |_| tab.set(id)>{label}</button>
                    }).into_iter().collect_view()}
                </div>
                <div role="tabpanel" aria-labelledby="memory-tab-notes" tabindex="-1" class="k-tabs__panel"
                    hidden=move || tab.get() != "notes">
                    {notes::panel(path.get_value(), archived, stored, Signal::derive(move || tab.get() == "notes"), heading, dialog_open)}
                </div>
                {move || {
                    let active = tab.get();
                    (active != "notes").then(|| view! {
                        <div role="tabpanel" aria-labelledby=format!("memory-tab-{active}") tabindex="-1" class="k-tabs__panel">
                            {knowledge::panel(path.get_value(), active == "questions", archived)}
                        </div>
                    })
                }}
            </div>
            {confirmation}
        </div>
    }.into_any())
}

pub(crate) fn dialog(path: String, open: RwSignal<bool>) -> impl IntoView {
    let path = StoredValue::new(path);
    let mounted = Memo::new(move |was_open| open.get() || was_open.copied().unwrap_or(false));
    let workspace = document()
        .query_selector(".leptos-workspace")
        .ok()
        .flatten();
    workspace.map(move |workspace| view! {
        <leptos::portal::Portal mount=workspace>
            <kit::Dialog id="agent-memory" title=kit::text("Minarbot Memory") open=Signal::from(open)
                size="lg" hide_header=true on_close=move || open.set(false)>
                <Show when=move || mounted.get()>
                    {notes_panel(path.get_value(), false, false, Callback::new(move |()| open.set(false)), Some(open))}
                </Show>
            </kit::Dialog>
        </leptos::portal::Portal>
    })
}

pub(crate) fn profile_resources(agent: String) -> impl IntoView {
    let open = RwSignal::new(false);
    let base = crate::machine_scope::api(&format!("/api/agents/{agent}"));
    view! {
        <button type="button" class="panel-row panel-row--link" on:click=move |_| open.set(true)>
            <ui::Icon name="brain" /><span class="panel-row__title">"Agent memory"</span><ui::Icon name="chevron-right" />
        </button>
        {dialog(format!("{base}/memory"), open)}
        {summary(format!("{base}/compaction"))}
    }
}

#[cfg(feature = "workspace")]
pub(crate) fn context_dialog(base: String, open: RwSignal<bool>) -> impl IntoView {
    view! {
        {move || open.get().then(|| crate::lazy_view::load("history summary", {
            let base = base.clone();
            move || context_view(base.clone(), open)
        }))}
    }
}

#[cfg(feature = "workspace")]
#[leptos::wasm_split::wasm_split(context, wasm_split_path = leptos::wasm_split, fallible)]
fn context_view(base: String, open: RwSignal<bool>) -> crate::lazy_view::ChunkView {
    let path = StoredValue::new(format!("{base}/compaction"));
    Ok(view! {
        <kit::Dialog id="conversation-context" title=kit::text("Conversation context") open=Signal::from(open)
            on_close=move || { open.set(false); focus_chat_menu(); }>
            {move || open.get().then(|| summary(path.get_value()))}
        </kit::Dialog>
    }.into_any())
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Summary {
    version: String,
    through: i64,
    summary: String,
    source_count: usize,
    sources: Vec<SummarySource>,
    next_after: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct SummarySource {
    id: String,
    seq: i64,
    status: String,
}

fn summary(path: String) -> impl IntoView {
    let root = NodeRef::<html::Div>::new();
    let heading = NodeRef::<html::H2>::new();
    let cursors = RwSignal::new(Vec::<i64>::new());
    let open = RwSignal::new(false);
    let disclosure = RwSignal::new(true);
    let paging = RwSignal::new(false);
    let read = ui::query::<Option<Summary>>(move || {
        let after = cursors.with_untracked(|pages| pages.last().copied().unwrap_or(0));
        format!("{path}?after={after}")
    });
    visible_poll(root, read, || true);
    let refresh_page = Callback::new(move |()| {
        paging.set(true);
        read.reload.run(());
    });
    Effect::new(move |_| {
        if !read.busy.get() && paging.get_untracked() {
            paging.set(false);
            if let Some(heading) = heading.get_untracked() {
                let _ = heading.focus();
            }
        }
    });
    let available = move || read.data.with(|data| matches!(data, Some(Some(_))));
    view! {
        <div node_ref=root class="bs-root summary-row">
            <div class="details-list-row">
                <button type="button" class="panel-row panel-row--link" hidden=move || !available()
                    on:click=move |_| { disclosure.set(true); open.set(true); }>
                    <ui::Icon name="history" /><span class="panel-row__title">"History summary"</span>
                    {kit::badge("neutral", "Up to date")}<ui::Icon name="chevron-right" />
                </button>
                <div class="panel-row" hidden=available>
                    <ui::Icon name="history" /><span class="panel-row__title">"History summary"</span>
                    {kit::badge("neutral", move || if !read.error.with(String::is_empty) { "Unavailable" } else if read.data.with(Option::is_some) { "None yet" } else { "Loading" })}
                </div>
            </div>
            {retry(read.error, read.reload)}
            <kit::Dialog id="history-summary" title=kit::text("History summary") open=Signal::from(open)
                size="lg" on_close=move || open.set(false)>
                <Show when=move || !read.error.with(String::is_empty)><kit::Alert tone="error">{read.error}</kit::Alert></Show>
            {move || read.data.get().flatten().filter(|_| read.error.with(String::is_empty)).map(|data| view! {
                    {kit::badge("neutral", format!("{} source messages · through {}", data.source_count, data.through))}
                    <pre class="k-code memory-summary" tabindex="0" role="region" aria-label="History summary">{data.summary}</pre>
                })}
                <div class="k-collapsible" hidden=move || !available() || !read.error.with(String::is_empty)>
                    <button type="button" class="k-collapsible__trigger" aria-expanded=move || disclosure.get().to_string()
                        data-state=move || if disclosure.get() { "open" } else { "closed" } on:click=move |_| disclosure.update(|open| *open = !*open)>
                        <span class="k-collapsible__title">"Source messages"</span>
                        <span class="k-collapsible__chev"><ui::Icon name="chevron-down" /></span>
                    </button>
                    <div class="k-collapsible__content" data-state=move || if disclosure.get() { "open" } else { "closed" }>
                        <h2 node_ref=heading tabindex="-1" class="k-section__title">"Source list"</h2>
                        <kit::Card>
                            {move || read.data.get().flatten().map(|data| data.sources.into_iter().map(|source| view! {
                                <div class="k-row">
                                    <div class="k-row__main">
                                        <span class="k-row__text">
                                            <span class="k-row__title">"Order "{source.seq}" · "{source.status}</span>
                                            <span class="k-row__meta"><code class="memory-text">{source.id}</code></span>
                                        </span>
                                    </div>
                                </div>
                            }).collect_view())}
                        </kit::Card>
                        {pager(cursors, Signal::derive(move || read.data.with(|data| data.as_ref().and_then(|data| data.as_ref()?.next_after))),
                            Signal::derive(move || paging.get()), ("Previous sources", "Next sources"), refresh_page)}
                    </div>
                </div>
            </kit::Dialog>
        </div>
    }
}

#[cfg(feature = "workspace")]
pub(crate) fn focus_chat_menu() {
    request_animation_frame(|| {
        if let Ok(Some(menu)) = document().query_selector(".chat__pill") {
            if let Ok(menu) = menu.dyn_into::<web_sys::HtmlElement>() {
                let _ = menu.focus();
            }
        }
    });
}
