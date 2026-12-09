use std::time::Duration;

use super::delegations::open_workspace_file;
use super::swarm::CHEVRON_DOWN_ICON;
use super::swarm_api::{format_clock_ms, format_elapsed_ms, SwarmDetailResponse};
use super::swarm_data::{avatar_initial, file_basename};
use super::swarm_files::compact_line;
use super::swarm_gif_canvas::export_network_gif;
use super::swarm_graph::{
    build_graph_scene, step_delay_ms, EdgeKind, GraphMode, GraphOptions, NodeStepState, PacingMode,
};
use super::swarm_rich_text::render_rich_message;
use crate::conversation::*;

const SKIP_BACK_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="19 20 9 12 19 4 19 20"/><line x1="5" y1="19" x2="5" y2="5"/></svg>"#;
const CHEVRON_LEFT_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 18l-6-6 6-6"/></svg>"#;
const CHEVRON_RIGHT_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18l6-6-6-6"/></svg>"#;
const PLAY_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7.5 4.8a1 1 0 0 1 1.52-.85l11.2 7.2a1 1 0 0 1 0 1.7l-11.2 7.2a1 1 0 0 1-1.52-.85V4.8z"/></svg>"#;
const PAUSE_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="6" y="4.5" width="4" height="15" rx="1.2"/><rect x="14" y="4.5" width="4" height="15" rx="1.2"/></svg>"#;
const DOWNLOAD_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>"#;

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

    // Honor `#seq` jump requests from the Overview and Feed tabs.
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
        let events = detail
            .with(|d| d.as_ref().map(SwarmDetailResponse::sorted_events).unwrap_or_default());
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
                let hide_idle_on = hide_idle.get();
                let f_icon = file_icon.get_value();
                let at_start = !can_scrub || cur_idx <= 1;
                let at_end = !can_scrub || cur_idx >= total;
                let no_play = total <= 1;

                view! {
                    // Unified, flush control deck above the graph canvas
                    <div class="swarm-graph-deck" aria-label="Graph replay controls">
                        // Row 1: Transport & Precision Scrubber
                        <div class="swarm-deck-row swarm-deck-row--timeline" role="group" aria-label="Replay transport">
                            <div class="swarm-transport">
                                <button type="button" class="swarm-transport__btn"
                                    title="First event" aria-label="First event"
                                    disabled=at_start
                                    on:click=move |_| {
                                        live.set(false);
                                        playing.set(false);
                                        step.set(1);
                                    }>
                                    <span class="swarm-icon" inner_html=SKIP_BACK_ICON></span>
                                </button>
                                <button type="button" class="swarm-transport__btn"
                                    title="Previous event" aria-label="Previous event"
                                    disabled=at_start
                                    on:click=move |_| {
                                        live.set(false);
                                        playing.set(false);
                                        step.update(|s| *s = s.saturating_sub(1).max(1));
                                    }>
                                    <span class="swarm-icon" inner_html=CHEVRON_LEFT_ICON></span>
                                </button>
                                <button type="button" class="swarm-transport__btn swarm-transport__play"
                                    class:is-playing=is_playing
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
                                    <span class="swarm-icon" inner_html=if is_playing { PAUSE_ICON } else { PLAY_ICON }></span>
                                </button>
                                <button type="button" class="swarm-transport__btn"
                                    title="Next event" aria-label="Next event"
                                    disabled=at_end
                                    on:click=move |_| {
                                        live.set(false);
                                        playing.set(false);
                                        step.update(|s| *s = (*s + 1).min(total));
                                    }>
                                    <span class="swarm-icon" inner_html=CHEVRON_RIGHT_ICON></span>
                                </button>
                            </div>

                            <input
                                type="range"
                                class="swarm-scrubber"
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

                        // Row 2: Tabular Readout + Mode Segmented Control & Pill Switches
                        <div class="swarm-deck-row swarm-deck-row--meta">
                            <span class="swarm-deck-meta">{meta_text}</span>
                            <div class="swarm-deck-controls">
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
                                        "Mentions"
                                    </button>
                                </div>

                                <button type="button" role="switch" class="swarm-switch"
                                    class:is-checked=hide_idle_on
                                    aria-checked=hide_idle_on.to_string()
                                    on:click=move |_| hide_idle.update(|v| *v = !*v)>
                                    <span class="swarm-switch__track" aria-hidden="true">
                                        <span class="swarm-switch__thumb"></span>
                                    </span>
                                    <span class="swarm-switch__label">"Hide idle"</span>
                                </button>

                                <button type="button" role="switch" class="swarm-switch"
                                    class:is-checked=expand_bc
                                    aria-checked=expand_bc.to_string()
                                    title="Expand @all broadcasts into individual edges"
                                    on:click=move |_| expand_broadcasts.update(|v| *v = !*v)>
                                    <span class="swarm-switch__track" aria-hidden="true">
                                        <span class="swarm-switch__thumb"></span>
                                    </span>
                                    <span class="swarm-switch__label">"Expand @all"</span>
                                </button>
                            </div>
                        </div>

                        // Row 3: Quiet Pacing, Speed, and GIF Export Toolbar
                        <div class="swarm-deck-row swarm-deck-row--secondary">
                            <div class="swarm-deck-pacing">
                                <div class="swarm-select-wrap swarm-select-wrap--ghost">
                                    <select class="swarm-select__native swarm-select__native--ghost"
                                        aria-label="Replay pacing"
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
                                    <span class="swarm-select__chev" aria-hidden="true" inner_html=CHEVRON_DOWN_ICON></span>
                                </div>

                                <div class="swarm-select-wrap swarm-select-wrap--ghost">
                                    <select class="swarm-select__native swarm-select__native--ghost"
                                        aria-label="Replay speed"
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
                                    <span class="swarm-select__chev" aria-hidden="true" inner_html=CHEVRON_DOWN_ICON></span>
                                </div>
                            </div>

                            <div class="swarm-deck-export">
                                {move || export_status.get().map(|(ok, msg)| view! {
                                    <span class=if ok { "swarm-net-export-msg is-ok" } else { "swarm-net-export-msg is-err" }>{msg}</span>
                                })}
                                <button type="button" class="swarm-export-btn"
                                    disabled=move || exporting.get() || total == 0
                                    on:click=on_export_gif>
                                    <span class="swarm-icon" inner_html=DOWNLOAD_ICON></span>
                                    <span>{move || if exporting.get() { "Exporting…" } else { "Export GIF" }}</span>
                                </button>
                            </div>
                        </div>
                    </div>

                    // Interactive SVG Stage (100% CSP-compliant: zero inline style attributes!)
                    <div class="swarm-net-stage">
                        <svg class="swarm-net-svg" viewBox=vb role="img" aria-label="Swarm communication graph">
                            <defs>
                                <marker id="swarm-arrow-default" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.5" markerHeight="5.5" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-default" />
                                </marker>
                                <marker id="swarm-arrow-active" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.8" markerHeight="5.8" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-active" />
                                </marker>
                                <marker id="swarm-arrow-broadcast" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.5" markerHeight="5.5" orient="auto-start-reverse">
                                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-broadcast" />
                                </marker>
                                <marker id="swarm-arrow-hierarchy" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
                                    <path d="M 1.2 1.8 L 8.8 5 L 1.2 8.2 L 2.8 5 z" class="swarm-svg-arrow is-hierarchy" />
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
                                        EdgeKind::Hierarchy if edge.is_active => "url(#swarm-arrow-active)",
                                        EdgeKind::Hierarchy => "url(#swarm-arrow-hierarchy)",
                                        EdgeKind::Broadcast if edge.is_active => "url(#swarm-arrow-active)",
                                        EdgeKind::Broadcast => "url(#swarm-arrow-broadcast)",
                                        EdgeKind::Direct if edge.is_active => "url(#swarm-arrow-active)",
                                        EdgeKind::Direct => "url(#swarm-arrow-default)",
                                    };
                                    let dash = if edge.kind == EdgeKind::Broadcast { "4 4" } else { "" };
                                    let show_count = edge.kind == EdgeKind::Direct && edge.count >= 2;
                                    let count_str = edge.count.to_string();
                                    let pill_w = if edge.count >= 10 { 24.0 } else { 19.0 };
                                    let pill_x = format!("{:.1}", edge.label_x - pill_w * 0.5);
                                    let pill_y = format!("{:.1}", edge.label_y - 8.0);
                                    let pill_w_str = format!("{:.1}", pill_w);
                                    let lx = format!("{:.1}", edge.label_x);
                                    let ly_text = format!("{:.1}", edge.label_y + 3.2);
                                    let sw = format!("{:.2}", edge.stroke_width);
                                    view! {
                                        <g class=format!("swarm-svg-edge {kind_cls} {active_cls} {dim_cls}")>
                                            <path
                                                d=edge.path_d
                                                fill="none"
                                                stroke-width=sw
                                                stroke-dasharray=dash
                                                stroke-linecap="round"
                                                marker-end=marker
                                            />
                                            {show_count.then(|| view! {
                                                <g class="swarm-svg-count">
                                                    <rect x=pill_x y=pill_y width=pill_w_str height="16" rx="8" />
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
                                    let capsule_r = node.h * 0.5;
                                    let is_selected = sel_node.as_deref() == Some(node.key.as_str());
                                    let is_highlighted = node.is_sender || node.is_mentioned || is_selected;
                                    let is_working = node.state == NodeStepState::Working;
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
                                    let show_bc_pill = !expand_bc && node.broadcast_count > 0;
                                    let bc_text = format!("@all {}", node.broadcast_count);
                                    let bc_w = if node.broadcast_count >= 10 { 48.0 } else { 44.0 };
                                    let bc_x = rx + node.w - bc_w + 2.0;
                                    let bc_y = ry - 8.5;

                                    let is_coord = node.is_coordinator;
                                    let coord_initial = avatar_initial(&node.label);
                                    let show_lead_tag = is_coord && node.label.chars().count() <= 10;
                                    let max_chars = if is_coord {
                                        if show_lead_tag { 10 } else { 15 }
                                    } else {
                                        ((node.w - 36.0) / 6.8).floor().max(8.0) as usize
                                    };
                                    let label = compact_line(&node.label, max_chars);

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

                                            {is_highlighted.then(|| view! {
                                                <rect
                                                    class="swarm-svg-node__glow"
                                                    x=format!("{:.1}", rx - 3.5)
                                                    y=format!("{:.1}", ry - 3.5)
                                                    width=format!("{:.1}", node.w + 7.0)
                                                    height=format!("{:.1}", node.h + 7.0)
                                                    rx=format!("{:.1}", capsule_r + 3.5)
                                                    ry=format!("{:.1}", capsule_r + 3.5)
                                                />
                                            })}

                                            {node.status_post_ring.then(|| view! {
                                                <rect
                                                    class="swarm-svg-node__status-ring"
                                                    x=format!("{:.1}", rx - 5.5)
                                                    y=format!("{:.1}", ry - 5.5)
                                                    width=format!("{:.1}", node.w + 11.0)
                                                    height=format!("{:.1}", node.h + 11.0)
                                                    rx=format!("{:.1}", capsule_r + 5.5)
                                                    ry=format!("{:.1}", capsule_r + 5.5)
                                                    stroke-dasharray="3 3"
                                                />
                                            })}

                                            <rect
                                                class="swarm-svg-node__pill"
                                                x=format!("{:.1}", rx)
                                                y=format!("{:.1}", ry)
                                                width=format!("{:.1}", node.w)
                                                height=format!("{:.1}", node.h)
                                                rx=format!("{:.1}", capsule_r)
                                                ry=format!("{:.1}", capsule_r)
                                                stroke-dasharray=inactive_dash
                                            />

                                            {if is_coord {
                                                view! {
                                                    <circle
                                                        class="swarm-svg-node__emblem"
                                                        cx=format!("{:.1}", rx + 18.0)
                                                        cy=format!("{:.1}", node.y)
                                                        r="9.5"
                                                    />
                                                    <text
                                                        class="swarm-svg-node__emblem-text"
                                                        x=format!("{:.1}", rx + 18.0)
                                                        y=format!("{:.1}", node.y + 3.5)
                                                        text-anchor="middle">
                                                        {coord_initial}
                                                    </text>
                                                    <text
                                                        class="swarm-svg-node__label is-coord"
                                                        x=format!("{:.1}", rx + 34.0)
                                                        y=format!("{:.1}", node.y + 4.0)>
                                                        {label}
                                                    </text>
                                                    {show_lead_tag.then(|| view! {
                                                        <text
                                                            class="swarm-svg-node__role"
                                                            x=format!("{:.1}", rx + node.w - 23.0)
                                                            y=format!("{:.1}", node.y + 3.4)
                                                            text-anchor="end">
                                                            "Lead"
                                                        </text>
                                                    })}
                                                    {is_working.then(|| view! {
                                                        <circle
                                                            class="swarm-svg-node__dot-halo"
                                                            cx=format!("{:.1}", rx + node.w - 14.0)
                                                            cy=format!("{:.1}", node.y)
                                                            r="6"
                                                        />
                                                    })}
                                                    <circle
                                                        class=format!("swarm-svg-node__dot {state_cls}")
                                                        cx=format!("{:.1}", rx + node.w - 14.0)
                                                        cy=format!("{:.1}", node.y)
                                                        r="3.5"
                                                    />
                                                }.into_any()
                                            } else {
                                                view! {
                                                    {is_working.then(|| view! {
                                                        <circle
                                                            class="swarm-svg-node__dot-halo"
                                                            cx=format!("{:.1}", rx + 15.0)
                                                            cy=format!("{:.1}", node.y)
                                                            r="6.2"
                                                        />
                                                    })}
                                                    <circle
                                                        class=format!("swarm-svg-node__dot {state_cls}")
                                                        cx=format!("{:.1}", rx + 15.0)
                                                        cy=format!("{:.1}", node.y)
                                                        r="3.6"
                                                    />
                                                    <text
                                                        class="swarm-svg-node__label"
                                                        x=format!("{:.1}", rx + 26.0)
                                                        y=format!("{:.1}", node.y + 4.0)>
                                                        {label}
                                                    </text>
                                                }.into_any()
                                            }}

                                            {show_bc_pill.then(|| view! {
                                                <g class="swarm-svg-bc-badge">
                                                    <rect
                                                        x=format!("{:.1}", bc_x)
                                                        y=format!("{:.1}", bc_y)
                                                        width=format!("{:.1}", bc_w)
                                                        height="15"
                                                        rx="7.5"
                                                    />
                                                    <text
                                                        x=format!("{:.1}", bc_x + bc_w * 0.5)
                                                        y=format!("{:.1}", bc_y + 10.5)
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

                    // Quiet, borderless micro-legend
                    <div class="swarm-net-legend" aria-label="Graph legend">
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-line is-solid" aria-hidden="true"></span>
                            <span>"Direct @mention"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-line is-dashed" aria-hidden="true"></span>
                            <span>"Broadcast"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-ring" aria-hidden="true"></span>
                            <span>"Status post"</span>
                        </span>
                        <span class="swarm-net-legend__item">
                            <span class="swarm-legend-pill">"@all N"</span>
                            <span>"Broadcast count"</span>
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
                                {render_rich_message(Some(chat), &clean_text, Some(&known_members), &workspace_root)}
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
