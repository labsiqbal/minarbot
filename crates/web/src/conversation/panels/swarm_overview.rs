use super::delegations::open_workspace_file;
use super::swarm::CHEVRON_DOWN_ICON;
use super::swarm_api::{SwarmDetailResponse, WorkerStatus};
use super::swarm_data::{
    avatar_hue_class, avatar_initial, compact_line, file_basename, ExchangeItem, ExchangeState,
    RosterEntry, SwarmSnapshot, SwarmWave, SWARM_ICON,
};
use super::swarm_overview_preview::{view_progress_card, view_threads_section, CHECK_CIRCLE_ICON};
use super::swarm_rich_text::{render_rich_message, render_rich_message_clamped};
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
    let (status_label, status_tone) = detail.effective_status_badge();
    let is_working = detail.swarm.is_running();
    let max_parallel = detail.swarm.max_parallel;
    let title_text = detail.swarm.display_title();
    let goal_trimmed = detail.swarm.goal.trim().to_owned();
    let show_goal_desc =
        !goal_trimmed.is_empty() && !goal_trimmed.eq_ignore_ascii_case(title_text.trim());
    let goal_long = goal_trimmed.chars().count() > 340 || goal_trimmed.lines().count() > 5;
    let goal_expanded = RwSignal::new(false);

    let workspace_root = detail.swarm.workspace_root.clone();
    let known_members = detail.participant_keys();
    let worker_total = detail.workers.len();
    let (done_count, _working_count, blocked_count, failed_count, stopped_count) =
        detail.worker_status_counts();
    let issue_suffix = if failed_count > 0 {
        format!(" tasks done · {failed_count} failed")
    } else if blocked_count > 0 {
        format!(" tasks done · {blocked_count} blocked")
    } else if stopped_count > 0 {
        format!(" tasks done · {stopped_count} stopped")
    } else {
        " tasks done".to_owned()
    };
    let all_done = !is_working
        && worker_total > 0
        && done_count == worker_total
        && failed_count == 0
        && blocked_count == 0
        && stopped_count == 0;
    let progress_tooltip = detail.progress_text();
    let progress_segments = detail.segment_classes();
    let harness_badges = detail.harness_badges();

    let inferred_parents = detail.inferred_parent_map();
    let task_rows: Vec<_> = detail
        .workers
        .iter()
        .map(|w| {
            let status = w.status_kind();
            let parent = detail.peer_parent_for(w, &inferred_parents);
            let role = w.role.clone().filter(|r| !r.trim().is_empty());
            let files = w.clean_files(&workspace_root);
            (w.name.clone(), status, role, parent, files)
        })
        .collect();

    let progress_view = view_progress_card(chat, &detail, on_jump_seq);
    let threads_view = view_threads_section(chat, &detail, on_open_subagents);

    view! {
        <div class="swarm-ov">
            <header class="swarm-ov-goal">
                <div class="swarm-ov-goal__top">
                    <span class="swarm-ov-eyebrow">"GOAL"</span>
                    <div class="swarm-ov-goal__meta">
                        {(max_parallel > 0).then(|| view! {
                            <span class="swarm-ov-goal__parallel">{format!("max {max_parallel} parallel")}</span>
                        })}
                        <span class=format!("k-badge {status_tone}")>
                            {is_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                            {status_label}
                        </span>
                    </div>
                </div>
                <h2 class="swarm-ov-goal__title">{title_text}</h2>
                {show_goal_desc.then(|| {
                    let clamp_sig = goal_long.then(|| Signal::derive(move || !goal_expanded.get()));
                    view! {
                        <div class="swarm-ov-goal__desc">
                            {render_rich_message_clamped(
                                Some(chat),
                                &goal_trimmed,
                                Some(&known_members),
                                &workspace_root,
                                clamp_sig,
                            )}
                            {goal_long.then(|| view! {
                                <button type="button" class="swarm-board-row__more"
                                    aria-expanded=move || goal_expanded.get().to_string()
                                    on:click=move |_| goal_expanded.update(|v| *v = !*v)>
                                    {move || if goal_expanded.get() { "Show less" } else { "Show more" }}
                                </button>
                            })}
                        </div>
                    }
                })}
            </header>

            <details class="swarm-ov-tasks">
                <summary class="swarm-ov-tasks__summary" title=progress_tooltip>
                    {if all_done {
                        view! { <span class="swarm-icon swarm-ov-tasks__check" inner_html=CHECK_CIRCLE_ICON></span> }.into_any()
                    } else if is_working {
                        view! { <span class="swarm-ov-tasks__pulse" aria-hidden="true"></span> }.into_any()
                    } else {
                        view! { <span class="swarm-icon swarm-ov-tasks__check is-muted" inner_html=CHECK_CIRCLE_ICON></span> }.into_any()
                    }}
                    <span class="swarm-ov-tasks__label">
                        <strong>{format!("{done_count} of {worker_total}")}</strong>
                        {issue_suffix}
                    </span>
                    <span class="swarm-icon swarm-ov-tasks__chev" inner_html=CHEVRON_DOWN_ICON></span>
                </summary>

                {(!progress_segments.is_empty()).then(|| view! {
                    <div class="swarm-ov-tasks__meter" aria-hidden="true">
                        {progress_segments.into_iter().map(|cls| view! {
                            <span class=format!("swarm-progress__seg {cls}")></span>
                        }).collect_view()}
                    </div>
                })}

                {if task_rows.is_empty() {
                    view! {
                        <div class="swarm-ov-tasks__empty">"Waiting for subagents to be assigned…"</div>
                    }
                    .into_any()
                } else {
                    view! {
                        <ul class="swarm-ov-tasks__list">
                            {task_rows.into_iter().map(|(name, status, role, parent, files)| {
                                let glyph_cls = match status {
                                    WorkerStatus::Done => "swarm-ov-tasks__glyph is-done",
                                    WorkerStatus::Working | WorkerStatus::Waiting => "swarm-ov-tasks__glyph is-working",
                                    WorkerStatus::Blocked => "swarm-ov-tasks__glyph is-warn",
                                    WorkerStatus::Failed => "swarm-ov-tasks__glyph is-failed",
                                    WorkerStatus::Stopped => "swarm-ov-tasks__glyph is-stopped",
                                };
                                let glyph_text = match status {
                                    WorkerStatus::Done => "✓",
                                    WorkerStatus::Working | WorkerStatus::Waiting => "•",
                                    WorkerStatus::Blocked => "!",
                                    WorkerStatus::Failed => "✕",
                                    WorkerStatus::Stopped => "–",
                                };
                                view! {
                                    <li class="swarm-ov-tasks__item">
                                        <span class=glyph_cls aria-hidden="true">{glyph_text}</span>
                                        <div class="swarm-ov-tasks__info">
                                            <strong class="swarm-ov-tasks__name">{name}</strong>
                                            {role.map(|r| view! {
                                                <span class="swarm-ov-tasks__role">{format!("· {r}")}</span>
                                            })}
                                            {parent.map(|p| view! {
                                                <span class="swarm-ov-tasks__via">{format!("· via @{p}")}</span>
                                            })}
                                            {(!files.is_empty()).then(|| view! {
                                                <span class="swarm-ov-tasks__files">
                                                    {files.into_iter().map(|rel| {
                                                        let label = file_basename(&rel);
                                                        let title = format!("Open {rel}");
                                                        view! {
                                                            <button type="button" class="swarm-accent-file" title=title
                                                                on:click=move |_| open_workspace_file(chat, &rel)>
                                                                {label}
                                                            </button>
                                                        }
                                                    }).collect_view()}
                                                </span>
                                            })}
                                        </div>
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    }
                    .into_any()
                }}
                {(!harness_badges.is_empty()).then(|| view! {
                    <div class="swarm-ov-tasks__harnesses" aria-label="Subagent harnesses">
                        {harness_badges.into_iter().map(|badge| view! {
                            <span class="swarm-model-pill">{badge}</span>
                        }).collect_view()}
                    </div>
                })}
            </details>

            {progress_view}
            {threads_view}
        </div>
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
            {entry.latest_task.map(|task| view! {
                <div class="swarm-agent__task">
                    {render_rich_message(Some(chat), &task, None, "")}
                </div>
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
                <div class="swarm-handoff__task">
                    {render_rich_message(Some(chat), &task, None, "")}
                </div>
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
