use super::delegations::open_workspace_file;
use super::swarm_api::{
    format_clock_ms, format_elapsed_ms, SwarmDetailResponse, SwarmWorker,
};
use super::swarm_data::{
    avatar_hue_class, avatar_initial, compact_line, file_basename, ExchangeItem, ExchangeState,
    RosterEntry, SwarmSnapshot, SwarmWave, SWARM_ICON,
};
use super::swarm_feed::render_rich_message_for;
use crate::conversation::turn::body_reply_scoped;
use crate::conversation::*;

fn format_clock(timestamp: Option<&str>) -> Option<String> {
    let raw = timestamp.filter(|s| !s.is_empty())?;
    let parsed = js_sys::Date::parse(raw);
    if !parsed.is_finite() {
        return None;
    }
    let formatted = message_time(raw);
    (!formatted.is_empty()).then_some(formatted)
}

pub(super) fn view_backend_swarm(
    chat: Chat,
    detail: SwarmDetailResponse,
    on_jump_seq: Callback<u64>,
    on_open_subagents: Callback<()>,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = icons.file;

    let (status_label, status_tone) = detail.swarm.status_badge();
    let is_working = detail.swarm.is_running();
    let segments = detail.segment_classes();
    let progress_label = detail.progress_text();
    let harness_badges = detail.harness_badges();
    let all_files = detail.all_files();
    let workspace_root = detail.swarm.workspace_root.clone();
    let known_members = detail.participant_keys();
    let worker_total = detail.workers.len();
    let events = detail.sorted_events();
    let first_ts = events.first().map_or(0, |e| e.created_at);
    let recent_events: Vec<_> = events.into_iter().rev().take(8).collect();
    let coord_name = detail.swarm.coordinator_label();
    let goal_text = if !detail.swarm.goal.trim().is_empty() {
        detail.swarm.goal.clone()
    } else {
        detail.swarm.display_title()
    };
    let goal_title = goal_text.clone();
    let max_parallel = detail.swarm.max_parallel;
    let f_icon_files = file_icon.clone();

    view! {
        <header class="swarm-goal">
            <div class="swarm-goal__top">
                <div class="swarm-goal__eyebrow">
                    <span class="swarm-goal__icon" inner_html=SWARM_ICON></span>
                    <span>{format!("{coord_name} · Subagent Swarm")}</span>
                    <span class=format!("k-badge {status_tone}")>
                        {is_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                        {status_label}
                    </span>
                </div>
                {(max_parallel > 0).then(|| view! {
                    <span class="swarm-meta-pill">{format!("max {max_parallel} parallel")}</span>
                })}
            </div>
            <p class="swarm-goal__title" title=goal_title>{goal_text}</p>
            {(!harness_badges.is_empty()).then(|| view! {
                <div class="swarm-goal__badges" aria-label="Subagent harnesses">
                    {harness_badges.into_iter().map(|badge| view! {
                        <span class="swarm-model-pill">{badge}</span>
                    }).collect_view()}
                </div>
            })}
            <div class="swarm-progress">
                <div class="swarm-progress__bar" role="progressbar"
                    aria-label="Subagent swarm progress"
                    aria-valuemin="0"
                    aria-valuemax=worker_total.to_string()
                    aria-valuenow=detail.workers.iter().filter(|w| w.status_kind() == super::swarm_api::WorkerStatus::Done).count().to_string()>
                    {segments.into_iter().map(|cls| view! {
                        <span class=format!("swarm-progress__seg {cls}")></span>
                    }).collect_view()}
                </div>
                <div class="swarm-progress__meta">
                    <span>{progress_label}</span>
                    <span>{format!("{worker_total} {}", if worker_total == 1 { "subagent" } else { "subagents" })}</span>
                </div>
            </div>
            {(!all_files.is_empty()).then(|| view! {
                <div class="swarm-handoff__files" aria-label="Workspace files">
                    {all_files.into_iter().map(move |rel| {
                        let label = file_basename(&rel);
                        let title = rel.clone();
                        let icon = f_icon_files.clone();
                        view! {
                            <button type="button" class="swarm-file-chip" title=title
                                on:click=move |_| open_workspace_file(chat, &rel)>
                                <span class="appearance-icon swarm-file-chip__icon" inner_html=icon></span>
                                <span class="swarm-file-chip__name">{label}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
        </header>

        <div class="swarm-layout">
            <section class="swarm-roster" aria-label="Subagent summary">
                <div class="swarm-section-head">
                    <h3>"Subagents"</h3>
                    <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-inline-action"
                        on:click=move |_| on_open_subagents.run(())>
                        {format!("View all ({worker_total})")}
                    </button>
                </div>
                {if detail.workers.is_empty() {
                    view! {
                        <div class="swarm-handoff swarm-handoff--pending">
                            <span>"Waiting for subagents to join…"</span>
                        </div>
                    }.into_any()
                } else {
                    let inferred_parents = detail.inferred_parent_map();
                    let worker_cards: Vec<(SwarmWorker, Option<String>)> = detail
                        .workers
                        .iter()
                        .take(20)
                        .map(|w| (w.clone(), detail.peer_parent_for(w, &inferred_parents)))
                        .collect();
                    view! {
                        <div class="swarm-roster__list">
                            {worker_cards
                                .into_iter()
                                .map(|(worker, peer_parent)| compact_worker_card(worker, peer_parent))
                                .collect_view()}
                        </div>
                    }.into_any()
                }}
            </section>

            <section class="swarm-board" aria-label="Recent board handoffs">
                <div class="swarm-section-head">
                    <h3>"Recent activity"</h3>
                    <span class="k-badge is-neutral">{detail.events.len().to_string()}</span>
                </div>
                {if recent_events.is_empty() {
                    view! {
                        <div class="swarm-handoff swarm-handoff--pending">
                            <span>"No board posts recorded yet."</span>
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <div class="swarm-board__stream">
                            {recent_events.into_iter().map(move |ev| {
                                let is_coord = ev.sender.eq_ignore_ascii_case("coordinator");
                                let sender = if is_coord { coord_name.clone() } else { ev.sender.clone() };
                                let initial = avatar_initial(&sender);
                                let hue = avatar_hue_class(&ev.sender);
                                let seq = ev.seq;
                                let clock = format_clock_ms(ev.created_at);
                                let elapsed = format_elapsed_ms(ev.created_at - first_ts);
                                let tag = ev.status_tag();
                                let clean = ev.clean_text();
                                let files = ev.clean_files(&workspace_root);
                                let f_icon = file_icon.clone();
                                let known_ref = known_members.clone();
                                view! {
                                    <article class="swarm-handoff">
                                        <div class="swarm-handoff__head">
                                            <button type="button" class="swarm-seq-pill"
                                                title=format!("Inspect #{seq} in Graph")
                                                on:click=move |_| on_jump_seq.run(seq)>
                                                {format!("#{seq}")}
                                            </button>
                                            <span class=format!("swarm-avatar swarm-avatar--sm {hue}") aria-hidden="true">{initial}</span>
                                            <strong class="swarm-handoff__name">{sender}</strong>
                                            {tag.map(|(label, tone)| view! {
                                                <span class=format!("k-badge {tone}")>{label}</span>
                                            })}
                                            <span class="swarm-handoff__time">{format!("{clock} · {elapsed}")}</span>
                                        </div>
                                        {render_rich_message_for(&clean, &known_ref)}
                                        {(!files.is_empty()).then(|| view! {
                                            <div class="swarm-handoff__files" aria-label="Files">
                                                {files.into_iter().map(move |rel| {
                                                    let label = file_basename(&rel);
                                                    let title = rel.clone();
                                                    let icon = f_icon.clone();
                                                    view! {
                                                        <button type="button" class="swarm-file-chip" title=title
                                                            on:click=move |_| open_workspace_file(chat, &rel)>
                                                            <span class="appearance-icon swarm-file-chip__icon" inner_html=icon></span>
                                                            <span class="swarm-file-chip__name">{label}</span>
                                                        </button>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        })}
                                    </article>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
            </section>
        </div>
    }
}

fn compact_worker_card(worker: SwarmWorker, peer_parent: Option<String>) -> impl IntoView {
    let status = worker.status_kind();
    let initial = avatar_initial(&worker.name);
    let hue = avatar_hue_class(&worker.name);
    let harness = worker.harness_summary();
    let wake_count = worker.wake_count;
    view! {
        <article class="swarm-agent">
            <div class="swarm-agent__head">
                <span class=format!("swarm-avatar swarm-avatar--sm {hue}") aria-hidden="true">
                    {initial}
                    <span class=status.dot_class()></span>
                </span>
                <div class="swarm-agent__identity">
                    <div class="swarm-agent__name-row">
                        <strong class="swarm-agent__name">{worker.name}</strong>
                        <span class=format!("k-badge swarm-agent__badge {}", status.badge_class())>
                            {status.is_active().then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                            {status.label()}
                        </span>
                    </div>
                    <div class="swarm-agent__sub">
                        {peer_parent.map(|parent| {
                            let title = format!("Delegated by @{parent}");
                            view! {
                                <span class="swarm-lineage-pill" title=title>{format!("via @{parent}")}</span>
                            }
                        })}
                        {(wake_count > 0).then(|| {
                            let title = format!(
                                "Woken {wake_count} {} by peer mentions",
                                if wake_count == 1 { "time" } else { "times" }
                            );
                            view! {
                                <span class="swarm-wake-pill" title=title>{format!("↻ {wake_count}")}</span>
                            }
                        })}
                        {worker.role.filter(|r| !r.trim().is_empty()).map(|role| view! {
                            <span class="swarm-agent__role">{role}</span>
                        })}
                        {harness.map(|pill| view! { <span class="swarm-model-pill">{pill}</span> })}
                    </div>
                </div>
            </div>
            {worker.brief.filter(|b| !b.trim().is_empty()).map(|brief| {
                let title = brief.clone();
                view! { <p class="swarm-agent__task" title=title>{brief}</p> }
            })}
        </article>
    }
}

pub(super) fn view_project_delegation(chat: Chat, data: SwarmSnapshot) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = icons.file;
    let chevron = icons.next;

    let (status_label, status_tone) = data.summary.overall_status(data.lead_active);
    let total = data.summary.total;
    let segments = data.summary.segment_classes();
    let progress_label = data.summary.progress_text(data.lead_active);
    let roster_len = data.roster.len();
    let handoff_count = total;
    let goal_text = if data.goal.is_empty() {
        "Coordinating delegated agents".to_owned()
    } else {
        data.goal.clone()
    };
    let goal_title = goal_text.clone();
    let is_working = data.summary.working > 0 || data.lead_active;

    view! {
        <header class="swarm-goal">
            <div class="swarm-goal__top">
                <div class="swarm-goal__eyebrow">
                    <span class="swarm-goal__icon" inner_html=SWARM_ICON></span>
                    <span>"Swarm Orchestration"</span>
                    <span class=format!("k-badge {status_tone}")>
                        {is_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                        {status_label}
                    </span>
                </div>
            </div>
            <p class="swarm-goal__title" title=goal_title>{goal_text}</p>
            <div class="swarm-progress">
                <div class="swarm-progress__bar" role="progressbar"
                    aria-label="Swarm task progress"
                    aria-valuemin="0" aria-valuemax=total.to_string() aria-valuenow=data.summary.done.to_string()>
                    {segments.into_iter().map(|cls| view! {
                        <span class=format!("swarm-progress__seg {cls}")></span>
                    }).collect_view()}
                </div>
                <div class="swarm-progress__meta">
                    <span>{progress_label}</span>
                    <span>{format!("{roster_len} {}", if roster_len == 1 { "agent" } else { "agents" })}</span>
                </div>
            </div>
        </header>

        <div class="swarm-layout">
            <section class="swarm-roster" aria-label="Agent roster">
                <div class="swarm-section-head">
                    <h3>"Agent roster"</h3>
                    <span class="k-badge is-neutral">{roster_len.to_string()}</span>
                </div>
                <div class="swarm-roster__list">
                    {data.roster.into_iter().map(|entry| roster_card(chat, entry)).collect_view()}
                </div>
            </section>

            <section class="swarm-board" aria-label="Shared activity and handoff board">
                <div class="swarm-section-head">
                    <h3>"Activity & handoffs"</h3>
                    <span class="k-badge is-neutral">{handoff_count.to_string()}</span>
                </div>
                <div class="swarm-board__stream">
                    {data.waves.into_iter().enumerate().map(move |(index, wave)| {
                        wave_block(chat, index + 1, wave, file_icon.clone(), chevron.clone())
                    }).collect_view()}
                </div>
            </section>
        </div>
    }
}

fn roster_card(chat: Chat, entry: RosterEntry) -> impl IntoView {
    let initial = avatar_initial(&entry.name);
    let hue = avatar_hue_class(&entry.key);
    let badge_tone = entry.state.badge_class();
    let badge_label = entry.state.label();
    let is_working = entry.state.is_working();
    let href = entry.href(|path| chat.page(path));
    let approve_href = entry.needs_you.then(|| href.clone()).flatten();
    let task_label = if entry.is_lead {
        if entry.task_count == 0 {
            "Coordinating".to_owned()
        } else {
            format!("{} delegated", entry.task_count)
        }
    } else if entry.task_count == 1 {
        "1 task".to_owned()
    } else {
        format!("{} tasks ({} done)", entry.task_count, entry.done_count)
    };
    let dot_class = match entry.state {
        ExchangeState::Working => "swarm-status-dot is-working",
        ExchangeState::NeedsApproval => "swarm-status-dot is-warn",
        ExchangeState::Done => "swarm-status-dot is-done",
        ExchangeState::Failed => "swarm-status-dot is-failed",
        ExchangeState::Stopped => "swarm-status-dot is-stopped",
    };

    view! {
        <article class="swarm-agent" class:is-lead=entry.is_lead class:is-attention=entry.needs_you>
            <div class="swarm-agent__head">
                <span class=format!("swarm-avatar {hue}") aria-hidden="true">
                    {initial}
                    <span class=dot_class></span>
                </span>
                <div class="swarm-agent__identity">
                    <div class="swarm-agent__name-row">
                        <strong class="swarm-agent__name">{entry.name}</strong>
                        {entry.is_lead.then(|| view! { <span class="swarm-tag">"Lead"</span> })}
                        <span class=format!("k-badge swarm-agent__badge {badge_tone}")>
                            {is_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                            {badge_label}
                        </span>
                    </div>
                    {(entry.role.is_some() || entry.model.is_some()).then(|| view! {
                        <div class="swarm-agent__sub">
                            {entry.role.map(|role| view! { <span class="swarm-agent__role">{role}</span> })}
                            {entry.model.map(|model| view! { <span class="swarm-model-pill">{model}</span> })}
                        </div>
                    })}
                </div>
            </div>
            {entry.latest_task.map(|task| {
                let title = task.clone();
                view! { <p class="swarm-agent__task" title=title>{task}</p> }
            })}
            <div class="swarm-agent__foot">
                <span class="swarm-agent__count">{task_label}</span>
                {approve_href.map(|url| view! {
                    <a class="swarm-approve-cta" href=url>"Approve in chat →"</a>
                })}
                {(!entry.needs_you).then_some(href).flatten().map(|url| view! {
                    <a class="k-link swarm-agent__open" href=url>"Open chat"</a>
                })}
            </div>
        </article>
    }
}

fn wave_block(
    chat: Chat,
    wave_number: usize,
    wave: SwarmWave,
    file_icon: String,
    chevron: String,
) -> impl IntoView {
    let time = format_clock(Some(&wave.created));
    let goal = compact_line(&wave.goal, 140);
    let empty_active = wave.items.is_empty() && wave.active;
    let empty_idle = wave.items.is_empty() && !wave.active;
    view! {
        <div class="swarm-wave">
            <div class="swarm-wave__head">
                <span class="swarm-wave__tag">{format!("Wave {wave_number}")}</span>
                <span class="swarm-wave__goal" title=wave.goal>{goal}</span>
                {time.map(|clock| view! { <span class="swarm-wave__time">{clock}</span> })}
            </div>
            {empty_active.then(|| view! {
                <div class="swarm-handoff swarm-handoff--pending">
                    <span class="swarm-pulse-dot" aria-hidden="true"></span>
                    <span>"Lead coordinator is planning tasks and fanning out specialists…"</span>
                </div>
            })}
            {empty_idle.then(|| view! {
                <div class="swarm-handoff swarm-handoff--pending">
                    <span>"No specialist handoffs recorded for this wave yet."</span>
                </div>
            })}
            <div class="swarm-wave__items">
                {wave.items.into_iter().map(move |item| {
                    handoff_card(chat, item, file_icon.clone(), chevron.clone())
                }).collect_view()}
            </div>
        </div>
    }
}

fn handoff_card(
    chat: Chat,
    item: ExchangeItem,
    file_icon: String,
    chevron: String,
) -> impl IntoView {
    let initial = avatar_initial(&item.name);
    let hue = avatar_hue_class(item.agent_id.as_deref().unwrap_or(&item.name));
    let badge_tone = item.state.badge_class();
    let badge_label = item.state.label();
    let is_working = item.state.is_working();
    let href = item.href(|path| chat.page(path));
    let approve_href = item.needs_you.then(|| href.clone()).flatten();
    let clock = format_clock(item.updated_at.as_deref().or(item.started_at.as_deref()));
    let reply = item.reply.clone();
    let error = item.error.clone();
    let files = item.files.clone();
    let long_reply = reply.as_deref().is_some_and(|text| {
        text.chars().count() > 280 && !item.needs_you && item.state != ExchangeState::Failed
    });

    view! {
        <article class="swarm-handoff" class:is-attention=item.needs_you class:is-failed=item.state == ExchangeState::Failed>
            <div class="swarm-handoff__head">
                <span class=format!("swarm-avatar swarm-avatar--sm {hue}") aria-hidden="true">{initial}</span>
                <div class="swarm-handoff__who">
                    <strong class="swarm-handoff__name">{item.name}</strong>
                    {item.role.map(|role| view! { <span class="swarm-handoff__role">{role}</span> })}
                </div>
                <span class=format!("k-badge {badge_tone}")>
                    {is_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                    {badge_label}
                </span>
                {clock.map(|time| view! { <span class="swarm-handoff__time">{time}</span> })}
                {href.map(|url| view! { <a class="k-link swarm-handoff__open" href=url>"Open chat"</a> })}
            </div>

            {item.task.map(|task| view! {
                <p class="swarm-handoff__task">{task}</p>
            })}

            {item.needs_you.then(|| view! {
                <div class="swarm-handoff__alert">
                    <span>"Waiting for your approval before continuing."</span>
                    {approve_href.map(|url| view! {
                        <a class="swarm-approve-cta" href=url>"Approve in chat →"</a>
                    })}
                </div>
            })}

            {(is_working && reply.is_none() && error.is_none()).then(|| view! {
                <div class="swarm-handoff__working">
                    <span class="swarm-pulse-dot" aria-hidden="true"></span>
                    <span>"Working on delegated task…"</span>
                </div>
            })}

            {error.map(|message| view! {
                <div class="swarm-handoff__error" role="alert">{message}</div>
            })}

            {reply.map(|text| {
                let connected: Signal<bool> = chat.workspace_connected.into();
                let root: Signal<Option<String>> = chat.workspace_root.into();
                if long_reply {
                    let preview = compact_line(&text, 160);
                    view! {
                        <details class="swarm-handoff__details">
                            <summary class="swarm-handoff__summary">
                                <span class="appearance-icon swarm-handoff__chev" inner_html=chevron.clone()></span>
                                <span class="swarm-handoff__preview">{preview}</span>
                            </summary>
                            <div class="swarm-handoff__reply">{body_reply_scoped(text, chat.base(), connected, root)}</div>
                        </details>
                    }.into_any()
                } else {
                    view! {
                        <div class="swarm-handoff__reply">{body_reply_scoped(text, chat.base(), connected, root)}</div>
                    }.into_any()
                }
            })}

            {(!files.is_empty()).then(|| view! {
                <div class="swarm-handoff__files" aria-label="Workspace files">
                    {files.into_iter().map(move |rel| {
                        let label = file_basename(&rel);
                        let title = rel.clone();
                        let icon = file_icon.clone();
                        view! {
                            <button type="button" class="swarm-file-chip" title=title
                                on:click=move |_| open_workspace_file(chat, &rel)>
                                <span class="appearance-icon swarm-file-chip__icon" inner_html=icon></span>
                                <span class="swarm-file-chip__name">{label}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
        </article>
    }
}
