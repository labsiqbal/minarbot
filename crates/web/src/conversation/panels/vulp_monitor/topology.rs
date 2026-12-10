//! Swarm-Mention-style interactive SVG workspace topology graph and elevated node inspector.

use super::{MonitorAgent, MonitorProject, MonitorSnapshot};
use crate::conversation::computer_popup::ComputerPopup;
use crate::conversation::panels::swarm_data::avatar_initial;
use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SelectedNode {
    None,
    Vulp,
    Ops,
    Project(String),
    Agent(String),
}

impl SelectedNode {
    fn key(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Vulp => Some("vulp".into()),
            Self::Ops => Some("ops".into()),
            Self::Project(id) => Some(format!("proj:{id}")),
            Self::Agent(id) => Some(format!("agent:{id}")),
        }
    }
}

fn short_label(raw: &str, max: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_owned()
    } else {
        format!(
            "{}…",
            trimmed.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

fn agent_state_cls(agent: &MonitorAgent) -> &'static str {
    if agent.mood == "error" || agent.swarm_status.as_deref() == Some("failed") {
        "is-failed"
    } else if agent.mood == "needs_you" || agent.swarm_status.as_deref() == Some("partial") {
        "is-waiting"
    } else if agent.mood == "working" || agent.swarm_active > 0 {
        "is-working"
    } else if matches!(agent.computer_state.as_str(), "running" | "idle" | "starting")
        || agent.mood == "done"
    {
        "is-done"
    } else {
        "is-idle"
    }
}

fn agent_badge(agent: &MonitorAgent) -> Option<String> {
    if matches!(agent.computer_state.as_str(), "running" | "idle" | "starting") {
        return Some(if agent.computer_control_mode == "user" {
            "control".into()
        } else {
            "desktop".into()
        });
    }
    if agent.swarm_active > 0 {
        return Some(format!(
            "swarm {}/{}",
            agent.swarm_active,
            agent.swarm_total.max(agent.swarm_active)
        ));
    }
    match agent.mood.as_str() {
        "needs_you" => Some("wait".into()),
        "error" => Some("error".into()),
        _ => None,
    }
}

fn agent_is_live(agent: &MonitorAgent) -> bool {
    agent.mood == "working"
        || agent.swarm_active > 0
        || matches!(agent.computer_state.as_str(), "running" | "starting")
}

struct EdgeSpec {
    from: String,
    to: String,
    path_d: String,
    active: bool,
    dashed: bool,
    count: i64,
    label_x: f64,
    label_y: f64,
}

fn cubic_edge(x1: f64, y1: f64, x2: f64, y2: f64) -> (String, f64, f64) {
    let mid_y = (y1 + y2) * 0.5;
    let d = format!("M {x1:.1} {y1:.1} C {x1:.1} {mid_y:.1}, {x2:.1} {mid_y:.1}, {x2:.1} {y2:.1}");
    ((d), (x1 + x2) * 0.5, mid_y)
}

pub(super) fn topology_section(
    snapshot: Signal<MonitorSnapshot>,
    selected: RwSignal<SelectedNode>,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> impl IntoView {
    view! {
        <section class="vulp-mon-network" aria-label="Live workspace topology">
            <div class="vulp-mon-section-head">
                <span class="swarm-ov-eyebrow">"WORKSPACE GRAPH"</span>
                <span class="vulp-mon-section-meta">"Click a node to inspect"</span>
            </div>
            <div class="swarm-net-stage">
                {move || render_mention_svg(snapshot.get(), selected)}
            </div>
            <div class="swarm-net-legend" aria-hidden="true">
                <span class="swarm-net-legend__item">
                    <span class="swarm-legend-line"></span>
                    "Active flow"
                </span>
                <span class="swarm-net-legend__item">
                    <span class="swarm-legend-line is-dashed"></span>
                    "Idle / alert link"
                </span>
                <span class="swarm-net-legend__item">
                    <span class="swarm-legend-pill">"desktop"</span>
                    "Live surface"
                </span>
            </div>
            {move || render_inspector(snapshot.get(), selected.get(), computer_popup, profile)}
        </section>
    }
}

fn render_mention_svg(snap: MonitorSnapshot, selected: RwSignal<SelectedNode>) -> impl IntoView {
    const W: f64 = 560.0;
    const VULP_W: f64 = 178.0;
    const VULP_H: f64 = 38.0;
    const VULP_X: f64 = W * 0.5;
    const VULP_Y: f64 = 38.0;

    const MID_W: f64 = 142.0;
    const MID_H: f64 = 32.0;
    const MID_Y: f64 = 122.0;

    const AGENT_W: f64 = 118.0;
    const AGENT_H: f64 = 32.0;

    let visible_projects: Vec<MonitorProject> = snap.projects.iter().take(2).cloned().collect();
    let mid_count = visible_projects.len() + 1;
    let mid_xs: Vec<f64> = (0..mid_count)
        .map(|i| W * ((i as f64) + 1.0) / ((mid_count as f64) + 1.0))
        .collect();
    let ops_x = *mid_xs.last().unwrap_or(&380.0);

    let visible_agents: Vec<MonitorAgent> = snap.agents.iter().take(8).cloned().collect();
    let extra_agents = snap.agents.len().saturating_sub(visible_agents.len());
    let two_rows = visible_agents.len() > 4;
    let svg_h: f64 = if two_rows { 318.0 } else { 256.0 };
    let row1_count = if two_rows {
        visible_agents.len().div_ceil(2)
    } else {
        visible_agents.len()
    };
    let row2_count = visible_agents.len().saturating_sub(row1_count);

    let agent_pos: Vec<(f64, f64)> = visible_agents
        .iter()
        .enumerate()
        .map(|(i, _)| {
            if !two_rows || i < row1_count {
                let cols = row1_count.max(1) as f64;
                let x = W * ((i as f64) + 1.0) / (cols + 1.0);
                let y = if two_rows { 206.0 } else { 210.0 };
                (x, y)
            } else {
                let j = i - row1_count;
                let cols = row2_count.max(1) as f64;
                let x = W * ((j as f64) + 1.0) / (cols + 1.0);
                (x, 268.0)
            }
        })
        .collect();

    let proj_lookup: Vec<(String, f64)> = visible_projects
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.clone(), mid_xs[i]))
        .collect();

    let mut edges: Vec<EdgeSpec> = Vec::new();
    for (i, p) in visible_projects.iter().enumerate() {
        let (d, lx, ly) = cubic_edge(
            VULP_X,
            VULP_Y + VULP_H * 0.5,
            mid_xs[i],
            MID_Y - MID_H * 0.5 - 4.0,
        );
        edges.push(EdgeSpec {
            from: "vulp".into(),
            to: format!("proj:{}", p.id),
            path_d: d,
            active: p.active_handoffs > 0,
            dashed: false,
            count: p.active_handoffs,
            label_x: lx,
            label_y: ly,
        });
    }
    {
        let (d, lx, ly) = cubic_edge(
            VULP_X,
            VULP_Y + VULP_H * 0.5,
            ops_x,
            MID_Y - MID_H * 0.5 - 4.0,
        );
        edges.push(EdgeSpec {
            from: "vulp".into(),
            to: "ops".into(),
            path_d: d,
            active: false,
            dashed: snap.health.alert_count > 0,
            count: 0,
            label_x: lx,
            label_y: ly,
        });
    }
    for (i, a) in visible_agents.iter().enumerate() {
        let (ax, ay) = agent_pos[i];
        let (parent_key, parent_x) = a
            .project_id
            .as_deref()
            .and_then(|pid| {
                proj_lookup
                    .iter()
                    .find(|(id, _)| id == pid)
                    .map(|(id, x)| (format!("proj:{id}"), *x))
            })
            .unwrap_or_else(|| ("ops".into(), ops_x));
        let (d, lx, ly) = cubic_edge(parent_x, MID_Y + MID_H * 0.5, ax, ay - AGENT_H * 0.5 - 4.0);
        edges.push(EdgeSpec {
            from: parent_key,
            to: format!("agent:{}", a.id),
            path_d: d,
            active: agent_is_live(a),
            dashed: matches!(a.mood.as_str(), "needs_you" | "error"),
            count: 0,
            label_x: lx,
            label_y: ly,
        });
    }

    let sel = selected.get();
    let sel_key = sel.key();
    let vb = format!("0 0 {W:.0} {svg_h:.0}");

    let vulp_rx = VULP_X - VULP_W * 0.5;
    let vulp_ry = VULP_Y - VULP_H * 0.5;
    let vulp_initial = avatar_initial(&snap.vulp.name);
    let vulp_name = short_label(&snap.vulp.name, 10);
    let vulp_tag = if snap.vulp.decision_routing { "Jev" } else { "Lead" };
    let vulp_selected = sel == SelectedNode::Vulp;
    let vulp_working = snap.kpi.active_agents > 0 || snap.kpi.active_swarm_workers > 0;
    let ops_selected = sel == SelectedNode::Ops;
    let ops_rx = ops_x - MID_W * 0.5;
    let ops_ry = MID_Y - MID_H * 0.5;
    let ops_dot_cls = if snap.health.alert_count > 0 {
        "is-waiting"
    } else {
        "is-done"
    };
    let ops_badge = (snap.health.alert_count > 0).then(|| {
        format!(
            "{} alert{}",
            snap.health.alert_count,
            if snap.health.alert_count == 1 { "" } else { "s" }
        )
    });

    view! {
        <svg class="swarm-net-svg" viewBox=vb role="img" aria-label="Vulp live orchestration graph">
            <defs>
                <marker id="vulp-arrow-default" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.5" markerHeight="5.5" orient="auto-start-reverse">
                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-default" />
                </marker>
                <marker id="vulp-arrow-active" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.8" markerHeight="5.8" orient="auto-start-reverse">
                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-active" />
                </marker>
                <marker id="vulp-arrow-hierarchy" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
                    <path d="M 1.2 1.8 L 8.8 5 L 1.2 8.2 L 2.8 5 z" class="swarm-svg-arrow is-hierarchy" />
                </marker>
            </defs>

            <g class="swarm-svg-edges">
                {edges.into_iter().map(|edge| {
                    let dimmed = sel_key.as_deref().is_some_and(|k| edge.from != k && edge.to != k);
                    let kind_cls = if edge.active {
                        "is-direct is-active"
                    } else if edge.dashed {
                        "is-broadcast"
                    } else {
                        "is-hierarchy"
                    };
                    let dim_cls = if dimmed { "is-dimmed" } else { "" };
                    let marker = if edge.active {
                        "url(#vulp-arrow-active)"
                    } else if edge.dashed {
                        "url(#vulp-arrow-default)"
                    } else {
                        "url(#vulp-arrow-hierarchy)"
                    };
                    let dash = if edge.dashed && !edge.active { "4 4" } else { "" };
                    let sw = if edge.active { "1.85" } else { "1.25" };
                    let d_main = edge.path_d;
                    let d_glow = d_main.clone();
                    let d_halo = d_main.clone();
                    let d_dot = d_main.clone();
                    let show_count = edge.count >= 1;
                    let count_str = edge.count.to_string();
                    let pill_w = if edge.count >= 10 { 24.0 } else { 19.0 };
                    let pill_x = format!("{:.1}", edge.label_x - pill_w * 0.5);
                    let pill_y = format!("{:.1}", edge.label_y - 8.0);
                    let pill_w_str = format!("{:.1}", pill_w);
                    let lx = format!("{:.1}", edge.label_x);
                    let ly_text = format!("{:.1}", edge.label_y + 3.2);

                    view! {
                        <g class=format!("swarm-svg-edge {kind_cls} {dim_cls}")>
                            {edge.active.then(|| view! {
                                <path class="swarm-svg-edge__glow" d=d_glow fill="none" stroke-linecap="round" />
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
                            {edge.active.then(|| view! {
                                <circle class="swarm-svg-flow-halo" r="6.2">
                                    <animateMotion dur="1.25s" repeatCount="indefinite" path=d_halo />
                                </circle>
                                <circle class="swarm-svg-flow-dot" r="3.4">
                                    <animateMotion dur="1.25s" repeatCount="indefinite" path=d_dot />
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
                // Tier 1: Vulp Coordinator Stadium Capsule
                <g class=format!("swarm-svg-node is-coord {} {}", if vulp_working { "is-working" } else { "is-done" }, if vulp_selected { "is-selected" } else { "" })
                    tabindex="0" role="button" aria-label="Inspect Vulp"
                    on:click=move |_| selected.update(|cur| {
                        *cur = if *cur == SelectedNode::Vulp { SelectedNode::None } else { SelectedNode::Vulp };
                    })
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if matches!(ev.key().as_str(), "Enter" | " ") {
                            ev.prevent_default();
                            selected.set(SelectedNode::Vulp);
                        }
                    }>
                    <rect
                        class="swarm-svg-node__glow"
                        x=format!("{:.1}", vulp_rx - 3.5)
                        y=format!("{:.1}", vulp_ry - 3.5)
                        width=format!("{:.1}", VULP_W + 7.0)
                        height=format!("{:.1}", VULP_H + 7.0)
                        rx=format!("{:.1}", VULP_H * 0.5 + 3.5)
                        ry=format!("{:.1}", VULP_H * 0.5 + 3.5)
                    />
                    <rect
                        class="swarm-svg-node__pill"
                        x=format!("{vulp_rx:.1}")
                        y=format!("{vulp_ry:.1}")
                        width=format!("{VULP_W:.1}")
                        height=format!("{VULP_H:.1}")
                        rx=format!("{:.1}", VULP_H * 0.5)
                        ry=format!("{:.1}", VULP_H * 0.5)
                    />
                    <circle class="swarm-svg-node__emblem" cx=format!("{:.1}", vulp_rx + 19.0) cy=format!("{VULP_Y:.1}") r="9.5" />
                    <text class="swarm-svg-node__emblem-text" x=format!("{:.1}", vulp_rx + 19.0) y=format!("{:.1}", VULP_Y + 3.5) text-anchor="middle">
                        {vulp_initial}
                    </text>
                    <text class="swarm-svg-node__label is-coord" x=format!("{:.1}", vulp_rx + 35.0) y=format!("{:.1}", VULP_Y + 4.0)>
                        {vulp_name}
                    </text>
                    <text class="swarm-svg-node__role" x=format!("{:.1}", vulp_rx + VULP_W - 24.0) y=format!("{:.1}", VULP_Y + 3.4) text-anchor="end">
                        {vulp_tag}
                    </text>
                    {vulp_working.then(|| view! {
                        <circle class="swarm-svg-node__dot-halo" cx=format!("{:.1}", vulp_rx + VULP_W - 14.0) cy=format!("{VULP_Y:.1}") r="6" />
                    })}
                    <circle
                        class=format!("swarm-svg-node__dot {}", if vulp_working { "is-working" } else { "is-done" })
                        cx=format!("{:.1}", vulp_rx + VULP_W - 14.0)
                        cy=format!("{VULP_Y:.1}")
                        r="3.5"
                    />
                </g>

                // Tier 2: Project Stadium Capsules
                {visible_projects.into_iter().enumerate().map(|(i, p)| {
                    let cx = mid_xs[i];
                    let rx = cx - MID_W * 0.5;
                    let ry = MID_Y - MID_H * 0.5;
                    let is_sel = sel == SelectedNode::Project(p.id.clone());
                    let is_active = p.active_handoffs > 0;
                    let pid_click = p.id.clone();
                    let pid_key = p.id.clone();
                    let label = short_label(&p.name, 14);
                    let aria = format!("Inspect project {}", p.name);
                    let dot_cls = if is_active { "is-working" } else { "is-idle" };
                    let node_cls = format!(
                        "swarm-svg-node is-worker {} {} {}",
                        dot_cls,
                        if is_active { "is-mentioned" } else { "" },
                        if is_sel { "is-selected" } else { "" }
                    );
                    let badge = is_active.then(|| format!("{} active", p.active_handoffs));

                    view! {
                        <g class=node_cls tabindex="0" role="button" aria-label=aria
                            on:click=move |_| {
                                let id = pid_click.clone();
                                selected.update(|cur| {
                                    *cur = if *cur == SelectedNode::Project(id.clone()) {
                                        SelectedNode::None
                                    } else {
                                        SelectedNode::Project(id)
                                    };
                                });
                            }
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                if matches!(ev.key().as_str(), "Enter" | " ") {
                                    ev.prevent_default();
                                    selected.set(SelectedNode::Project(pid_key.clone()));
                                }
                            }>
                            {(is_sel || is_active).then(|| view! {
                                <rect class="swarm-svg-node__glow"
                                    x=format!("{:.1}", rx - 3.5) y=format!("{:.1}", ry - 3.5)
                                    width=format!("{:.1}", MID_W + 7.0) height=format!("{:.1}", MID_H + 7.0)
                                    rx=format!("{:.1}", MID_H * 0.5 + 3.5) ry=format!("{:.1}", MID_H * 0.5 + 3.5) />
                            })}
                            <rect class="swarm-svg-node__pill"
                                x=format!("{rx:.1}") y=format!("{ry:.1}")
                                width=format!("{MID_W:.1}") height=format!("{MID_H:.1}")
                                rx=format!("{:.1}", MID_H * 0.5) ry=format!("{:.1}", MID_H * 0.5) />
                            {is_active.then(|| view! {
                                <circle class="swarm-svg-node__dot-halo" cx=format!("{:.1}", rx + 15.0) cy=format!("{MID_Y:.1}") r="6.0" />
                            })}
                            <circle class=format!("swarm-svg-node__dot {dot_cls}") cx=format!("{:.1}", rx + 15.0) cy=format!("{MID_Y:.1}") r="3.5" />
                            <text class="swarm-svg-node__label" x=format!("{:.1}", rx + 26.0) y=format!("{:.1}", MID_Y + 4.0)>{label}</text>
                            {badge.map(|text| {
                                let bw = (text.len() as f64 * 5.6 + 12.0).max(44.0);
                                let bx = rx + MID_W - bw + 2.0;
                                let by = ry - 8.5;
                                view! {
                                    <g class="swarm-svg-bc-badge">
                                        <rect x=format!("{bx:.1}") y=format!("{by:.1}") width=format!("{bw:.1}") height="15" rx="7.5" />
                                        <text x=format!("{:.1}", bx + bw * 0.5) y=format!("{:.1}", by + 10.5) text-anchor="middle">{text}</text>
                                    </g>
                                }
                            })}
                        </g>
                    }
                }).collect_view()}

                // Tier 2: Ops & Infra Capsule
                <g class=format!("swarm-svg-node is-worker {ops_dot_cls} {}", if ops_selected { "is-selected" } else { "" })
                    tabindex="0" role="button" aria-label="Inspect Ops and Infra"
                    on:click=move |_| selected.update(|cur| {
                        *cur = if *cur == SelectedNode::Ops { SelectedNode::None } else { SelectedNode::Ops };
                    })
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if matches!(ev.key().as_str(), "Enter" | " ") {
                            ev.prevent_default();
                            selected.set(SelectedNode::Ops);
                        }
                    }>
                    {ops_selected.then(|| view! {
                        <rect class="swarm-svg-node__glow"
                            x=format!("{:.1}", ops_rx - 3.5) y=format!("{:.1}", ops_ry - 3.5)
                            width=format!("{:.1}", MID_W + 7.0) height=format!("{:.1}", MID_H + 7.0)
                            rx=format!("{:.1}", MID_H * 0.5 + 3.5) ry=format!("{:.1}", MID_H * 0.5 + 3.5) />
                    })}
                    <rect class="swarm-svg-node__pill"
                        x=format!("{ops_rx:.1}") y=format!("{ops_ry:.1}")
                        width=format!("{MID_W:.1}") height=format!("{MID_H:.1}")
                        rx=format!("{:.1}", MID_H * 0.5) ry=format!("{:.1}", MID_H * 0.5) />
                    <circle class=format!("swarm-svg-node__dot {ops_dot_cls}") cx=format!("{:.1}", ops_rx + 15.0) cy=format!("{MID_Y:.1}") r="3.5" />
                    <text class="swarm-svg-node__label" x=format!("{:.1}", ops_rx + 26.0) y=format!("{:.1}", MID_Y + 4.0)>"Ops & Infra"</text>
                    {ops_badge.map(|text| {
                        let bw = (text.len() as f64 * 5.6 + 12.0).max(46.0);
                        let bx = ops_rx + MID_W - bw + 2.0;
                        let by = ops_ry - 8.5;
                        view! {
                            <g class="swarm-svg-bc-badge">
                                <rect x=format!("{bx:.1}") y=format!("{by:.1}") width=format!("{bw:.1}") height="15" rx="7.5" />
                                <text x=format!("{:.1}", bx + bw * 0.5) y=format!("{:.1}", by + 10.5) text-anchor="middle">{text}</text>
                            </g>
                        }
                    })}
                </g>

                // Tier 3: Specialist Agent Stadium Capsules
                {if visible_agents.is_empty() {
                    view! {
                        <text x="280" y="216" text-anchor="middle" class="swarm-svg-node__role">
                            "No specialist agents yet — ask Vulp to create one"
                        </text>
                    }.into_any()
                } else {
                    visible_agents.into_iter().enumerate().map(|(i, a)| {
                        let (cx, cy) = agent_pos[i];
                        let rx = cx - AGENT_W * 0.5;
                        let ry = cy - AGENT_H * 0.5;
                        let is_sel = sel == SelectedNode::Agent(a.id.clone());
                        let live = agent_is_live(&a);
                        let state_cls = agent_state_cls(&a);
                        let badge = agent_badge(&a);
                        let pill_dash = if state_cls == "is-idle" { "4 3" } else { "" };
                        let node_cls = format!(
                            "swarm-svg-node is-worker {state_cls} {} {}",
                            if live { "is-mentioned" } else { "" },
                            if is_sel { "is-selected" } else { "" }
                        );
                        let aid_click = a.id.clone();
                        let aid_key = a.id.clone();
                        let label = short_label(&a.name, 11);
                        let aria = format!("Inspect agent {}", a.name);

                        view! {
                            <g class=node_cls tabindex="0" role="button" aria-label=aria
                                on:click=move |_| {
                                    let id = aid_click.clone();
                                    selected.update(|cur| {
                                        *cur = if *cur == SelectedNode::Agent(id.clone()) {
                                            SelectedNode::None
                                        } else {
                                            SelectedNode::Agent(id)
                                        };
                                    });
                                }
                                on:keydown=move |ev: web_sys::KeyboardEvent| {
                                    if matches!(ev.key().as_str(), "Enter" | " ") {
                                        ev.prevent_default();
                                        selected.set(SelectedNode::Agent(aid_key.clone()));
                                    }
                                }>
                                {(is_sel || live).then(|| view! {
                                    <rect class="swarm-svg-node__glow"
                                        x=format!("{:.1}", rx - 3.5) y=format!("{:.1}", ry - 3.5)
                                        width=format!("{:.1}", AGENT_W + 7.0) height=format!("{:.1}", AGENT_H + 7.0)
                                        rx=format!("{:.1}", AGENT_H * 0.5 + 3.5) ry=format!("{:.1}", AGENT_H * 0.5 + 3.5) />
                                })}
                                <rect class="swarm-svg-node__pill"
                                    x=format!("{rx:.1}") y=format!("{ry:.1}")
                                    width=format!("{AGENT_W:.1}") height=format!("{AGENT_H:.1}")
                                    rx=format!("{:.1}", AGENT_H * 0.5) ry=format!("{:.1}", AGENT_H * 0.5)
                                    stroke-dasharray=pill_dash />
                                {live.then(|| view! {
                                    <circle class="swarm-svg-node__dot-halo" cx=format!("{:.1}", rx + 15.0) cy=format!("{cy:.1}") r="6.2" />
                                })}
                                <circle class=format!("swarm-svg-node__dot {state_cls}") cx=format!("{:.1}", rx + 15.0) cy=format!("{cy:.1}") r="3.6" />
                                <text class="swarm-svg-node__label" x=format!("{:.1}", rx + 26.0) y=format!("{:.1}", cy + 4.0)>{label}</text>
                                {badge.map(|text| {
                                    let bw = (text.len() as f64 * 5.4 + 12.0).max(44.0);
                                    let bx = rx + AGENT_W - bw + 2.0;
                                    let by = ry - 8.5;
                                    view! {
                                        <g class="swarm-svg-bc-badge">
                                            <rect x=format!("{bx:.1}") y=format!("{by:.1}") width=format!("{bw:.1}") height="15" rx="7.5" />
                                            <text x=format!("{:.1}", bx + bw * 0.5) y=format!("{:.1}", by + 10.5) text-anchor="middle">{text}</text>
                                        </g>
                                    }
                                })}
                            </g>
                        }
                    }).collect_view().into_any()
                }}

                {(extra_agents > 0).then(|| view! {
                    <text x=format!("{:.1}", W - 12.0) y=format!("{:.1}", svg_h - 8.0) text-anchor="end" class="swarm-svg-node__role">
                        {format!("+{extra_agents} more")}
                    </text>
                })}
            </g>
        </svg>
    }
}

fn render_inspector(
    snap: MonitorSnapshot,
    selected: SelectedNode,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> impl IntoView {
    match selected {
        SelectedNode::Agent(id) => {
            let Some(agent) = snap.agents.iter().find(|a| a.id == id) else {
                return render_vulp_inspector(&snap, profile).into_any();
            };
            let tag_cls = match agent.mood.as_str() {
                "error" => "swarm-inline-tag is-danger",
                "needs_you" => "swarm-inline-tag is-warn",
                "done" => "swarm-inline-tag is-success",
                "working" => "swarm-mention",
                _ => "swarm-inline-tag",
            };
            let detail = if !agent.step.is_empty() {
                agent.step.clone()
            } else if let Some(err) = &agent.last_error {
                err.clone()
            } else if !agent.role.is_empty() {
                agent.role.clone()
            } else {
                "Standing by for tasks.".into()
            };
            let can_watch = agent.computer_available
                && (agent.computer_enabled
                    || matches!(
                        agent.computer_state.as_str(),
                        "running" | "idle" | "starting"
                    ));
            let aid = agent.id.clone();
            let aname = agent.name.clone();
            let href = agent.href.clone();
            let place_label = agent
                .project_name
                .as_ref()
                .map_or_else(|| agent.place.clone(), |p| format!("{p} · {}", agent.place));
            let swarm_note = (agent.swarm_total > 0).then(|| {
                format!(
                    "swarm {} running · {} failed / {}",
                    agent.swarm_active, agent.swarm_failed, agent.swarm_total
                )
            });

            view! {
                <div class="swarm-net-event">
                    <div class="swarm-net-event__head">
                        <span class="swarm-net-event__sender">{agent.name.clone()}</span>
                        <span class=tag_cls>{agent.mood.clone()}</span>
                        {swarm_note.map(|n| view! { <span class="swarm-meta-pill">{n}</span> })}
                        <span class="swarm-net-event__time">{place_label}</span>
                    </div>
                    <p class="swarm-feed__text">{detail}</p>
                    <div class="vulp-mon-actions">
                        {can_watch.then(|| view! {
                            <button type="button" class="swarm-ov-action-btn is-brand"
                                on:click=move |_| computer_popup.open(aid.clone(), aname.clone(), None)>
                                "Watch Computer"
                            </button>
                        })}
                        <a class="swarm-ov-action-btn" href=href>"Open Chat"</a>
                    </div>
                </div>
            }
            .into_any()
        }
        SelectedNode::Project(id) => {
            let Some(project) = snap.projects.iter().find(|p| p.id == id) else {
                return render_vulp_inspector(&snap, profile).into_any();
            };
            let desc = format!(
                "{} member{} · {} recent handoff{}",
                project.member_ids.len(),
                if project.member_ids.len() == 1 { "" } else { "s" },
                project.active_handoffs,
                if project.active_handoffs == 1 { "" } else { "s" },
            );
            let href = project.href.clone();
            view! {
                <div class="swarm-net-event">
                    <div class="swarm-net-event__head">
                        <span class="swarm-net-event__sender">{project.name.clone()}</span>
                        <span class="swarm-mention">"project"</span>
                        {(!project.section_name.is_empty()).then(|| view! {
                            <span class="swarm-net-event__time">{format!("#{}", project.section_name)}</span>
                        })}
                    </div>
                    <p class="swarm-feed__text">{desc}</p>
                    <div class="vulp-mon-actions">
                        <a class="swarm-ov-action-btn is-brand" href=href>"Open Project"</a>
                    </div>
                </div>
            }
            .into_any()
        }
        SelectedNode::Ops => {
            let ready_providers = snap
                .health
                .providers
                .iter()
                .filter(|p| p.status == "ready")
                .count();
            let total_providers = snap.health.providers.len();
            let online_machines = snap
                .health
                .machines
                .iter()
                .filter(|m| m.status == "ready")
                .count();
            let desc = format!(
                "{ready_providers}/{total_providers} providers ready · {online_machines}/{} linked machines online · {} alerts",
                snap.health.machines.len(),
                snap.health.alert_count,
            );
            let tag_cls = if snap.health.alert_count > 0 {
                "swarm-inline-tag is-warn"
            } else {
                "swarm-inline-tag is-success"
            };
            view! {
                <div class="swarm-net-event">
                    <div class="swarm-net-event__head">
                        <span class="swarm-net-event__sender">"Ops & Infra"</span>
                        <span class=tag_cls>
                            {if snap.health.alert_count == 0 { "healthy".into() } else { format!("{} alerts", snap.health.alert_count) }}
                        </span>
                    </div>
                    <p class="swarm-feed__text">{desc}</p>
                    <div class="vulp-mon-actions">
                        <a class="swarm-ov-action-btn" href="/settings/providers">"Providers"</a>
                        <a class="swarm-ov-action-btn" href="/settings/machines">"Machines"</a>
                    </div>
                </div>
            }
            .into_any()
        }
        SelectedNode::Vulp | SelectedNode::None => render_vulp_inspector(&snap, profile).into_any(),
    }
}

fn render_vulp_inspector(snap: &MonitorSnapshot, profile: Callback<()>) -> impl IntoView {
    let router_tag = if snap.vulp.decision_routing {
        ("swarm-inline-tag is-success", "jev active")
    } else {
        ("swarm-inline-tag", "router off")
    };
    let desc = if snap.vulp.decision_routing {
        format!(
            "Decision Model intake active ({}) — click any node above to filter links and inspect live state.",
            snap.vulp.decision_model
        )
    } else {
        "Decision Model intake is off — click any node above to filter links and inspect live state.".into()
    };
    view! {
        <div class="swarm-net-event">
            <div class="swarm-net-event__head">
                <span class="swarm-net-event__sender">{snap.vulp.name.clone()}</span>
                <span class="swarm-mention">{snap.vulp.role.clone()}</span>
                <span class=router_tag.0>{router_tag.1}</span>
            </div>
            <p class="swarm-feed__text">{desc}</p>
            <div class="vulp-mon-actions">
                <button type="button" class="swarm-ov-action-btn" on:click=move |_| profile.run(())>
                    "Edit Profile"
                </button>
                <a class="swarm-ov-action-btn" href="/settings/decisions">"Decision Model"</a>
            </div>
        </div>
    }
}
