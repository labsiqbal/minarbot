//! The Tasks tab of this machine's Chief of Staff: the work handed off from
//! the open conversation, one card per section or thread. The owner answers a
//! waiting request and reads a finished report without leaving the chat.

mod detail;
mod request;

use super::*;
use std::collections::HashSet;

pub(super) const TASKS_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3 17 2 2 4-4"/><path d="m3 7 2 2 4-4"/><path d="M13 6h8"/><path d="M13 12h8"/><path d="M13 18h8"/></svg>"#;

/// Finished cards read at first, and added by each "Show older".
const PAGE: usize = 20;
/// The server's largest list.
const MOST: usize = 1000;

/// The groups in the order they are listed.
const GROUPS: [(&str, &str); 5] = [
    ("needs_you", "Needs you"),
    ("working", "Working"),
    ("queued", "Queued"),
    ("stopped", "Failed or cancelled"),
    ("done", "Done"),
];

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Listing {
    cards: Vec<Card>,
    needs_you: usize,
    older: bool,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Card {
    id: String,
    title: String,
    project: String,
    group: String,
    status: String,
    updated: i64,
    url: Option<String>,
    steps: Vec<Step>,
    requests: Vec<Request>,
    excerpt: String,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Step {
    id: String,
    agent: String,
    summary: String,
    status: String,
    created: i64,
    finished: Option<i64>,
    fresh: bool,
    result: Option<String>,
}

/// One turn that waits for the owner, and where its answers go.
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Request {
    turn: String,
    focus: String,
    asks: Vec<String>,
    base: String,
    scope: String,
    url: String,
}

impl Listing {
    /// The list with its addresses on the chat's machine.
    fn on(mut self, chat: Chat) -> Self {
        for card in &mut self.cards {
            card.url = card.url.take().map(|url| chat.page(&url));
            for request in &mut card.requests {
                request.base = chat.api(&request.base);
                request.url = chat.page(&request.url);
            }
        }
        self
    }
}

impl Step {
    fn active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "waiting" | "queued" | "paused"
        )
    }

    /// Names this result among those opened here.
    fn unseen(&self) -> Option<String> {
        let result = self.result.as_ref().filter(|_| self.fresh)?;
        Some(format!("{}|{result}", self.id))
    }
}

/// A status in words, and its badge's tone.
fn status_label(status: &str) -> (&'static str, &'static str) {
    match status {
        "waiting" => ("Needs you", "warn"),
        "running" => ("Working", "brand"),
        "paused" => ("Paused", "neutral"),
        "done" => ("Done", "success"),
        "failed" => ("Failed", "error"),
        "cancelled" => ("Cancelled", "neutral"),
        "interrupted" => ("Interrupted", "error"),
        "removed" => ("Removed", "neutral"),
        _ => ("Queued", "neutral"),
    }
}

