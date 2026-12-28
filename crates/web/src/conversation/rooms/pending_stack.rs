use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StackEntrySummary {
    pub name: String,
    pub working: bool,
    pub status_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StackSummary {
    pub bold_names: String,
    pub status: String,
    pub queued_suffix: Option<String>,
}

impl StackSummary {
    #[cfg(test)]
    fn plain_text(&self) -> String {
        match &self.queued_suffix {
            Some(queued) => format!("{} {} · {queued}", self.bold_names, self.status),
            None if self.bold_names.is_empty() => String::new(),
            None => format!("{} {}", self.bold_names, self.status),
        }
    }
}

pub(super) fn is_working_turn(turn: &Turn) -> bool {
    turn.status == "running" && turn.live_activity()
}

/// True while a room member turn is active (working on tools or queued) and has
/// not yet produced any visible reply body, attachment, error, or interactive prompt.
pub(super) fn is_pending_in_stack(item: &DiscussionRow, turn: Option<&Turn>) -> bool {
    if item.request || item.text.is_some() {
        return false;
    }
    let Some(turn) = turn else {
        return false;
    };
    let active = matches!(turn.status.as_str(), "running" | "queued") || turn.live_activity();
    if !active || turn.paused != 0 {
        return false;
    }
    turn.partial.as_ref().is_none_or(|p| p.text.is_empty())
        && !timeline::build(turn).iter().any(|block| {
            matches!(
                block,
                timeline::TimelineBlock::Commentary(c) if !c.text.trim().is_empty()
            )
        })
        && turn.html.is_empty()
        && turn.apps.is_empty()
        && turn.components.is_empty()
        && !turn.generated.iter().any(|file| !file.deleted)
        && turn.error.is_none()
        && turn.approval_subject().is_none()
        && !turn.waiting_for_answer()
        && turn.waiting_for.is_none()
        && turn.computer_wait.is_none()
        && !turn
            .harness_approvals
            .iter()
            .any(|card| matches!(card["kind"].as_str(), Some("form" | "surface")))
        && turn.guide.as_ref().is_none_or(guide::Actions::is_empty)
}

pub(super) fn summarize(entries: &[StackEntrySummary]) -> StackSummary {
    let working = entries
        .iter()
        .filter(|entry| entry.working)
        .collect::<Vec<_>>();
    let queued = entries
        .iter()
        .filter(|entry| !entry.working)
        .map(|entry| entry.name.as_str())
        .collect::<Vec<_>>();
    if !working.is_empty() {
        let bold_names = working
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let status = working[0].status_label.clone();
        let queued_suffix = (!queued.is_empty()).then(|| format!("{} queued", queued.join(", ")));
        StackSummary {
            bold_names,
            status,
            queued_suffix,
        }
    } else if !queued.is_empty() {
        StackSummary {
            bold_names: queued.join(", "),
            // One agent's label also says how long it waits and why.
            status: match entries {
                [only] => only.status_label.clone(),
                _ => "Queued".to_owned(),
            },
            queued_suffix: None,
        }
    } else {
        StackSummary {
            bold_names: String::new(),
            status: String::new(),
            queued_suffix: None,
        }
    }
}

pub(super) fn view(chat: Chat, pending: Memo<Vec<DiscussionRow>>) -> impl IntoView {
    let expanded = RwSignal::new(false);
    view! {
        <Show when=move || !pending.with(Vec::is_empty)>
            {move || stack_section(chat, pending, expanded)}
        </Show>
    }
}

fn stack_section(
    chat: Chat,
    pending: Memo<Vec<DiscussionRow>>,
    expanded: RwSignal<bool>,
) -> impl IntoView {
    let now = RwSignal::new(js_sys::Date::now());
    let timer =
        set_interval_with_handle(move || now.set(js_sys::Date::now()), Duration::from_secs(1)).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });

    let ordered = Memo::new(move |_| {
        pending.with(|items| {
            chat.turns.with(|turns| {
                let mut working = Vec::new();
                let mut queued = Vec::new();
                for item in items {
                    let is_working = turns
                        .iter()
                        .flatten()
                        .find(|turn| turn.id == item.id)
                        .is_some_and(is_working_turn);
                    if is_working {
                        working.push(item.clone());
                    } else {
                        queued.push(item.clone());
                    }
                }
                working.extend(queued);
                working
            })
        })
    });

    let summary = Memo::new(move |_| {
        let tick = now.get();
        ordered.with(|items| {
            chat.turns.with(|turns| {
                let entries = items
                    .iter()
                    .map(|item| {
                        let name = chat.config.with_value(|config| {
                            config
                                .members
                                .iter()
                                .find(|member| member.id == item.agent)
                                .map_or_else(|| item.name.clone(), |member| member.name.clone())
                        });
                        let turn = turns.iter().flatten().find(|turn| turn.id == item.id);
                        let working = turn.is_some_and(is_working_turn);
                        let status_label = turn
                            .map_or_else(|| "Queued".to_owned(), |turn| activity_label(turn, tick));
                        StackEntrySummary {
                            name,
                            working,
                            status_label,
                        }
                    })
                    .collect::<Vec<_>>();
                summarize(&entries)
            })
        })
    });

    view! {
        <section class="room-pending-stack" aria-label="Pending replies">
            <For each=move || ordered.get() key=|item| item.id.clone()
                children=move |item| view! {
                    <span class="room-pending-stack__anchor" id=format!("room-reply-{}", item.id) tabindex="-1"></span>
                } />
            <button type="button" class="room-pending-stack__trigger"
                aria-expanded=move || if expanded.get() { "true" } else { "false" }
                on:click=move |_| expanded.update(|open| *open = !*open)>
                <span class="room-pending-stack__avatars" aria-hidden="true">
                    <For each=move || ordered.get() key=|item| item.id.clone()
                        children=move |item| avatar_badge(chat, item) />
                </span>
                <span class="room-pending-stack__text">
                    <strong>{move || summary.with(|s| s.bold_names.clone())}</strong>
                    " "
                    <span class="room-pending-stack__status">{move || summary.with(|s| s.status.clone())}</span>
                    {move || summary.with(|s| s.queued_suffix.clone()).map(|queued| view! {
                        " "
                        <span class="room-pending-stack__sep" aria-hidden="true">"·"</span>
                        " "
                        <span class="room-pending-stack__queued">{queued}</span>
                    })}
                </span>
                <span class="room-pending-stack__chev" aria-hidden="true">"▾"</span>
            </button>
            <Show when=move || expanded.get()>
                <div class="room-pending-stack__details" role="region" aria-label="Pending reply details">
                    <For each=move || ordered.get() key=|item| item.id.clone()
                        children=move |item| detail_row(chat, item, now) />
                </div>
            </Show>
        </section>
    }
}

