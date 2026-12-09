use std::collections::HashSet;

use super::super::delegations::open_workspace_file;
use super::super::swarm_api::{format_clock_ms, SwarmDetailResponse};
use super::super::swarm_data::{avatar_hue_class, avatar_initial, compact_line, file_basename};
use super::super::swarm_rich_text::render_rich_message;
use super::{
    extract_progress_milestones, find_primary_html, is_image_file, ProgressMilestone,
    EXPAND_STAGE_ICON,
};
use crate::conversation::*;

pub(in super::super) fn view_progress_card(
    chat: Chat,
    detail: &SwarmDetailResponse,
    on_jump_seq: Callback<u64>,
) -> impl IntoView {
    let milestones = extract_progress_milestones(detail);
    let count = milestones.len();
    let selected_idx = RwSignal::new(count.saturating_sub(1));
    let compare_now = RwSignal::new(false);

    let all_files = detail.all_files();
    let primary_html = find_primary_html(&all_files);
    let worker_total = detail.workers.len();
    let swarm_running = detail.swarm.is_running();
    let workspace_root = detail.swarm.workspace_root.clone();
    let known_members = detail.participant_keys();
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = StoredValue::new(icons.file);
    let milestones_store = StoredValue::new(milestones);
    let primary_html_store = StoredValue::new(primary_html);
    let fallback_file = StoredValue::new(all_files.first().cloned());

    let on_scrubber_key = move |event: web_sys::KeyboardEvent| {
        if count <= 1 {
            return;
        }
        match event.key().as_str() {
            "ArrowLeft" => {
                event.prevent_default();
                selected_idx.update(|i| *i = i.saturating_sub(1));
            }
            "ArrowRight" => {
                event.prevent_default();
                selected_idx.update(|i| {
                    *i = (*i + 1).min(count - 1);
                    if *i + 1 >= count {
                        compare_now.set(false);
                    }
                });
            }
            "Home" => {
                event.prevent_default();
                selected_idx.set(0);
            }
            "End" => {
                event.prevent_default();
                selected_idx.set(count - 1);
                compare_now.set(false);
            }
            _ => {}
        }
    };

    view! {
        <section class="swarm-ov-progress" aria-label="Deliverable progress preview">
            {move || {
                let idx = selected_idx.get().min(count.saturating_sub(1));
                let is_latest = idx + 1 >= count;
                let active = milestones_store.with_value(|list| list[idx].clone());
                let html_opt = primary_html_store.get_value();
                let clock = (active.created_at > 0).then(|| format_clock_ms(active.created_at));
                let can_compare = !is_latest && html_opt.is_some();
                let is_comparing = can_compare && compare_now.get();
                let show_live_html = html_opt.is_some() && (is_latest || active.has_html) && !is_comparing;

                let target_file = if show_live_html || is_comparing {
                    html_opt.clone().or_else(|| active.active_file.clone())
                } else {
                    active
                        .active_file
                        .clone()
                        .or_else(|| html_opt.clone())
                        .or_else(|| fallback_file.get_value())
                };
                let open_btn_file = target_file.clone();
                let expand_btn_file = target_file;

                let stage_badge = if is_latest {
                    let prefix = if swarm_running { "Live" } else { "Now" };
                    match html_opt.as_ref().or(active.active_file.as_ref()) {
                        Some(f) => format!("{prefix} · {}", file_basename(f)),
                        None => prefix.to_owned(),
                    }
                } else {
                    match active.active_file.as_ref() {
                        Some(f) => format!("#{} · {} · {}", active.seq, active.display_sender, file_basename(f)),
                        None => format!("#{} · {}", active.seq, active.display_sender),
                    }
                };

                let caption = compact_line(&active.summary, 110);
                let subcaption = format!("{} of {worker_total} tasks done", active.done_count);

                view! {
                    <div class="swarm-ov-progress__head">
                        <div class="swarm-ov-progress__eyebrow">
                            <span class="swarm-ov-eyebrow">"PROGRESS"</span>
                            {clock.map(|t| view! { <span class="swarm-ov-progress__time">{t}</span> })}
                        </div>
                        <div class="swarm-ov-progress__actions">
                            {can_compare.then(|| view! {
                                <button type="button" class="swarm-ov-action-btn"
                                    class:is-active=move || compare_now.get()
                                    aria-pressed=move || compare_now.get().to_string()
                                    on:click=move |_| compare_now.update(|v| *v = !*v)>
                                    "Compare with now"
                                </button>
                            })}
                            {open_btn_file.map(|rel| view! {
                                <button type="button" class="swarm-ov-action-btn"
                                    on:click=move |_| open_workspace_file(chat, &rel)>
                                    "Open file"
                                </button>
                            })}
                        </div>
                    </div>

                    <div class="swarm-ov-stage" class:is-compare=is_comparing>
                        {if is_comparing {
                            let html_file = html_opt.unwrap_or_default();
                            let now_badge = format!("Now · {}", file_basename(&html_file));
                            let render_url = files::url(
                                &format!("{}/panel/workspace/file", chat.base()),
                                &[("path", &html_file), ("preview", "render")],
                            );
                            let html_for_expand = html_file.clone();
                            view! {
                                <div class="swarm-ov-stage__pane">
                                    <div class="swarm-ov-stage__bar">
                                        <span class="swarm-ov-stage__badge">{stage_badge}</span>
                                    </div>
                                    {render_milestone_snapshot(
                                        chat,
                                        &active,
                                        &known_members,
                                        &workspace_root,
                                        file_icon.get_value(),
                                        on_jump_seq,
                                    )}
                                </div>
                                <div class="swarm-ov-stage__pane">
                                    <div class="swarm-ov-stage__bar">
                                        <span class="swarm-ov-stage__badge is-now">
                                            {swarm_running.then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                                            {now_badge}
                                        </span>
                                        <button type="button" class="swarm-ov-stage__expand"
                                            aria-label="Open deliverable in Files"
                                            title="Open deliverable in Files"
                                            on:click=move |_| open_workspace_file(chat, &html_for_expand)>
                                            <span class="swarm-icon" inner_html=EXPAND_STAGE_ICON></span>
                                        </button>
                                    </div>
                                    <iframe
                                        title="Swarm deliverable preview"
                                        sandbox="allow-scripts"
                                        referrerpolicy="no-referrer"
                                        class="swarm-ov-stage__iframe"
                                        src=render_url
                                    ></iframe>
                                </div>
                            }
                            .into_any()
                        } else if show_live_html {
                            let html_file = html_opt.unwrap_or_default();
                            let render_url = files::url(
                                &format!("{}/panel/workspace/file", chat.base()),
                                &[("path", &html_file), ("preview", "render")],
                            );
                            view! {
                                <div class="swarm-ov-stage__bar">
                                    <span class="swarm-ov-stage__badge" class:is-now=is_latest>
                                        {(is_latest && swarm_running).then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                                        {stage_badge}
                                    </span>
                                    {expand_btn_file.map(|rel| view! {
                                        <button type="button" class="swarm-ov-stage__expand"
                                            aria-label="Open deliverable in Files"
                                            title="Open deliverable in Files"
                                            on:click=move |_| open_workspace_file(chat, &rel)>
                                            <span class="swarm-icon" inner_html=EXPAND_STAGE_ICON></span>
                                        </button>
                                    })}
                                </div>
                                <iframe
                                    title="Swarm deliverable preview"
                                    sandbox="allow-scripts"
                                    referrerpolicy="no-referrer"
                                    class="swarm-ov-stage__iframe"
                                    src=render_url
                                ></iframe>
                            }
                            .into_any()
                        } else {
                            view! {
                                <div class="swarm-ov-stage__bar">
                                    <span class="swarm-ov-stage__badge" class:is-now=is_latest>
                                        {(is_latest && swarm_running).then(|| view! { <span class="swarm-pulse-dot" aria-hidden="true"></span> })}
                                        {stage_badge}
                                    </span>
                                    {expand_btn_file.map(|rel| view! {
                                        <button type="button" class="swarm-ov-stage__expand"
                                            aria-label="Open deliverable in Files"
                                            title="Open deliverable in Files"
                                            on:click=move |_| open_workspace_file(chat, &rel)>
                                            <span class="swarm-icon" inner_html=EXPAND_STAGE_ICON></span>
                                        </button>
                                    })}
                                </div>
                                {render_milestone_snapshot(
                                    chat,
                                    &active,
                                    &known_members,
                                    &workspace_root,
                                    file_icon.get_value(),
                                    on_jump_seq,
                                )}
                            }
                            .into_any()
                        }}
                    </div>

                    <div class="swarm-ov-progress__foot">
                        <p class="swarm-ov-progress__caption">{caption}</p>
                        <p class="swarm-ov-progress__sub">{subcaption}</p>
                        {(count > 1).then(|| {
                            let stops: Vec<(usize, String)> = milestones_store.with_value(|list| {
                                list.iter()
                                    .enumerate()
                                    .map(|(i, m)| {
                                        let label = if m.seq > 0 {
                                            format!("Milestone {} of {}: #{} {}", i + 1, count, m.seq, m.display_sender)
                                        } else {
                                            format!("Milestone {} of {}", i + 1, count)
                                        };
                                        (i, label)
                                    })
                                    .collect()
                            });
                            view! {
                                <div class="swarm-ov-scrubber"
                                    tabindex="0"
                                    role="group"
                                    aria-label="Progress milestones"
                                    on:keydown=on_scrubber_key>
                                    <span class="swarm-ov-scrubber__rail" aria-hidden="true"></span>
                                    {stops.into_iter().map(|(i, label)| {
                                        let is_active = i == idx;
                                        let is_past = i < idx;
                                        view! {
                                            <button type="button" class="swarm-ov-scrubber__stop"
                                                class:is-active=is_active
                                                class:is-past=is_past
                                                title=label.clone()
                                                aria-label=label
                                                aria-current=if is_active { "step" } else { "false" }
                                                on:click=move |_| {
                                                    selected_idx.set(i);
                                                    if i + 1 >= count {
                                                        compare_now.set(false);
                                                    }
                                                }>
                                                <span class="swarm-ov-scrubber__dot" aria-hidden="true"></span>
                                            </button>
                                        }
                                    }).collect_view()}
                                </div>
                            }
                        })}
                    </div>
                }
            }}
        </section>
    }
}

fn render_milestone_snapshot(
    chat: Chat,
    milestone: &ProgressMilestone,
    known_members: &HashSet<String>,
    workspace_root: &str,
    file_icon: String,
    on_jump_seq: Callback<u64>,
) -> impl IntoView {
    let initial = avatar_initial(&milestone.display_sender);
    let hue = avatar_hue_class(&milestone.sender);
    let seq = milestone.seq;
    let sender = format!("@{}", milestone.display_sender.trim_start_matches('@'));
    let role = milestone.role.clone();
    let targets = format_targets(&milestone.mentions, milestone.broadcast);
    let image_file = milestone.files.iter().find(|f| is_image_file(f)).cloned();
    let files = milestone.files.clone();

    view! {
        <div class="swarm-ov-snapshot">
            <div class="swarm-ov-snapshot__head">
                <span class=format!("swarm-avatar swarm-avatar--sm {hue}") aria-hidden="true">{initial}</span>
                <div class="swarm-ov-snapshot__who">
                    <strong class="swarm-ov-snapshot__sender">{sender}</strong>
                    {role.map(|r| view! { <span class="swarm-ov-snapshot__role">{r}</span> })}
                    {targets.map(|t| view! {
                        <span class="swarm-ov-snapshot__targets">{format!("→ {t}")}</span>
                    })}
                </div>
                {(seq > 0).then(|| view! {
                    <button type="button" class="swarm-seq-pill"
                        title=format!("Inspect #{seq} in Graph")
                        on:click=move |_| on_jump_seq.run(seq)>
                        {format!("#{seq}")}
                    </button>
                })}
            </div>

            {image_file.map(|img_rel| {
                let img_url = files::url(
                    &format!("{}/panel/workspace/file", chat.base()),
                    &[("path", &img_rel), ("preview", "image")],
                );
                let alt = file_basename(&img_rel);
                view! {
                    <img class="swarm-ov-snapshot__img" src=img_url alt=alt />
                }
            })}

            <div class="swarm-ov-snapshot__body">
                {render_rich_message(Some(chat), &milestone.full_text, Some(known_members), workspace_root)}
            </div>

            {(!files.is_empty()).then(|| view! {
                <div class="swarm-handoff__files" aria-label="Milestone deliverables">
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
        </div>
    }
}

fn format_targets(mentions: &[String], broadcast: bool) -> Option<String> {
    let mut parts: Vec<String> = mentions
        .iter()
        .map(|m| format!("@{}", m.trim_start_matches('@')))
        .collect();
    if broadcast {
        parts.push("@all".to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}
