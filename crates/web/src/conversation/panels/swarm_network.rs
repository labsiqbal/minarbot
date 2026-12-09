use std::time::Duration;

use super::delegations::open_workspace_file;
use super::swarm_api::{format_clock_ms, format_elapsed_ms, SwarmDetailResponse};
use super::swarm_data::file_basename;
use super::swarm_feed::render_rich_message_for;
use super::swarm_files::compact_line;
use super::swarm_gif_canvas::export_network_gif;
use super::swarm_graph::{
    build_graph_scene, step_delay_ms, EdgeKind, GraphMode, GraphOptions, PacingMode,
};
use crate::conversation::*;

pub(super) fn view(
    chat: Chat,
    detail: Memo<Option<SwarmDetailResponse>>,
    jump_seq: RwSignal<Option<u64>>,
) -> impl IntoView {
    let mode = RwSignal::new(GraphMode::Traffic);
    let hide_idle = RwSignal::new(false);
    let expand_broadcasts = RwSignal::new(false);
    let pacing = RwSignal::new(PacingMode::Even);
    let speed = RwSignal::new(1.0_f64);
    let live = RwSignal::new(true);
    let playing = RwSignal::new(false);
    let step = RwSignal::new(1_usize);
    let selected_node = RwSignal::new(None::<String>);
    let exporting = RwSignal::new(false);
    let export_status = RwSignal::new(None::<(bool, String)>);

    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = StoredValue::new(icons.file);

    // Follow live head when `live` is on, and clamp step when event count changes.
    Effect::new(move |_| {
        let total = detail.with(|d| d.as_ref().map_or(0, |v| v.events.len()));
        if total == 0 {
            step.set(0);
            playing.set(false);
        } else if live.get() {
            step.set(total);
        } else {
            let cur = step.get_untracked();
            if cur == 0 || cur > total {
                step.set(total);
            }
        }
    });

    // Honor `#seq` jump requests from the Feed tab.
    Effect::new(move |_| {
        if let Some(target_seq) = jump_seq.get() {
            if let Some(idx) = detail.with(|d| {
                d.as_ref().and_then(|v| {
                    let sorted = v.sorted_events();
                    sorted
                        .iter()
                        .position(|ev| ev.seq == target_seq)
                        .map(|i| i + 1)
                })
            }) {
                live.set(false);
                playing.set(false);
                step.set(idx);
            }
            jump_seq.set(None);
        }
    });

    // Chained auto-play replay timer respecting pacing and speed.
    let play_timer = StoredValue::new_local(None::<leptos::leptos_dom::helpers::TimeoutHandle>);
    on_cleanup(move || {
        if let Some(handle) = play_timer.get_value() {
            handle.clear();
        }
    });
    Effect::new(move |_| {
        if let Some(handle) = play_timer.get_value() {
            handle.clear();
            play_timer.set_value(None);
        }
        if !playing.get() {
            return;
        }
        let cur = step.get();
        let events = detail.with(|d| d.as_ref().map(SwarmDetailResponse::sorted_events).unwrap_or_default());
        let total = events.len();
        if total <= 1 || cur >= total {
            playing.set(false);
            return;
        }
        let delay = step_delay_ms(&events, cur, pacing.get(), speed.get());
        if let Ok(handle) = set_timeout_with_handle(
            move || {
                if playing.try_get_untracked() != Some(true) {
                    return;
                }
                let next = cur + 1;
                if next >= total {
                    let _ = step.try_set(total);
                    let _ = playing.try_set(false);
                } else {
                    let _ = step.try_set(next);
                }
            },
            Duration::from_millis(delay),
        ) {
            play_timer.set_value(Some(handle));
        }
    });

    let scene = Memo::new(move |_| {
        detail.with(|opt| {
            opt.as_ref().map(|d| {
                let opts = GraphOptions {
                    mode: mode.get(),
                    hide_idle: hide_idle.get(),
                    expand_broadcasts: expand_broadcasts.get(),
                };
                build_graph_scene(d, step.get(), opts)
            })
        })
    });

    view! {
        <div class="swarm-network">
            {move || {
                let Some(data) = detail.get() else {
                    return view! { <div class="swarm-sub-empty">"No swarm activity to graph yet."</div> }.into_any();
                };
                let Some(graph) = scene.get() else {
                    return view! { <div class="swarm-sub-empty">"No swarm activity to graph yet."</div> }.into_any();
                };
                let total = graph.total_steps;
                let cur_idx = graph.step_index;
                let can_scrub = total > 0;
                let is_playing = playing.get();
                let is_live = live.get();
                let cur_mode = mode.get();
                let sel_node = selected_node.get();
                let coord_name = data.swarm.coordinator_label();
                let workspace_root = data.swarm.workspace_root.clone();
                let known_members = data.participant_keys();

                let meta_text = if let Some(ev) = &graph.current_event {
                    format!(
                        "{cur_idx} of {total} · #{} at {} ({})",
                        ev.seq,
                        format_clock_ms(ev.created_at),
                        format_elapsed_ms(graph.elapsed_ms)
                    )
                } else {
                    "0 of 0 · Waiting for board events".to_owned()
                };

                let export_detail = data.clone();
                let on_export_gif = move |_| {
                    if exporting.get_untracked() {
                        return;
                    }
                    exporting.set(true);
                    export_status.set(None);
                    let snapshot = export_detail.clone();
                    let opts = GraphOptions {
                        mode: mode.get_untracked(),
                        hide_idle: hide_idle.get_untracked(),
                        expand_broadcasts: expand_broadcasts.get_untracked(),
                    };
                    let p = pacing.get_untracked();
                    let spd = speed.get_untracked();
                    request_animation_frame(move || {
                        let res = export_network_gif(&snapshot, opts, p, spd);
                        let _ = exporting.try_set(false);
                        match res {
                            Ok(bytes) => {
                                let kb = (bytes / 1024).max(1);
                                let _ = export_status.try_set(Some((true, format!("Exported GIF ({kb} KB)"))));
                            }
                            Err(err) => {
                                let _ = export_status.try_set(Some((false, err)));
                            }
                        }
                    });
                };

                let vb = format!("0 0 {} {}", graph.width, graph.height);
                let expand_bc = expand_broadcasts.get();
                let f_icon = file_icon.get_value();
                let at_start = !can_scrub || cur_idx <= 1;
                let at_end = !can_scrub || cur_idx >= total;
                let no_play = total <= 1;

                view! {
                    // Row 1: Transport & Timeline Scrubber Bar
                    <div class="swarm-net-bar swarm-net-bar--transport" role="group" aria-label="Replay transport">
                        <div class="swarm-net-transport">
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-net-btn"
                                title="First event" aria-label="First event"
                                disabled=at_start
                                on:click=move |_| {
                                    live.set(false);
                                    playing.set(false);
                                    step.set(1);
                                }>
                                "|<"
                            </button>
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-net-btn"
                                title="Previous event" aria-label="Previous event"
                                disabled=at_start
                                on:click=move |_| {
                                    live.set(false);
                                    playing.set(false);
                                    step.update(|s| *s = s.saturating_sub(1).max(1));
                                }>
                                "<"
                            </button>
                            <button type="button" class="k-btn k-btn--sm k-btn--secondary swarm-net-btn swarm-net-btn--play"
                                title=if is_playing { "Pause replay" } else { "Play replay" }
                                aria-label=if is_playing { "Pause replay" } else { "Play replay" }
                                disabled=no_play
                                on:click=move |_| {
                                    if playing.get_untracked() {
                                        playing.set(false);
                                    } else {
                                        live.set(false);
                                        if step.get_untracked() >= total {
                                            step.set(1);
                                        }
                                        playing.set(true);
                                    }
                                }>
                                {if is_playing { "⏸" } else { "▶" }}
                            </button>
                            <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-net-btn"
                                title="Next event" aria-label="Next event"
                                disabled=at_end
                                on:click=move |_| {
                                    live.set(false);
                                    playing.set(false);
                                    step.update(|s| *s = (*s + 1).min(total));
                                }>
                                ">"
                            </button>
                        </div>

                        <input
                            type="range"
                            class="swarm-net-scrubber"
                            aria-label="Replay timeline step"
                            min="1"
                            max=total.max(1).to_string()
                            prop:value=cur_idx.max(1).to_string()
                            disabled=!can_scrub
                            on:input=move |ev| {
                                if let Ok(val) = event_target_value(&ev).parse::<usize>() {
                                    playing.set(false);
                                    live.set(val >= total);
                                    step.set(val.clamp(1, total.max(1)));
                                }
                            }
                        />

                        <button type="button" class="swarm-live-btn"
                            class:is-live=is_live
                            aria-pressed=is_live.to_string()
                            on:click=move |_| {
                                playing.set(false);
                                let next_live = !live.get_untracked();
                                live.set(next_live);
                                if next_live && total > 0 {
                                    step.set(total);
                                }
                            }>
                            <span class="swarm-live-dot" aria-hidden="true"></span>
                            <span>"Live"</span>
                        </button>
                    </div>

                    // Row 2: Step Metadata, Mode Switch, and Filter Toggles
                    <div class="swarm-net-bar swarm-net-bar--controls">
                        <span class="swarm-net-meta">{meta_text}</span>
                        <div class="swarm-net-controls-right">
                            <div class="swarm-segmented" role="group" aria-label="Graph layout mode">
                                <button type="button" class="swarm-segmented__btn"
                                    class:is-active=cur_mode == GraphMode::Hierarchy
                                    aria-pressed=(cur_mode == GraphMode::Hierarchy).to_string()
                                    on:click=move |_| mode.set(GraphMode::Hierarchy)>
                                    "Hierarchy"
                                </button>
                                <button type="button" class="swarm-segmented__btn"
                                    class:is-active=cur_mode == GraphMode::Traffic
                                    aria-pressed=(cur_mode == GraphMode::Traffic).to_string()
                                    on:click=move |_| mode.set(GraphMode::Traffic)>
                                    "Traffic"
                                </button>
                            </div>
                            <label class="swarm-toggle">
                                <input type="checkbox" prop:checked=move || hide_idle.get()
                                    on:change=move |ev| hide_idle.set(event_target_checked(&ev)) />
                                <span>"Hide idle"</span>
                            </label>
                            <label class="swarm-toggle">
                                <input type="checkbox" prop:checked=move || expand_broadcasts.get()
                                    on:change=move |ev| expand_broadcasts.set(event_target_checked(&ev)) />
                                <span>"Expand broadcasts"</span>
                            </label>
                        </div>
                    </div>

                    // Row 3: Pacing, Playback Speed, and GIF Export
                    <div class="swarm-net-bar swarm-net-bar--export">
                        <div class="swarm-net-pacing">
                            <select class="k-input swarm-net-select" aria-label="Replay pacing"
                                prop:value=move || match pacing.get() {
                                    PacingMode::Even => "even",
                                    PacingMode::RealTiming => "real",
                                }
                                on:change=move |ev| {
                                    match event_target_value(&ev).as_str() {
                                        "real" => pacing.set(PacingMode::RealTiming),
                                        _ => pacing.set(PacingMode::Even),
                                    }
                                }>
                                <option value="even">"Even pacing"</option>
                                <option value="real">"Real timing"</option>
                            </select>
                            <select class="k-input swarm-net-select" aria-label="Replay speed"
                                prop:value=move || format!("{}", speed.get())
                                on:change=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                        speed.set(v);
                                    }
                                }>
                                <option value="0.5">"0.5×"</option>
                                <option value="1">"1×"</option>
                                <option value="2">"2×"</option>
                                <option value="4">"4×"</option>
                            </select>
                        </div>

                        <div class="swarm-net-export-group">
                            {move || export_status.get().map(|(ok, msg)| view! {
                                <span class=if ok { "swarm-net-export-msg is-ok" } else { "swarm-net-export-msg is-err" }>{msg}</span>
                            })}
                            <button type="button" class="k-btn k-btn--sm k-btn--secondary swarm-net-export-btn"
                                disabled=move || exporting.get() || total == 0
                                on:click=on_export_gif>
                                {move || if exporting.get() { "Exporting…" } else { "↓ Export GIF" }}
                            </button>
                        </div>
                    </div>

                    // Interactive SVG Stage (100% CSP-compliant: zero inline style attributes!)
                    <div class="swarm-net-stage">
                        <svg class="swarm-net-svg" viewBox=vb role="img" aria-label="Swarm communication network graph">
                            <defs>
                                <marker id="swarm-arrow-default" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" class="swarm-svg-arrow is-default" />
                                </marker>
                                <marker id="swarm-arrow-active" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" class="swarm-svg-arrow is-active" />
                                </marker>
                                <marker id="swarm-arrow-broadcast" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" class="swarm-svg-arrow is-broadcast" />
                                </marker>
                            </defs>

                            <g class="swarm-svg-edges">
                                {graph.edges.into_iter().map(|edge| {
                                    let dimmed = sel_node.as_deref().is_some_and(|sel| {
                                        edge.from != sel && edge.to != sel
                                    });
                                    let kind_cls = match edge.kind {
                                        EdgeKind::Direct => "is-direct",
                                        EdgeKind::Broadcast => "is-broadcast",
                                        EdgeKind::Hierarchy => "is-hierarchy",
                                    };
                                    let active_cls = if edge.is_active { "is-active" } else { "" };
                                    let dim_cls = if dimmed { "is-dimmed" } else { "" };
                                    let marker = match edge.kind {
                                        EdgeKind::Hierarchy => "",
                                        EdgeKind::Broadcast => "url(#swarm-arrow-broadcast)",
                                        EdgeKind::Direct if edge.is_active => "url(#swarm-arrow-active)",
                                        EdgeKind::Direct => "url(#swarm-arrow-default)",
                                    };
                                    let dash = if edge.kind == EdgeKind::Broadcast { "4 4" } else { "" };
                                    let show_count = edge.kind == EdgeKind::Direct && edge.count >= 2;
                                    let count_str = edge.count.to_string();
                                    let lx = format!("{:.1}", edge.label_x);
                                    let ly = format!("{:.1}", edge.label_y);
                                    let ly_text = format!("{:.1}", edge.label_y + 3.5);
                                    let sw = format!("{:.2}", edge.stroke_width);
                                    view! {
                                        <g class=format!("swarm-svg-edge {kind_cls} {active_cls} {dim_cls}")>
                                            <path
                                                d=edge.path_d
                                                fill="none"
                                                stroke-width=sw
                                                stroke-dasharray=dash
                                                marker-end=marker
                                            />
                                            {show_count.then(|| view! {
                                                <g class="swarm-svg-count">
                                                    <circle cx=lx.clone() cy=ly r="9.5" />
                                                    <text x=lx y=ly_text text-anchor="middle">{count_str}</text>
                                                </g>
                                            })}
                                        </g>
                                    }
                                }).collect_view()}
                            </g>

                            <g class="swarm-svg-nodes">
                                {graph.nodes.into_iter().map(|node| {
                                    let rx = node.x - node.w * 0.5;
                                    let ry = node.y - node.h * 0.5;
                                    let is_selected = sel_node.as_deref() == Some(node.key.as_str());
                                    let node_key = node.key.clone();
                                    let state_cls = node.state.css_class();
                                    let role_cls = if node.is_coordinator { "is-coord" } else { "is-worker" };
                                    let emphasis_cls = if node.is_sender {
                                        "is-sender"
                                    } else if node.is_mentioned {
                                        "is-mentioned"
                                    } else {
                                        ""
                                    };
                                    let selected_cls = if is_selected { "is-selected" } else { "" };
                                    let inactive_dash = if node.state.is_inactive_pill() { "4 3" } else { "" };
                                    let label = compact_line(&node.label, 15);
                                    let sublabel = compact_line(&node.sublabel, 16);
                                    let show_bc_pill = !expand_bc && node.broadcast_count > 0;
                                    let bc_text = format!("@all {}", node.broadcast_count);

                                    view! {
                                        <g class=format!("swarm-svg-node {role_cls} {state_cls} {emphasis_cls} {selected_cls}")
                                            on:click=move |_| {
                                                selected_node.update(|cur| {
                                                    if cur.as_deref() == Some(node_key.as_str()) {
                                                        *cur = None;
                                                    } else {
                                                        *cur = Some(node_key.clone());
                                                    }
                                                });
                                            }>
                                            <title>{node.tooltip}</title>
                                            {node.status_post_ring.then(|| view! {
                                                <rect
                                                    class="swarm-svg-node__status-ring"
                                                    x=format!("{:.1}", rx - 5.0)
                                                    y=format!("{:.1}", ry - 5.0)
                                                    width=format!("{:.1}", node.w + 10.0)
                                                    height=format!("{:.1}", node.h + 10.0)
                                                    rx="14"
                                                    stroke-dasharray="3 3"
                                                />
                                            })}
                                            <rect
                                                class="swarm-svg-node__pill"
                                                x=format!("{:.1}", rx)
                                                y=format!("{:.1}", ry)
                                                width=format!("{:.1}", node.w)
                                                height=format!("{:.1}", node.h)
                                                rx="11"
                                                stroke-dasharray=inactive_dash
                                            />
                                            <circle
                                                class=format!("swarm-svg-node__dot {state_cls}")
                                                cx=format!("{:.1}", rx + 14.0)
                                                cy=format!("{:.1}", node.y)
                                                r="4"
                                            />
                                            <text
                                                class="swarm-svg-node__label"
                                                x=format!("{:.1}", rx + 24.0)
                                                y=format!("{:.1}", node.y - 2.0)>
                                                {label}
                                            </text>
                                            <text
                                                class="swarm-svg-node__sub"
                                                x=format!("{:.1}", rx + 24.0)
                                                y=format!("{:.1}", node.y + 12.0)>
                                                {sublabel}
                                            </text>
                                            {show_bc_pill.then(|| view! {
                                                <g class="swarm-svg-bc-badge">
                                                    <rect
                                                        x=format!("{:.1}", rx + node.w - 44.0)
                                                        y=format!("{:.1}", ry - 9.0)
                                                        width="46"
                                                        height="16"
                                                        rx="8"
                                                    />
                                                    <text
                                                        x=format!("{:.1}", rx + node.w - 21.0)
                                                        y=format!("{:.1}", ry + 2.0)
                                                        text-anchor="middle">
                                                        {bc_text}
                                                    </text>
                                                </g>
                                            })}
                                        </g>
                                    }
                                }).collect_view()}
                            </g>
                        </svg>
                    </div>

                    // Legend bar
                    <div class="swarm-net-legend" aria-label="Graph legend">
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-line is-solid" aria-hidden="true"></span>
                            <span>"direct @mention (width = count)"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-line is-dashed" aria-hidden="true"></span>
                            <span>"broadcast"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-ring" aria-hidden="true"></span>
                            <span>"status post"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-pill">"@all N"</span>
                            <span>"broadcasts (drawn by Expand broadcasts)"</span>
                        </span>
                    </div>

                    // Bottom Selected #seq Event Card
                    {graph.current_event.map(|ev| {
                        let is_coord = ev.sender.eq_ignore_ascii_case("coordinator");
                        let sender_name = if is_coord { coord_name } else { ev.sender.clone() };
                        let clock = format_clock_ms(ev.created_at);
                        let elapsed = format_elapsed_ms(graph.elapsed_ms);
                        let status_tag = ev.status_tag();
                        let clean_text = ev.clean_text();
                        let files = ev.clean_files(&workspace_root);
                        view! {
                            <article class="swarm-net-event" aria-label="Selected timeline event">
                                <div class="swarm-net-event__head">
                                    <span class="swarm-seq-pill is-static">{format!("#{}", ev.seq)}</span>
                                    <strong class="swarm-net-event__sender">{sender_name}</strong>
                                    {is_coord.then(|| view! { <span class="swarm-tag">"Lead"</span> })}
                                    {status_tag.map(|(label, tone)| view! {
                                        <span class=format!("k-badge {tone}")>{label}</span>
                                    })}
                                    <span class="swarm-net-event__time">{format!("{clock} · {elapsed}")}</span>
                                </div>
                                {render_rich_message_for(&clean_text, &known_members)}
                                {(!files.is_empty()).then(|| view! {
                                    <div class="swarm-handoff__files" aria-label="Event files">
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
                    })}
                }.into_any()
            }}
        </div>
    }
}