fn avatar_badge(chat: Chat, item: DiscussionRow) -> impl IntoView {
    let member = chat.config.with_value(|config| {
        config
            .members
            .iter()
            .find(|member| member.id == item.agent)
            .cloned()
    });
    let name = member
        .as_ref()
        .map_or_else(|| item.name.clone(), |member| member.name.clone());
    let id = StoredValue::new(item.id);
    let working = Memo::new(move |_| {
        chat.turns.with(|turns| {
            turns
                .iter()
                .flatten()
                .find(|turn| id.with_value(|id| turn.id == *id))
                .is_some_and(is_working_turn)
        })
    });
    view! {
        <span class="room-pending-stack__avatar"
            class:is-working=move || working.get()
            class:is-queued=move || !working.get()>
            {avatar(member, &name, false, 26)}
            <span class="room-pending-stack__dot" hidden=move || !working.get()></span>
        </span>
    }
}

fn detail_row(chat: Chat, item: DiscussionRow, now: RwSignal<f64>) -> impl IntoView {
    let member = chat.config.with_value(|config| {
        config
            .members
            .iter()
            .find(|member| member.id == item.agent)
            .cloned()
    });
    let name = member
        .as_ref()
        .map_or_else(|| item.name.clone(), |member| member.name.clone());
    let id = StoredValue::new(item.id.clone());
    let current = move || {
        chat.turns.with(|turns| {
            turns
                .iter()
                .flatten()
                .find(|turn| id.with_value(|id| turn.id == *id))
                .cloned()
        })
    };
    let row = RwSignal::new(current().unwrap_or_else(|| Turn {
        id: item.id,
        agent: item.agent,
        status: "queued".into(),
        ..Turn::default()
    }));
    Effect::new(move |_| {
        if let Some(turn) = current() {
            if row.with_untracked(|old| *old != turn) {
                row.set(turn);
            }
        }
    });
    let base = StoredValue::new(chat.base());
    let working = move || row.with(is_working_turn);
    let label = move || row.with(|turn| activity_label(turn, now.get()));
    let steps = Memo::new(move |_| {
        row.with(|turn| {
            let partial = turn
                .partial
                .as_ref()
                .map(|part| (part.seq, part.segment.as_deref()));
            work_log::rows(&turn.status, turn.room.as_ref(), partial, &turn.activity)
        })
    });
    let activity_aria = format!("Turn activity for {name}");
    let title = name.clone();
    view! {
        <div class="room-pending-stack__item" class:is-working=working>
            <div class="room-pending-stack__item-head">
                {avatar(member, &name, false, 20)}
                <strong class="room-pending-stack__item-name message-name" title=title>{name}</strong>
                <span class="room-pending-stack__item-status" class:is-working=working>
                    <span class="activity-working" aria-hidden="true" hidden=move || !working()></span>
                    {label}
                </span>
            </div>
            <Show when=move || !steps.with(Vec::is_empty)>
                <ol class="activity-list room-pending-stack__activity" aria-label=activity_aria.clone()>
                    {move || steps.with(|rows| {
                        rows.iter().map(|step| {
                            let text = step.text.clone();
                            let state = step.state;
                            let prose = step.prose;
                            view! {
                                <li>{if prose {
                                    view! { <div class="legacy">{body(text, base.get_value())}</div> }.into_any()
                                } else {
                                    view! { <span>{text}{state.map(|state| view! {
                                        <span class="activity-step-state" data-state=state>{format!(" {state}")}</span>
                                    })}</span> }.into_any()
                                }}</li>
                            }
                        }).collect_view()
                    })}
                </ol>
            </Show>
            <div class="room-pending-stack__item-actions">
                <button type="button" class="link-btn link-btn--small"
                    on:click=move |_| chat.inspect(id.get_value())>"Inspect run"</button>
                {controls::turn_controls(chat, row, true)}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), String>;

    fn ensure(condition: bool, message: impl Into<String>) -> TestResult {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    fn pending_row(id: &str, name: &str) -> DiscussionRow {
        DiscussionRow {
            id: id.into(),
            agent: format!("agent-{id}"),
            name: name.into(),
            text: None,
            request: false,
            target: None,
        }
    }

    fn active_turn(id: &str, status: &str) -> Turn {
        Turn {
            id: id.into(),
            agent: format!("agent-{id}"),
            status: status.into(),
            ..Turn::default()
        }
    }

    #[test]
    fn summarize_formats_working_and_queued_combinations() -> TestResult {
        let one_working_two_queued = summarize(&[
            StackEntrySummary {
                name: "Alpha".into(),
                working: true,
                status_label: "Working… 2s".into(),
            },
            StackEntrySummary {
                name: "Cyrus".into(),
                working: false,
                status_label: "Queued".into(),
            },
            StackEntrySummary {
                name: "Iris".into(),
                working: false,
                status_label: "Queued".into(),
            },
        ]);
        ensure(
            one_working_two_queued.bold_names == "Alpha"
                && one_working_two_queued.plain_text() == "Alpha Working… 2s · Cyrus, Iris queued",
            format!("unexpected summary: {:?}", one_working_two_queued),
        )?;

        let two_working_one_queued = summarize(&[
            StackEntrySummary {
                name: "Alpha".into(),
                working: true,
                status_label: "Working… 2s".into(),
            },
            StackEntrySummary {
                name: "Cyrus".into(),
                working: true,
                status_label: "Working… <1s".into(),
            },
            StackEntrySummary {
                name: "Iris".into(),
                working: false,
                status_label: "Queued".into(),
            },
        ]);
        ensure(
            two_working_one_queued.bold_names == "Alpha, Cyrus"
                && two_working_one_queued.plain_text() == "Alpha, Cyrus Working… 2s · Iris queued",
            format!(
                "unexpected multi-working summary: {:?}",
                two_working_one_queued
            ),
        )?;

        let only_working = summarize(&[StackEntrySummary {
            name: "Alpha".into(),
            working: true,
            status_label: "Working… 2s".into(),
        }]);
        ensure(
            only_working.bold_names == "Alpha"
                && only_working.queued_suffix.is_none()
                && only_working.plain_text() == "Alpha Working… 2s",
            format!("unexpected solo working summary: {:?}", only_working),
        )?;

        let only_queued = summarize(&[
            StackEntrySummary {
                name: "Alpha".into(),
                working: false,
                status_label: "Queued".into(),
            },
            StackEntrySummary {
                name: "Cyrus".into(),
                working: false,
                status_label: "Queued".into(),
            },
        ]);
        ensure(
            only_queued.bold_names == "Alpha, Cyrus"
                && only_queued.plain_text() == "Alpha, Cyrus Queued",
            format!("unexpected queued-only summary: {:?}", only_queued),
        )
    }

    #[test]
    fn graduation_predicate_keeps_tool_only_turns_in_stack_and_graduates_visible_output(
    ) -> TestResult {
        let row = pending_row("t1", "Alpha");
        let mut running = active_turn("t1", "running");
        running.room = Some(json!({"root":"t1","round":1,"silent":null}));
        running.activity.tools.push(json!({
            "id": "call-1",
            "name": "list_agents",
            "state": "running"
        }));
        ensure(
            is_pending_in_stack(&row, Some(&running)),
            "running tool-only turn should stay in pending stack",
        )?;

        let queued = active_turn("t1", "queued");
        ensure(
            is_pending_in_stack(&row, Some(&queued)),
            "queued turn should stay in pending stack",
        )?;

        let mut streaming = running.clone();
        streaming.partial = Some(
            serde_json::from_value(json!({
                "seq": 1,
                "text": "Starting review…",
                "model": "gpt-5",
                "status": "pending",
                "segment": "s1"
            }))
            .map_err(|err| err.to_string())?,
        );
        ensure(
            !is_pending_in_stack(&row, Some(&streaming)),
            "streaming partial text must graduate turn out of stack",
        )?;

        let mut commentary = running.clone();
        // The wire field "finished" is a timestamp. Only the reply has final=1.
        commentary.activity.stream = serde_json::from_value(json!([
            {"seq":1, "id":"seg-1", "kind":"text", "text":"Checking endpoints first.",
             "final":0, "finished":"2026-12-12T00:00:01Z"},
            {"seq":2, "id":"tool-1", "kind":"tool", "text":"read_file",
             "state":"running", "final":0}
        ]))
        .map_err(|err| err.to_string())?;
        ensure(
            !is_pending_in_stack(&row, Some(&commentary)),
            "interleaved commentary must graduate turn out of stack",
        )?;

        commentary.activity.stream[0].finished = 1;
        ensure(
            is_pending_in_stack(&row, Some(&commentary)),
            "a final segment must not appear as inline commentary",
        )?;

        let mut approval = running.clone();
        approval
            .approvals
            .push(json!({"id": "ap-1", "state": "approval"}));
        ensure(
            !is_pending_in_stack(&row, Some(&approval)),
            "approval prompt must graduate turn out of stack",
        )?;

        let mut completed_row = row.clone();
        completed_row.text = Some("Final answer.".into());
        ensure(
            !is_pending_in_stack(&completed_row, Some(&running)),
            "final discussion row text must graduate turn out of stack",
        )?;

        let done = active_turn("t1", "done");
        ensure(
            !is_pending_in_stack(&row, Some(&done)),
            "completed turn status must graduate turn out of stack",
        )
    }
}
