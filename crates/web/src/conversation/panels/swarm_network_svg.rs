use crate::conversation::panels::swarm_data::avatar_initial;
use crate::conversation::panels::swarm_files::compact_line;
use crate::conversation::panels::swarm_graph::{EdgeKind, GraphScene, NodeStepState};
use crate::conversation::*;

pub(super) fn render_network_svg(
    graph: GraphScene,
    expand_bc: bool,
    sel_node: Option<String>,
    selected_node: RwSignal<Option<String>>,
) -> impl IntoView {
    let vb = format!("0 0 {} {}", graph.width, graph.height);

    view! {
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
                    let is_active = edge.is_active;
                    let active_cls = if is_active { "is-active" } else { "" };
                    let dim_cls = if dimmed { "is-dimmed" } else { "" };
                    let marker = match edge.kind {
                        EdgeKind::Hierarchy if is_active => "url(#swarm-arrow-active)",
                        EdgeKind::Hierarchy => "url(#swarm-arrow-hierarchy)",
                        EdgeKind::Broadcast if is_active => "url(#swarm-arrow-active)",
                        EdgeKind::Broadcast => "url(#swarm-arrow-broadcast)",
                        EdgeKind::Direct if is_active => "url(#swarm-arrow-active)",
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
                    let d_main = edge.path_d;
                    let d_glow = d_main.clone();
                    let d_halo = d_main.clone();
                    let d_dot = d_main.clone();

                    view! {
                        <g class=format!("swarm-svg-edge {kind_cls} {active_cls} {dim_cls}")>
                            {is_active.then(|| view! {
                                <path
                                    class="swarm-svg-edge__glow"
                                    d=d_glow
                                    fill="none"
                                    stroke-linecap="round"
                                />
                            })}
                            <path
                                class="swarm-svg-edge__line"
                                d=d_main
                                fill="none"
                                stroke-width=sw
                                stroke-dasharray=dash
                                stroke-linecap="round"
                                marker-end=marker
                            />
                            {is_active.then(|| view! {
                                <circle class="swarm-svg-flow-halo" r="6.5">
                                    <animateMotion dur="1.15s" repeatCount="indefinite" path=d_halo />
                                </circle>
                                <circle class="swarm-svg-flow-dot" r="3.6">
                                    <animateMotion dur="1.15s" repeatCount="indefinite" path=d_dot />
                                </circle>
                            })}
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
                    let pill_dash = if node.is_sender {
                        ""
                    } else if node.is_mentioned {
                        "3.5 2.5"
                    } else if node.state.is_inactive_pill() {
                        "4 3"
                    } else {
                        ""
                    };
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
                                stroke-dasharray=pill_dash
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
    }
}
