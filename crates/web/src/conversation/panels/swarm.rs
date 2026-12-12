use std::time::Duration;

use super::swarm_api::{SwarmDetailResponse, SwarmListResponse, FALLBACK_SWARM_ID};
use super::swarm_data::{AgentDirectory, SwarmSnapshot, SWARM_ICON};
use super::swarm_fallback::synthesize_fallback_detail;
use super::{swarm_feed, swarm_network, swarm_overview, swarm_workers};
use crate::conversation::*;

const EXPAND_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="M21 3l-7 7"/><path d="M3 21l7-7"/></svg>"#;
const COMPACT_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 14h6v6"/><path d="M20 10h-6V4"/><path d="M14 10l7-7"/><path d="M3 21l7-7"/></svg>"#;
pub(super) const CHEVRON_DOWN_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwarmTab {
    Overview,
    Feed,
    Subagents,
    Graph,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionOption {
    id: String,
    label: String,
    running: bool,
}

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

pub(super) fn panel(
    chat: Chat,
    directory: RwSignal<Option<Result<AgentDirectory, String>>>,
    wide: RwSignal<bool>,
    narrow: RwSignal<bool>,
    selected_swarm_id: RwSignal<Option<String>>,
    swarm_list: RwSignal<Option<Result<SwarmListResponse, String>>>,
    swarm_refresh: RwSignal<u32>,
) -> impl IntoView {
    let active_tab = RwSignal::new(SwarmTab::Overview);
    let jump_seq = RwSignal::new(None::<u64>);
    let detail_res = RwSignal::new(None::<Result<SwarmDetailResponse, String>>);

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

    // Trigger a swarm list refresh whenever turns update so newly spawned swarms show up fast.
    Effect::new(move |_| {
        chat.turns.track();
        swarm_refresh.update(|n| *n = n.wrapping_add(1));
    });

    let sessions = Memo::new(move |_| {
        let mut out: Vec<SessionOption> = Vec::new();
        let backend = swarm_list.with(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|list| list.swarms.clone())
                .unwrap_or_default()
        });
        for run in &backend {
            out.push(SessionOption {
                id: run.id.clone(),
                label: run.display_title(),
                running: run.is_running(),
            });
        }
        let has_backend_delegation = backend.iter().any(|run| run.id.starts_with("delegation-"));
        let snap = snapshot.get();
        if snap.has_swarm && !has_backend_delegation {
            out.push(SessionOption {
                id: FALLBACK_SWARM_ID.into(),
                label: "Project Delegation".into(),
                running: snap.lead_active || snap.summary.working > 0,
            });
        }
        out
    });

    let resolved_id = Memo::new(move |_| {
        let opts = sessions.get();
        let chosen = selected_swarm_id.get();
        if let Some(id) = chosen.filter(|id| !id.is_empty()) {
            // Allow an explicitly jumped swarmId even if swarm_list hasn't finished refetching.
            if id != FALLBACK_SWARM_ID || opts.iter().any(|o| o.id == FALLBACK_SWARM_ID) {
                return Some(id);
            }
        }
        let active_from_api = swarm_list.with(|res| {
            res.as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|list| list.active_swarm_id.clone())
        });
        if let Some(id) = active_from_api.filter(|id| !id.is_empty()) {
            return Some(id);
        }
        opts.first().map(|o| o.id.clone())
    });

    files::watch(
        move || {
            if !chat.details.get() {
                return String::new();
            }
            match resolved_id.get() {
                Some(id) if !id.is_empty() && id != FALLBACK_SWARM_ID => {
                    chat.api(&format!("/api/swarms/{id}"))
                }
                _ => String::new(),
            }
        },
        swarm_refresh,
        detail_res,
    );

    // Live 1.5s polling while any turn or swarm session is running.
    if let Ok(timer) = set_interval_with_handle(
        move || {
            if document().hidden() || chat.details.try_get_untracked() != Some(true) {
                return;
            }
            let turn_running = chat.turns.with_untracked(|rows| {
                rows.as_ref()
                    .is_some_and(|list| list.iter().any(Turn::active))
            });
            let swarm_running = sessions
                .try_with_untracked(|list| list.iter().any(|s| s.running))
                .unwrap_or(false);
            let detail_running = detail_res
                .try_with_untracked(|res| {
                    res.as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .is_some_and(|d| d.swarm.is_running())
                })
                .unwrap_or(false);
            if turn_running || swarm_running || detail_running {
                let _ = swarm_refresh.try_update(|n| *n = n.wrapping_add(1));
            }
        },
        Duration::from_millis(1500),
    ) {
        on_cleanup(move || timer.clear());
    }

    let effective_detail = Memo::new(move |_| {
        let id = resolved_id.get();
        if let Some(ref target) = id {
            if target != FALLBACK_SWARM_ID {
                if let Some(Ok(detail)) = detail_res.get() {
                    if detail.swarm.id == *target
                        || !detail.workers.is_empty()
                        || !detail.events.is_empty()
                    {
                        return Some(detail);
                    }
                }
            }
        }
        let snap = snapshot.get();
        snap.has_swarm.then(|| synthesize_fallback_detail(&snap))
    });

    let on_jump_seq = Callback::new(move |seq: u64| {
        jump_seq.set(Some(seq));
        active_tab.set(SwarmTab::Graph);
    });
    let on_open_subagents = Callback::new(move |()| {
        active_tab.set(SwarmTab::Subagents);
    });

    view! {
        <section class="swarm-panel bs-root" aria-label="Swarm studio">
            {move || {
                let has_backend = resolved_id
                    .get()
                    .as_deref()
                    .is_some_and(|id| id != FALLBACK_SWARM_ID);
                let detail = effective_detail.get();
                let snap = snapshot.get();
                if detail.is_none() && !snap.has_swarm && !has_backend {
                    return empty_state(chat).into_any();
                }

                let session_list = sessions.get();
                let current_id = resolved_id.get().unwrap_or_default();
                let event_count = detail.as_ref().map_or(0, |d| d.events.len());
                let worker_count = detail.as_ref().map_or(0, |d| d.workers.len());
                let active_workers = detail.as_ref().map_or(0, |d| {
                    d.workers.iter().filter(|w| w.status_kind().is_active()).count()
                });
                let worker_badge_num = if active_workers > 0 { active_workers } else { worker_count };
                let worker_badge_tone = if active_workers > 0 { "is-info" } else { "is-neutral" };
                let show_session_bar = !session_list.is_empty() || !narrow.get();

                view! {
                    {show_session_bar.then(|| view! {
                        <div class="swarm-studio-bar">
                            {if session_list.len() > 1 {
                                view! {
                                    <div class="swarm-select-wrap swarm-session-wrap">
                                        <select class="swarm-select__native swarm-session-select"
                                            aria-label="Select swarm session"
                                            prop:value=current_id.clone()
                                            on:change=move |ev| {
                                                let val = event_target_value(&ev);
                                                if !val.is_empty() {
                                                    selected_swarm_id.set(Some(val));
                                                    swarm_refresh.update(|n| *n = n.wrapping_add(1));
                                                }
                                            }>
                                            {session_list.into_iter().map(|opt| {
                                                let label = if opt.running {
                                                    format!("● {}", opt.label)
                                                } else {
                                                    opt.label
                                                };
                                                view! { <option value=opt.id>{label}</option> }
                                            }).collect_view()}
                                        </select>
                                        <span class="swarm-select__chev" aria-hidden="true" inner_html=CHEVRON_DOWN_ICON></span>
                                    </div>
                                }.into_any()
                            } else if let Some(only) = session_list.into_iter().next() {
                                let title = only.label.clone();
                                view! {
                                    <div class="swarm-studio-bar__title" title=title>
                                        {only.running.then(|| view! { <span class="swarm-studio-bar__dot" aria-hidden="true"></span> })}
                                        <span class="swarm-studio-bar__name">{only.label}</span>
                                    </div>
                                }.into_any()
                            } else {
                                view! { <span class="swarm-studio-bar__label">"Swarm Studio"</span> }.into_any()
                            }}
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-goal__wide"
                                hidden=move || narrow.get()
                                aria-pressed=move || wide.get().to_string()
                                title=move || if wide.get() { "Switch to compact sidepanel" } else { "Expand sidepanel to wide Studio view" }
                                on:click=move |_| wide.update(|value| *value = !*value)>
                                <span class="appearance-icon" inner_html=move || if wide.get() { COMPACT_ICON } else { EXPAND_ICON }></span>
                                <span>{move || if wide.get() { "Compact" } else { "Wide view" }}</span>
                            </button>
                        </div>
                    })}

                    <div class="swarm-subtabs" role="tablist" aria-label="Swarm Studio views">
                        <button type="button" role="tab" class="swarm-subtabs__tab"
                            class:is-active=move || active_tab.get() == SwarmTab::Overview
                            aria-selected=move || (active_tab.get() == SwarmTab::Overview).to_string()
                            on:click=move |_| active_tab.set(SwarmTab::Overview)>
                            <span>"Overview"</span>
                        </button>
                        <button type="button" role="tab" class="swarm-subtabs__tab"
                            class:is-active=move || active_tab.get() == SwarmTab::Feed
                            aria-selected=move || (active_tab.get() == SwarmTab::Feed).to_string()
                            on:click=move |_| active_tab.set(SwarmTab::Feed)>
                            <span>"Feed"</span>
                            <span class="k-badge is-neutral swarm-subtabs__badge">{event_count.to_string()}</span>
                        </button>
                        <button type="button" role="tab" class="swarm-subtabs__tab"
                            class:is-active=move || active_tab.get() == SwarmTab::Subagents
                            aria-selected=move || (active_tab.get() == SwarmTab::Subagents).to_string()
                            on:click=move |_| active_tab.set(SwarmTab::Subagents)>
                            <span>"Subagents"</span>
                            <span class=format!("k-badge swarm-subtabs__badge {worker_badge_tone}")>{worker_badge_num.to_string()}</span>
                        </button>
                        <button type="button" role="tab" class="swarm-subtabs__tab"
                            class:is-active=move || active_tab.get() == SwarmTab::Graph
                            aria-selected=move || (active_tab.get() == SwarmTab::Graph).to_string()
                            on:click=move |_| active_tab.set(SwarmTab::Graph)>
                            <span>"Graph"</span>
                        </button>
                    </div>

                    <div class="swarm-studio-body">
                        {move || match active_tab.get() {
                            SwarmTab::Overview => {
                                if let Some(d) = effective_detail.get() {
                                    if !d.is_synthetic() {
                                        swarm_overview::view_backend_swarm(
                                            chat,
                                            d,
                                            on_jump_seq,
                                            on_open_subagents,
                                        )
                                        .into_any()
                                    } else {
                                        swarm_overview::view_project_delegation(chat, snapshot.get())
                                            .into_any()
                                    }
                                } else {
                                    files::loading("Loading swarm details…").into_any()
                                }
                            }
                            SwarmTab::Feed => {
                                swarm_feed::view(chat, effective_detail, on_jump_seq).into_any()
                            }
                            SwarmTab::Subagents => {
                                swarm_workers::view(chat, effective_detail, swarm_refresh).into_any()
                            }
                            SwarmTab::Graph => {
                                swarm_network::view(chat, effective_detail, jump_seq).into_any()
                            }
                        }}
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
            <h3 class="swarm-empty__title">"Swarm Studio"</h3>
            <p class="swarm-empty__desc">
                "Start a message with "<code>"/swarm <goal>"</code>
                " to coordinate specialist agents or subagents in parallel. Live status, shared board messages, subagents, and interactive graph replay appear here."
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
