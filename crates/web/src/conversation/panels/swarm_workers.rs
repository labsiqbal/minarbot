use std::collections::HashSet;

use super::delegations::open_workspace_file;
use super::swarm_api::{SwarmDetailResponse, SwarmWorker};
use super::swarm_data::{avatar_hue_class, avatar_initial, file_basename};
use super::swarm_rich_text::render_rich_message_clamped;
use crate::conversation::*;

pub(super) fn view(
    chat: Chat,
    detail: Memo<Option<SwarmDetailResponse>>,
    refresh: RwSignal<u32>,
) -> impl IntoView {
    let stopping = RwSignal::new(HashSet::<String>::new());
    let stop_error = RwSignal::new(None::<String>);
    let expanded_briefs = RwSignal::new(HashSet::<String>::new());
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = StoredValue::new(icons.file);

    let trigger_stop = move |swarm_id: String, worker_name: String| {
        if swarm_id.is_empty() || worker_name.is_empty() {
            return;
        }
        let key = format!("{swarm_id}:{worker_name}");
        stopping.update(|set| {
            set.insert(key.clone());
        });
        stop_error.set(None);
        let url = chat.api(&format!(
            "/api/swarms/{swarm_id}/workers/{worker_name}/stop"
        ));
        leptos::task::spawn_local(async move {
            let result = crate::api::post::<Value>(&url, &serde_json::json!({})).await;
            let _ = stopping.try_update(|set| {
                set.remove(&key);
            });
            match result {
                Ok(_) => {
                    let _ = refresh.try_update(|n| *n = n.wrapping_add(1));
                }
                Err(message) => {
                    let _ = stop_error.try_set(Some(message));
                }
            }
        });
    };

    view! {
        <div class="swarm-workers">
            {move || {
                stop_error.get().map(|err| view! {
                    <div class="swarm-handoff__error" role="alert">{err}</div>
                })
            }}
            {move || {
                let Some(data) = detail.get() else {
                    return view! { <div class="swarm-sub-empty">"No subagents spawned yet."</div> }.into_any();
                };
                let can_stop = data.supports_stop();
                let swarm_id = data.swarm.id.clone();
                let workspace_root = data.swarm.workspace_root.clone();
                let known_members = data.participant_keys();
                let coord_name = data.swarm.coordinator_label();
                let coord_initial = avatar_initial(&coord_name);
                let coord_hue = avatar_hue_class(&coord_name);
                let (coord_label, coord_tone) = data.swarm.status_badge();
                let coord_working = data.swarm.is_running();
                let coord_posts = data
                    .events
                    .iter()
                    .filter(|e| e.sender.eq_ignore_ascii_case("coordinator"))
                    .count();
                let worker_count = data.workers.len();
                let active_workers = data
                    .workers
                    .iter()
                    .filter(|w| w.status_kind().is_active())
                    .count();
                let max_parallel = data.swarm.max_parallel;
                let summary_line = if max_parallel > 0 {
                    format!(
                        "{active_workers} active · {worker_count} {} · max {max_parallel} parallel",
                        if worker_count == 1 { "subagent" } else { "subagents" }
                    )
                } else {
                    format!(
                        "{active_workers} active · {worker_count} {}",
                        if worker_count == 1 { "subagent" } else { "subagents" }
                    )
                };
                let all_key = format!("{swarm_id}:all");
                let stop_all_id = swarm_id.clone();
                let f_icon = file_icon.get_value();
                let goal_trimmed = data.swarm.goal.trim().to_owned();
                let goal_long = goal_trimmed.chars().count() > 260 || goal_trimmed.lines().count() > 4;

                view! {
                    <div class="swarm-workers__bar">
                        <span class="swarm-workers__summary">{summary_line}</span>
                        {(can_stop && active_workers > 0).then(|| {
                            let all_key_busy = all_key.clone();
                            view! {
                                <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-stop-btn"
                                    disabled=move || stopping.with(|set| set.contains(&all_key_busy))
                                    on:click=move |_| trigger_stop(stop_all_id.clone(), "all".into())>
                                    {move || if stopping.with(|set| set.contains(&all_key)) { "Stopping…" } else { "Stop all" }}
                                </button>
                            }
                        })}
                    </div>

                    <article class="swarm-agent is-lead">
                        <div class="swarm-agent__head">
                            <span class=format!("swarm-avatar {coord_hue}") aria-hidden="true">
                                {coord_initial}
                                <span class=if coord_working { "swarm-status-dot is-working" } else { "swarm-status-dot is-done" }></span>
                            </span>
                            <div class="swarm-agent__identity">
                                <div class="swarm-agent__name-row">
                                    <strong class="swarm-agent__name">{coord_name}</strong>
                                    <span class="swarm-tag">"Coordinator"</span>
                                    <span class=format!("k-badge swarm-agent__badge {coord_tone}")>
                                        {coord_working.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                                        {coord_label}
                                    </span>
                                </div>
                                <div class="swarm-agent__sub">
                                    <span class="swarm-agent__role">"Orchestrates subagents & shared board"</span>
                                </div>
                            </div>
                        </div>
                        {(!goal_trimmed.is_empty()).then(|| {
                            let clamp_sig = goal_long.then(|| {
                                Signal::derive(move || !expanded_briefs.with(|s| s.contains("__coordinator__")))
                            });
                            view! {
                                <div class="swarm-worker-card__brief">
                                    {render_rich_message_clamped(
                                        Some(chat),
                                        &goal_trimmed,
                                        Some(&known_members),
                                        &workspace_root,
                                        clamp_sig,
                                    )}
                                    {goal_long.then(|| view! {
                                        <button type="button" class="swarm-board-row__more"
                                            aria-expanded=move || expanded_briefs.with(|s| s.contains("__coordinator__")).to_string()
                                            on:click=move |_| {
                                                expanded_briefs.update(|s| {
                                                    if !s.remove("__coordinator__") {
                                                        s.insert("__coordinator__".into());
                                                    }
                                                });
                                            }>
                                            {move || if expanded_briefs.with(|s| s.contains("__coordinator__")) {
                                                "Show less"
                                            } else {
                                                "Show more"
                                            }}
                                        </button>
                                    })}
                                </div>
                            }
                        })}
                        <div class="swarm-agent__foot">
                            <span>{format!("{coord_posts} board {} · {} total events", if coord_posts == 1 { "post" } else { "posts" }, data.events.len())}</span>
                        </div>
                    </article>

                    {if data.workers.is_empty() {
                        view! { <div class="swarm-sub-empty">"Waiting for coordinator to spawn subagents…"</div> }.into_any()
                    } else {
                        let inferred_parents = data.inferred_parent_map();
                        let cards: Vec<(SwarmWorker, Option<String>)> = data
                            .workers
                            .iter()
                            .take(24)
                            .map(|w| (w.clone(), data.peer_parent_for(w, &inferred_parents)))
                            .collect();
                        view! {
                            <div class="swarm-workers__grid">
                                {cards.into_iter().map(move |(worker, peer_parent)| {
                                    worker_card(
                                        chat,
                                        swarm_id.clone(),
                                        workspace_root.clone(),
                                        known_members.clone(),
                                        can_stop,
                                        worker,
                                        peer_parent,
                                        stopping,
                                        expanded_briefs,
                                        trigger_stop,
                                        f_icon.clone(),
                                    )
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }}
                }.into_any()
            }}
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_card(
    chat: Chat,
    swarm_id: String,
    workspace_root: String,
    known_members: HashSet<String>,
    can_stop: bool,
    worker: SwarmWorker,
    peer_parent: Option<String>,
    stopping: RwSignal<HashSet<String>>,
    expanded_briefs: RwSignal<HashSet<String>>,
    trigger_stop: impl Fn(String, String) + Copy + 'static,
    file_icon: String,
) -> impl IntoView {
    let status = worker.status_kind();
    let is_active = status.is_active();
    let initial = avatar_initial(&worker.name);
    let hue = avatar_hue_class(&worker.name);
    let harness = worker.harness_summary();
    let isolation = worker.isolation_label();
    let branch_title = worker
        .branch_name
        .as_deref()
        .map(|b| format!("Isolation: {isolation} ({b})"))
        .unwrap_or_else(|| format!("Isolation: {isolation}"));
    let read_only = worker.read_only;
    let wake_count = worker.wake_count;
    let stop_key = format!("{swarm_id}:{}", worker.name);
    let stop_key_label = stop_key.clone();
    let worker_name_for_stop = worker.name.clone();
    let brief_key = worker.name.clone();
    let files = worker.clean_files(&workspace_root);
    let seq_meta = format!(
        "read #{} · post #{}",
        worker.last_read_seq, worker.last_post_seq
    );

    view! {
        <article class="swarm-agent swarm-worker-card" class:is-attention=matches!(status, super::swarm_api::WorkerStatus::Failed | super::swarm_api::WorkerStatus::Blocked)>
            <div class="swarm-agent__head">
                <span class=format!("swarm-avatar {hue}") aria-hidden="true">
                    {initial}
                    <span class=status.dot_class()></span>
                </span>
                <div class="swarm-agent__identity">
                    <div class="swarm-agent__name-row">
                        <strong class="swarm-agent__name">{worker.name}</strong>
                        <span class=format!("k-badge swarm-agent__badge {}", status.badge_class())>
                            {is_active.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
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
                        {harness.map(|pill| {
                            let title = pill.clone();
                            view! {
                                <span class="swarm-model-pill" title=title>{pill}</span>
                            }
                        })}
                        <span class="swarm-meta-pill" title=branch_title>{isolation}</span>
                        {read_only.then(|| view! {
                            <span class="swarm-meta-pill is-readonly">"read-only"</span>
                        })}
                    </div>
                </div>
            </div>

            {worker.brief.filter(|b| !b.trim().is_empty()).map(|brief| {
                let is_long = brief.chars().count() > 260 || brief.lines().count() > 4;
                let key_check = brief_key.clone();
                let key_aria = brief_key.clone();
                let key_toggle = brief_key.clone();
                let key_label = brief_key;
                let clamp_sig = is_long.then(|| {
                    Signal::derive(move || !expanded_briefs.with(|s| s.contains(&key_check)))
                });
                view! {
                    <div class="swarm-worker-card__brief">
                        {render_rich_message_clamped(
                            Some(chat),
                            &brief,
                            Some(&known_members),
                            &workspace_root,
                            clamp_sig,
                        )}
                        {is_long.then(|| view! {
                            <button type="button" class="swarm-board-row__more"
                                aria-expanded=move || expanded_briefs.with(|s| s.contains(&key_aria)).to_string()
                                on:click=move |_| {
                                    let k = key_toggle.clone();
                                    expanded_briefs.update(|s| {
                                        if !s.remove(&k) {
                                            s.insert(k);
                                        }
                                    });
                                }>
                                {move || if expanded_briefs.with(|s| s.contains(&key_label)) {
                                    "Show less"
                                } else {
                                    "Show more"
                                }}
                            </button>
                        })}
                    </div>
                }
            })}

            {worker.error.filter(|e| !e.trim().is_empty()).map(|err| view! {
                <div class="swarm-handoff__error" role="alert">{err}</div>
            })}

            {(!files.is_empty()).then(|| view! {
                <div class="swarm-handoff__files" aria-label="Touched files">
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

            <div class="swarm-agent__foot">
                <span class="swarm-worker-card__seq">{seq_meta}</span>
                {(can_stop && is_active).then(|| view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-stop-btn"
                        disabled=move || stopping.with(|set| set.contains(&stop_key))
                        on:click=move |_| trigger_stop(swarm_id.clone(), worker_name_for_stop.clone())>
                        {move || if stopping.with(|set| set.contains(&stop_key_label)) { "Stopping…" } else { "Stop" }}
                    </button>
                })}
            </div>
        </article>
    }
}