fn count_phrase(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "1 task needs you".into(),
        count => format!("{count} tasks need you"),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tasks {
    chat: Chat,
    /// The last list that was read. It stays while a longer one loads.
    listing: RwSignal<Option<Listing>>,
    error: RwSignal<Option<String>>,
    refresh: RwSignal<u32>,
    limit: RwSignal<usize>,
    /// The card whose report is open.
    selected: RwSignal<Option<String>>,
    /// Results opened here, until the server's list says so too.
    opened: RwSignal<HashSet<String>>,
    /// A list refresh can arrive while a previous receipt is being saved.
    saving: StoredValue<HashSet<String>>,
    /// Moves once a minute, so "2 minutes ago" stays true.
    minute: RwSignal<u32>,
    /// The card that last held the keyboard focus. A button that sends an
    /// answer turns off meanwhile, which already drops the focus.
    held: StoredValue<Option<String>>,
}

/// The card an event happened in.
fn card_of(target: Option<web_sys::EventTarget>) -> Option<String> {
    let element = target?.dyn_into::<web_sys::Element>().ok()?;
    let card = element.closest("[data-task]").ok().flatten()?;
    card.get_attribute("data-task")
}

impl Tasks {
    pub(super) fn new(chat: Chat, owned: Memo<bool>) -> Self {
        let tasks = Self {
            chat,
            listing: RwSignal::new(None),
            error: RwSignal::new(None),
            refresh: RwSignal::new(0),
            limit: RwSignal::new(PAGE),
            selected: RwSignal::new(None),
            opened: RwSignal::new(HashSet::new()),
            saving: StoredValue::new(HashSet::new()),
            minute: RwSignal::new(0),
            held: StoredValue::new(None),
        };
        let focused = window_event_listener(leptos::ev::focusin, move |event| {
            tasks.held.set_value(card_of(event.target()));
        });
        let pressed = window_event_listener(leptos::ev::pointerdown, move |event| {
            tasks.held.set_value(card_of(event.target()));
        });
        let thread = chat
            .config
            .with_value(|config| config.thread.as_ref().map(|thread| thread.id.clone()));
        let data = RwSignal::new(None::<Result<Listing, String>>);
        files::watch(
            move || {
                if !chat.details.get() || !owned.get() {
                    return String::new();
                }
                let limit = tasks.limit.get().to_string();
                let mut pairs = vec![("limit", limit.as_str())];
                if let Some(thread) = &thread {
                    pairs.push(("thread", thread.as_str()));
                }
                files::url(&chat.api("/api/vulp/tasks"), &pairs)
            },
            tasks.refresh,
            data,
        );
        crate::shell::follow_requests(tasks.refresh);
        Effect::new(move |_| match data.get() {
            Some(Ok(listing)) => {
                tasks.error.set(None);
                tasks.show(listing.on(chat));
            }
            Some(Err(error)) => tasks.error.set(Some(error)),
            None => {}
        });
        let timer = set_interval_with_handle(
            move || tasks.minute.update(|count| *count = count.wrapping_add(1)),
            Duration::from_secs(60),
        )
        .ok();
        on_cleanup(move || {
            focused.remove();
            pressed.remove();
            if let Some(timer) = timer {
                timer.clear();
            }
        });
        tasks
    }

    /// Shows a new list. A card that moves to another group is drawn again
    /// there, so the keyboard focus it held follows it.
    fn show(self, listing: Listing) {
        self.listing.set(Some(listing));
        let Some(id) = self.held.get_value() else {
            return;
        };
        request_animation_frame(move || {
            let lost = document()
                .active_element()
                .is_none_or(|element| element.tag_name().eq_ignore_ascii_case("body"));
            if lost {
                focus(&format!("[data-task=\"{id}\"] .vulp-task__title"));
            }
        });
    }

    fn needs_you(self) -> usize {
        self.listing
            .with(|listing| listing.as_ref().map_or(0, |listing| listing.needs_you))
    }

    /// Follows one card. A card that left the list keeps what it last showed.
    fn card(self, id: String) -> Memo<Card> {
        Memo::new(move |previous: Option<&Card>| {
            self.listing
                .with(|listing| {
                    let cards = &listing.as_ref()?.cards;
                    cards.iter().find(|card| card.id == id).cloned()
                })
                .or_else(|| previous.cloned())
                .unwrap_or_default()
        })
    }

    fn fresh(self, card: &Card) -> bool {
        self.opened.with(|opened| {
            card.steps
                .iter()
                .filter_map(Step::unseen)
                .any(|result| !opened.contains(&result))
        })
    }

    /// Records that the owner opened a card's results. The request outlives
    /// the page, because a link to the thread may be leaving it.
    fn mark_seen(self, card: &Card) {
        let results = self.opened.with_untracked(|opened| {
            self.saving.with_value(|saving| {
                card.steps
                    .iter()
                    .filter_map(|step| {
                        let key = step.unseen()?;
                        if opened.contains(&key) || saving.contains(&key) {
                            return None;
                        }
                        Some((
                            key,
                            serde_json::json!({"handoff": step.id, "result": step.result}),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
        });
        // Each batch is saved independently. A failed batch stays new, so
        // opening the report again retries only the missing results.
        for batch in results.chunks(100) {
            let Some(id) = uuid() else { return };
            let (keys, items): (Vec<_>, Vec<_>) = batch.iter().cloned().unzip();
            self.saving
                .update_value(|saving| saving.extend(keys.iter().cloned()));
            post_keepalive(
                &self.chat.api("/api/vulp/tasks/seen"),
                &serde_json::json!({"id": id, "results": items}).to_string(),
                move |saved| {
                    self.saving.try_update_value(|saving| {
                        for key in &keys {
                            saving.remove(key);
                        }
                    });
                    if saved {
                        self.opened.try_update(|opened| opened.extend(keys));
                    }
                },
            );
        }
    }

    fn close(self) {
        let Some(id) = self.selected.get_untracked() else {
            return;
        };
        self.selected.set(None);
        request_animation_frame(move || focus(&format!("[data-task=\"{id}\"] .vulp-task__title")));
    }
}

fn focus(selector: &str) {
    if let Some(element) = document()
        .query_selector(selector)
        .ok()
        .flatten()
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = element.focus();
    }
}

/// How many cards wait, on the tab itself.
pub(super) fn tab_badge(tasks: Tasks) -> impl IntoView {
    let count = Memo::new(move |_| tasks.needs_you());
    move || {
        (count.get() > 0).then(|| {
            view! {
                <span class="k-badge right-panel__tab-badge is-warn" aria-hidden="true">{count.get()}</span>
                <span class="sr-only">{count_phrase(count.get())}</span>
            }
        })
    }
}

pub(super) fn panel(tasks: Tasks) -> impl IntoView {
    // Keep the unread badge live without downloading the list and request editors.
    crate::lazy_view::load("tasks", move || tasks_chunk(tasks))
}

#[leptos::wasm_split::wasm_split(vulp_tasks, wasm_split_path = leptos::wasm_split, fallible)]
fn tasks_chunk(tasks: Tasks) -> crate::lazy_view::ChunkView {
    Ok(body(tasks).into_any())
}

fn body(tasks: Tasks) -> impl IntoView {
    let open = Memo::new(move |_| {
        let id = tasks.selected.get()?;
        tasks.listing.with(|listing| {
            let cards = &listing.as_ref()?.cards;
            cards.iter().any(|card| card.id == id).then_some(id)
        })
    });
    let loaded = Memo::new(move |_| tasks.listing.with(Option::is_some));
    view! {
        <div class="right-panel__body vulp-tasks">
            <p class="sr-only" role="status">{move || count_phrase(tasks.needs_you())}</p>
            {move || tasks.error.get().map(|error| files::retry(error, tasks.refresh))}
            {move || match (open.get(), loaded.get()) {
                (Some(id), _) => detail::detail(tasks, id).into_any(),
                (None, true) => list(tasks).into_any(),
                (None, false) => tasks.error.with(Option::is_none)
                    .then(|| files::loading("Loading tasks...")).into_any(),
            }}
        </div>
    }
}

fn list(tasks: Tasks) -> impl IntoView {
    let empty = Memo::new(move |_| {
        tasks
            .listing
            .with(|listing| listing.as_ref().is_some_and(|l| l.cards.is_empty()))
    });
    let older = Memo::new(move |_| {
        tasks
            .listing
            .with(|listing| listing.as_ref().is_some_and(|l| l.older))
    });
    view! {
        <Show when=move || empty.get()>{files::empty("No tasks handed off yet")}</Show>
        {GROUPS.into_iter().map(|(group, title)| {
            let ids = Memo::new(move |_| tasks.listing.with(|listing| {
                let cards = listing.iter().flat_map(|listing| &listing.cards);
                cards.filter(|card| card.group == group).map(|card| card.id.clone()).collect::<Vec<_>>()
            }));
            let heading = format!("vulp-tasks-{group}");
            view! {
                <Show when=move || !ids.with(Vec::is_empty)>
                    <section class="vulp-tasks__group" aria-labelledby=heading.clone()>
                        <h3 class="vulp-tasks__heading" id=heading.clone()>{title}" "
                            <span class="vulp-tasks__count">{move || ids.with(Vec::len)}</span>
                        </h3>
                        <For each=move || ids.get() key=String::clone children=move |id| card_view(tasks, id) />
                    </section>
                </Show>
            }
        }).collect_view()}
        <Show when=move || older.get()>
            <button type="button" class="k-btn k-btn--sm k-btn--secondary vulp-tasks__older"
                disabled=move || { tasks.limit.get() >= MOST }
                on:click=move |_| tasks.limit.update(|limit| *limit = (*limit + PAGE).min(MOST))>"Show older"</button>
        </Show>
    }
}

fn badges(tasks: Tasks, card: Memo<Card>) -> impl IntoView {
    let fresh = Memo::new(move |_| card.with(|card| tasks.fresh(card)));
    let status = Memo::new(move |_| card.with(|card| card.status.clone()));
    view! {
        <span class="vulp-task__badges">
            <Show when=move || fresh.get()><span class="k-badge is-brand">"New"</span></Show>
            {move || status_badge(&status.get())}
        </span>
    }
}

fn status_badge(status: &str) -> impl IntoView {
    let (label, tone) = status_label(status);
    view! { <span class=format!("k-badge is-{tone}")>{label}</span> }
}

/// Project, agent and time, as far as each is known.
fn meta(tasks: Tasks, card: Memo<Card>) -> impl IntoView {
    let place = move || {
        card.with(|card| {
            let agent = card.steps.last().map(|step| step.agent.clone());
            [Some(card.project.clone()), agent]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        })
    };
    view! {
        <p class="vulp-task__meta">{place}" · "{move || time(tasks, card.with(|card| card.updated))}</p>
    }
}

fn time(tasks: Tasks, at: i64) -> impl IntoView {
    let date = date_at(at);
    let title = String::from(date.to_locale_string("en-US", &wasm_bindgen::JsValue::UNDEFINED));
    view! {
        <time title=title>{move || {
            tasks.minute.track();
            crate::automation::relative(at)
        }}</time>
    }
}

fn thread_link(tasks: Tasks, card: Memo<Card>) -> impl IntoView {
    let url = Memo::new(move |_| card.with(|card| card.url.clone()));
    move || {
        url.get().map(|url| {
            view! {
                <a class="k-link" href=url on:click=move |_| card.with_untracked(|card| tasks.mark_seen(card))>"Open thread"</a>
            }
        })
    }
}

fn requests(tasks: Tasks, card: Memo<Card>) -> impl IntoView {
    let turns = Memo::new(move |_| {
        card.with(|card| {
            let requests = card.requests.iter();
            requests.map(|r| r.turn.clone()).collect::<Vec<_>>()
        })
    });
    view! {
        <For each=move || turns.get() key=String::clone children=move |turn| request::request(tasks, card, turn) />
    }
}

fn card_view(tasks: Tasks, id: String) -> impl IntoView {
    let card = tasks.card(id.clone());
    let text = Memo::new(move |_| {
        card.with(|card| {
            let summary = card.steps.last().map(|step| step.summary.as_str());
            let text = if card.excerpt.is_empty() {
                summary.unwrap_or_default()
            } else {
                &card.excerpt
            };
            history::strip_markdown_snippet(text)
        })
    });
    let steps = Memo::new(move |_| card.with(|card| card.steps.len()));
    let open = id.clone();
    view! {
        <article class="k-card vulp-task" data-task=id>
            <header class="vulp-task__head">
                <button type="button" class="vulp-task__title" on:click=move |_| tasks.selected.set(Some(open.clone()))>
                    {move || card.with(|card| card.title.clone())}
                </button>
                {badges(tasks, card)}
            </header>
            {meta(tasks, card)}
            <Show when=move || !text.with(String::is_empty)><p class="vulp-task__text">{text}</p></Show>
            {requests(tasks, card)}
            <footer class="vulp-task__foot">
                <Show when=move || { steps.get() > 1 }><span>{move || format!("{} steps", steps.get())}</span></Show>
                {thread_link(tasks, card)}
            </footer>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_never_reads_as_done() {
        assert_eq!(status_label("done"), ("Done", "success"));
        assert_eq!(status_label("failed"), ("Failed", "error"));
        assert_eq!(status_label("interrupted"), ("Interrupted", "error"));
        assert_eq!(status_label("cancelled"), ("Cancelled", "neutral"));
        assert_eq!(status_label("removed"), ("Removed", "neutral"));
        assert_eq!(status_label("waiting"), ("Needs you", "warn"));
    }

    #[test]
    fn the_spoken_count_agrees_in_number() {
        assert_eq!(count_phrase(0), "");
        assert_eq!(count_phrase(1), "1 task needs you");
        assert_eq!(count_phrase(3), "3 tasks need you");
    }

    #[test]
    fn only_an_unseen_result_is_new_and_a_retry_is_another_result() {
        let mut step = Step {
            id: "step".into(),
            status: "failed".into(),
            fresh: true,
            result: Some("failed:10".into()),
            ..Step::default()
        };
        assert_eq!(step.unseen().as_deref(), Some("step|failed:10"));
        step.result = Some("done:20".into());
        assert_eq!(step.unseen().as_deref(), Some("step|done:20"));
        step.fresh = false;
        assert_eq!(step.unseen(), None);
    }
}
