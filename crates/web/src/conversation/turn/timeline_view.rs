use super::*;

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

pub(in crate::conversation) fn render_timeline(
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
        Signal::stored(None),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_timeline_scoped(
    timeline: Memo<Vec<timeline::TimelineBlock>>,
    keys: Memo<Vec<String>>,
    row: RwSignal<Turn>,
    now: RwSignal<f64>,
    inspect: Option<(Callback<web_sys::MouseEvent>, StoredValue<String>)>,
    chevron: StoredValue<String>,
    scope: String,
    workspace_connected: Signal<bool>,
    workspace_root: Signal<Option<String>>,
) -> impl IntoView {
    let last_work_key = move || {
        timeline.with(|blocks| {
            blocks.iter().rev().find_map(|block| {
                matches!(block, timeline::TimelineBlock::Work(_)).then(|| block.key())
            })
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
                                                    Some("Waiting" | "Interrupted" | "Stopped" | "Blocked by rule") => "warn",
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
                                                        {state.map(|state| if matches!(state, "Failed" | "Declined" | "Blocked by rule" | "Interrupted" | "Stopped") {
                                                            view! {
                                                                <span class="timeline-step__state" data-state=state_kind>{format!(" {state}")}</span>
                                                            }.into_any()
                                                        } else {
                                                            view! {
                                                                <span class="timeline-step__dot" data-state=state_kind title=state aria-hidden="true"></span>
                                                            }.into_any()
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
                                            hidden=move || last_work_key().as_deref() != Some(work_key.get_value().as_str())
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
                            let root = workspace_root.get();
                            timeline.with(|blocks| {
                                blocks
                                    .iter()
                                    .find_map(|block| match block {
                                        timeline::TimelineBlock::Commentary(c)
                                            if block.key() == comment_key =>
                                        {
                                            Some(markdown_reply_with_workspace(
                                                &c.text,
                                                &scope,
                                                None,
                                                connected,
                                                root.as_deref(),
                                            ))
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
