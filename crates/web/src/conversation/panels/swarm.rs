use super::delegations::open_workspace_file;
use super::swarm_data::{
    avatar_hue_class, avatar_initial, compact_line, file_basename, AgentDirectory, ExchangeItem,
    ExchangeState, RosterEntry, SwarmSnapshot, SwarmWave, SWARM_ICON,
};
use crate::conversation::turn::body_reply_scoped;
use crate::conversation::*;

const EXPAND_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="M21 3l-7 7"/><path d="M3 21l7-7"/></svg>"#;
const COMPACT_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 14h6v6"/><path d="M20 10h-6V4"/><path d="M14 10l7-7"/><path d="M3 21l7-7"/></svg>"#;

pub(super) fn merged_turns(chat: Chat) -> Vec<Turn> {
    let mut turns = chat.turns.with(|rows| rows.clone().unwrap_or_default());
    chat.optimistic.with(|pending| {
        for turn in pending {
            if !turns.iter().any(|existing| existing.id == turn.id) {
                turns.push(turn.clone());
            }
        }
    });
    turns
}

fn prefill_swarm(chat: Chat) {
    let current = chat.draft.get_untracked();
    let trimmed = current.trim_start();
    if !(trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("/swarm")) {
        let next = if trimmed.is_empty() {
            "/swarm ".to_owned()
        } else {
            format!("/swarm {trimmed}")
        };
        chat.draft(next);
    }
    request_animation_frame(|| {
        if let Some(node) = document()
            .query_selector(".composer__input")
            .ok()
            .flatten()
            .and_then(|node| node.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
        {
            let _ = node.focus();
            let len = node.value().encode_utf16().count() as u32;
            let _ = node.set_selection_range(len, len);
        }
    });
}

fn format_clock(timestamp: Option<&str>) -> Option<String> {
    let raw = timestamp.filter(|s| !s.is_empty())?;
    let parsed = js_sys::Date::parse(raw);
    if !parsed.is_finite() {
        return None;
    }
    let formatted = message_time(raw);
    (!formatted.is_empty()).then_some(formatted)
}

pub(super) fn panel(
    chat: Chat,
    directory: RwSignal<Option<Result<AgentDirectory, String>>>,
    wide: RwSignal<bool>,
    narrow: RwSignal<bool>,
) -> impl IntoView {
    let snapshot = Memo::new(move |_| {
        let turns = merged_turns(chat);
        let agents = directory.with(|value| {
            value
                .as_ref()
                .and_then(|res| res.as_ref().ok())
                .map(|dir| dir.agents.clone())
                .unwrap_or_default()
        });
        chat.config.with_value(|config| {
            SwarmSnapshot::build(&turns, config.agent.as_ref(), &config.name, &agents)
        })
    });
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = StoredValue::new(icons.file);
    let chevron = StoredValue::new(icons.next);

    view! {
        <section class="swarm-panel bs-root" aria-label="Swarm orchestrator">
            {move || {
                let data = snapshot.get();
                if !data.has_swarm {
                    return empty_state(chat).into_any();
                }
                let (status_label, status_tone) = data.summary.overall_status(data.lead_active);
                let total = data.summary.total;
                let done_pct = (data.summary.done * 100).checked_div(total).unwrap_or(0);
                let warn_pct = (data.summary.needs_approval * 100).checked_div(total).unwrap_or(0);
                let work_pct = (data.summary.working * 100).checked_div(total).unwrap_or(0);
                let fail_pct = (data.summary.failed * 100).checked_div(total).unwrap_or(0);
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
                let f_icon = file_icon.get_value();
                let chev = chevron.get_value();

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
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-goal__wide"
                                hidden=move || narrow.get()
                                aria-pressed=move || wide.get().to_string()
                                title=move || if wide.get() { "Switch to compact sidepanel" } else { "Expand sidepanel to Mission Control wide view" }
                                on:click=move |_| wide.update(|value| *value = !*value)>
                                <span class="appearance-icon" inner_html=move || if wide.get() { COMPACT_ICON } else { EXPAND_ICON }></span>
                                <span>{move || if wide.get() { "Compact" } else { "Wide view" }}</span>
                            </button>
                        </div>
                        <p class="swarm-goal__title" title=goal_title>{goal_text}</p>
                        <div class="swarm-progress">
                            <div class="swarm-progress__bar" role="progressbar"
                                aria-label="Swarm task progress"
                                aria-valuemin="0" aria-valuemax=total.to_string() aria-valuenow=data.summary.done.to_string()>
                                <span class="swarm-progress__seg is-done" style=format!("width: {done_pct}%")></span>
                                <span class="swarm-progress__seg is-working" style=format!("width: {work_pct}%")></span>
                                <span class="swarm-progress__seg is-warn" style=format!("width: {warn_pct}%")></span>
                                <span class="swarm-progress__seg is-failed" style=format!("width: {fail_pct}%")></span>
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
                                    wave_block(chat, index + 1, wave, f_icon.clone(), chev.clone())
                                }).collect_view()}
                            </div>
                        </section>
                    </div>
                }.into_any()
            }}
        </section>
    }
}

fn empty_state(chat: Chat) -> impl IntoView {
    view! {
        <div class="swarm-empty">
            <div class="swarm-empty__icon" inner_html=SWARM_ICON></div>
            <h3 class="swarm-empty__title">"Swarm Orchestrator"</h3>
            <p class="swarm-empty__desc">
                "Start a message with "<code>"/swarm <goal>"</code>
                " to coordinate specialist agents in parallel waves. Live agent status, approvals, handoffs, and generated files appear here."
            </p>
            <div class="swarm-empty__example">
                <code>"/swarm Launch a landing page with brief.md and index.html"</code>
            </div>
            <button type="button" class="k-btn k-btn--sm k-btn--primary"
                on:click=move |_| prefill_swarm(chat)>
                "Prefill /swarm in chat"
            </button>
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
