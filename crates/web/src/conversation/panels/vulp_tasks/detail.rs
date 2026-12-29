//! One card's full report inside the panel, its latest step first. Opening it
//! is what makes its results no longer new.

use super::*;

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Report {
    reply: String,
    error: String,
    files: Vec<FileRef>,
    base: String,
}

pub(super) fn detail(tasks: Tasks, id: String) -> impl IntoView {
    let card = tasks.card(id.clone());
    let heading = NodeRef::<leptos::html::H3>::new();
    Effect::new(move |_| {
        if let Some(heading) = heading.get() {
            request_animation_frame(move || {
                let _ = heading.focus();
            });
        }
    });
    // A result that arrives while nobody looks stays new until they do.
    let looked = RwSignal::new(0_u32);
    crate::connection_ui::on_visibility(move || {
        looked.try_update(|count| *count = count.wrapping_add(1));
    });
    Effect::new(move |_| {
        looked.track();
        card.with(|card| {
            if !document().hidden() {
                tasks.mark_seen(card);
            }
        });
    });
    let steps = Memo::new(move |_| {
        card.with(|card| {
            let steps = card.steps.iter().rev();
            steps.map(|step| step.id.clone()).collect::<Vec<_>>()
        })
    });
    let icon = use_context::<Icons>().unwrap_or_default().back;
    view! {
        <div class="vulp-tasks__detail" data-task=id
            on:keydown=move |event: web_sys::KeyboardEvent| {
                // Escape goes back one level before it closes the panel.
                if event.key() == "Escape" && !event.default_prevented() {
                    event.prevent_default();
                    event.stop_propagation();
                    tasks.close();
                }
            }>
            <button type="button" class="k-btn k-btn--sm k-btn--ghost vulp-tasks__back" on:click=move |_| tasks.close()>
                <span class="appearance-icon" aria-hidden="true" inner_html=icon></span>"All tasks"
            </button>
            <header class="vulp-task__head">
                <h3 class="vulp-task__title" tabindex="-1" node_ref=heading>{move || card.with(|card| card.title.clone())}</h3>
                {badges(tasks, card)}
            </header>
            {meta(tasks, card)}
            <div class="vulp-task__foot">{thread_link(tasks, card)}</div>
            {requests(tasks, card)}
            <For each=move || steps.get() key=String::clone children=move |step| {
                let latest = steps.with_untracked(|steps| steps.first() == Some(&step));
                step_view(tasks, card, step, latest)
            } />
        </div>
    }
}

fn step_view(tasks: Tasks, card: Memo<Card>, id: String, latest: bool) -> impl IntoView {
    let chat = tasks.chat;
    let endpoint = chat.api(&format!("/api/vulp/tasks/{id}/report"));
    let step = Memo::new(move |previous: Option<&Step>| {
        card.with(|card| card.steps.iter().find(|step| step.id == id).cloned())
            .or_else(|| previous.cloned())
            .unwrap_or_default()
    });
    let open = RwSignal::new(latest);
    let report = RwSignal::new(None::<Result<Report, String>>);
    let refresh = RwSignal::new(0_u32);
    let ended = Memo::new(move |_| step.with(|step| !step.active()));
    files::watch(
        move || {
            if open.get() && ended.get() {
                endpoint.clone()
            } else {
                String::new()
            }
        },
        refresh,
        report,
    );
    let base = tasks.chat.base();
    view! {
        <details class="k-card vulp-task__step" open=latest on:toggle=move |event| {
            if let Some(details) = event.target().and_then(|t| t.dyn_into::<web_sys::HtmlDetailsElement>().ok()) {
                open.set(details.open());
            }
        }>
            <summary>
                <span class="vulp-task__agent">{move || step.with(|step| step.agent.clone())}</span>
                {move || step.with(|step| status_badge(&step.status))}
                <span class="vulp-task__meta">{move || step.with(|step| time(tasks, step.finished.unwrap_or(step.created)))}</span>
            </summary>
            <p class="vulp-task__text">{move || step.with(|step| step.summary.clone())}</p>
            {move || {
                if !ended.get() || !open.get() { return ().into_any() }
                match report.get() {
                    None => files::loading("Loading report...").into_any(),
                    Some(Err(error)) => files::retry(error, refresh).into_any(),
                    Some(Ok(mut report)) => {
                        report.base = chat.api(&report.base);
                        report_view(report, &base).into_any()
                    }
                }
            }}
        </details>
    }
}

fn report_view(report: Report, chat_base: &str) -> impl IntoView {
    let nothing = report.reply.trim().is_empty() && report.error.trim().is_empty();
    // Files of a paired machine's work are only in its own conversation.
    let files = report
        .files
        .into_iter()
        .filter(|file| !file.deleted && !report.base.is_empty())
        .collect::<Vec<_>>();
    let base = report.base;
    let links = if base.is_empty() {
        chat_base.to_owned()
    } else {
        base.clone()
    };
    view! {
        <div class="vulp-task__report">
            {(!report.error.trim().is_empty()).then(|| view! {
                <div class="k-alert is-error"><div class="k-alert__body">{report.error}</div></div>
            })}
            {(!report.reply.trim().is_empty()).then(|| turn::body_reply(report.reply, links))}
            {nothing.then(|| view! { <p class="vulp-task__meta">"No report was written."</p> })}
            {(!files.is_empty()).then(|| view! {
                <ul class="vulp-task__files" aria-label="Files">
                    {files.into_iter().map(|file| view! { <li>{attachment(file, base.clone())}</li> }).collect_view()}
                </ul>
            })}
        </div>
    }
}
