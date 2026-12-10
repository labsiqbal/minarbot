//! Interactive SVG live workspace topology map and selected-node inspector for Vulp's System Monitor.

use super::{MonitorAgent, MonitorProject, MonitorSnapshot};
use crate::conversation::computer_popup::ComputerPopup;
use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SelectedNode {
    Vulp,
    Ops,
    Project(String),
    Agent(String),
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

fn agent_sub_label(agent: &MonitorAgent) -> String {
    if matches!(agent.computer_state.as_str(), "running" | "idle" | "starting") {
        if agent.computer_control_mode == "user" {
            return "You control".into();
        }
        return "Desktop".into();
    }
    if agent.swarm_active > 0 {
        return format!("Swarm {}/{}", agent.swarm_active, agent.swarm_total.max(agent.swarm_active));
    }
    match agent.mood.as_str() {
        "needs_you" => "Needs you".into(),
        "error" => "Error".into(),
        "working" => "Working".into(),
        "done" => "Done".into(),
        _ => "Idle".into(),
    }
}

fn agent_tone(agent: &MonitorAgent) -> &'static str {
    if agent.mood == "error" || agent.swarm_status.as_deref() == Some("failed") {
        "is-danger"
    } else if agent.mood == "needs_you" || agent.swarm_status.as_deref() == Some("partial") {
        "is-warn"
    } else if agent.mood == "working" || agent.swarm_active > 0 {
        "is-brand"
    } else if matches!(agent.computer_state.as_str(), "running" | "idle" | "starting")
        || agent.mood == "done"
    {
        "is-success"
    } else {
        "is-idle"
    }
}

fn edge_class(tone: &str, animated: bool) -> &'static str {
    match (tone, animated) {
        ("is-danger", _) => "vulp-mon-edge is-danger",
        ("is-warn", _) => "vulp-mon-edge is-warn",
        ("is-brand", true) => "vulp-mon-edge is-brand is-flow",
        ("is-success", true) => "vulp-mon-edge is-success is-flow",
        ("is-brand", false) => "vulp-mon-edge is-brand",
        _ => "vulp-mon-edge is-idle",
    }
}

pub(super) fn topology_card(
    snapshot: Signal<MonitorSnapshot>,
    selected: RwSignal<SelectedNode>,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> impl IntoView {
    view! {
        <section class="vulp-mon-card" aria-label="Live workspace topology">
            <div class="vulp-mon-card__head">
                <h3 class="vulp-mon-card__title">"Live Workspace Map"</h3>
                <span class="vulp-mon-card__hint">"Click a node for quick actions"</span>
            </div>
            <div class="vulp-mon-graph-wrap">
                {move || render_svg(snapshot.get(), selected)}
            </div>
            {move || render_inspector(snapshot.get(), selected.get(), computer_popup, profile)}
        </section>
    }
}

fn render_svg(snap: MonitorSnapshot, selected: RwSignal<SelectedNode>) -> impl IntoView {
    // Tier 2: up to 2 projects + Ops & Infra (or up to 3 columns total).
    let visible_projects: Vec<MonitorProject> = snap.projects.iter().take(2).cloned().collect();
    let mid_count = visible_projects.len() + 1; // + Ops & Infra
    let mid_xs: Vec<f64> = (0..mid_count)
        .map(|i| 420.0 * ((i as f64) + 1.0) / ((mid_count as f64) + 1.0))
        .collect();
    let ops_x = *mid_xs.last().unwrap_or(&285.0);

    // Tier 3: up to 6 specialist agents evenly spaced.
    let visible_agents: Vec<MonitorAgent> = snap.agents.iter().take(6).cloned().collect();
    let extra_agents = snap.agents.len().saturating_sub(visible_agents.len());
    let agent_count = visible_agents.len().max(1);
    let agent_xs: Vec<f64> = (0..visible_agents.len())
        .map(|i| 420.0 * ((i as f64) + 1.0) / ((agent_count as f64) + 1.0))
        .collect();

    let vulp_title = if snap.vulp.decision_routing {
        format!("{} · Jev", short_label(&snap.vulp.name, 10))
    } else {
        short_label(&snap.vulp.name, 14)
    };
    let ops_tone = if snap.health.alert_count > 0 {
        "is-warn"
    } else {
        "is-idle"
    };

    let proj_lookup: Vec<(String, f64)> = visible_projects
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.clone(), mid_xs[i]))
        .collect();

    let sel = selected.get();

    view! {
        <svg viewBox="0 0 420 228" class="vulp-mon-svg" role="img" aria-label="Vulp live orchestration graph">
            // Tier 1 -> Tier 2 edges
            {visible_projects.iter().enumerate().map(|(i, p)| {
                let x = mid_xs[i];
                let active = p.active_handoffs > 0;
                let cls = if active { "vulp-mon-edge is-brand is-flow" } else { "vulp-mon-edge is-idle" };
                let d = format!("M 210 42 C 210 66, {x:.0} 62, {x:.0} 84");
                view! { <path d=d class=cls /> }
            }).collect_view()}
            {
                let d = format!("M 210 42 C 210 66, {ops_x:.0} 62, {ops_x:.0} 84");
                let cls = edge_class(ops_tone, false);
                view! { <path d=d class=cls /> }
            }

            // Tier 2 -> Tier 3 edges
            {visible_agents.iter().enumerate().map(|(i, a)| {
                let ax = agent_xs[i];
                let parent_x = a
                    .project_id
                    .as_deref()
                    .and_then(|pid| proj_lookup.iter().find(|(id, _)| id == pid).map(|(_, x)| *x))
                    .unwrap_or(ops_x);
                let tone = agent_tone(a);
                let animated = a.mood == "working" || a.swarm_active > 0;
                let cls = edge_class(tone, animated);
                let d = format!("M {parent_x:.0} 114 C {parent_x:.0} 138, {ax:.0} 136, {ax:.0} 156");
                view! { <path d=d class=cls /> }
            }).collect_view()}

            // Tier 1: Vulp root node
            <g class="vulp-mon-node"
                class:is-selected=sel == SelectedNode::Vulp
                tabindex="0" role="button" aria-label="Inspect Vulp"
                on:click=move |_| selected.set(SelectedNode::Vulp)
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if matches!(ev.key().as_str(), "Enter" | " ") {
                        ev.prevent_default();
                        selected.set(SelectedNode::Vulp);
                    }
                }>
                <rect x="142" y="10" width="136" height="32" rx="16" class="vulp-mon-node__pill is-brand" />
                <text x="210" y="30" text-anchor="middle" class="vulp-mon-node__title">{vulp_title}</text>
            </g>

            // Tier 2: Project nodes
            {visible_projects.into_iter().enumerate().map(|(i, p)| {
                let x = mid_xs[i];
                let rx = x - 56.0;
                let pid = p.id.clone();
                let pid_click = p.id.clone();
                let pid_key = p.id.clone();
                let is_sel = sel == SelectedNode::Project(pid);
                let rect_cls = if p.active_handoffs > 0 {
                    "vulp-mon-node__box is-brand"
                } else {
                    "vulp-mon-node__box is-idle"
                };
                let label = short_label(&p.name, 14);
                let aria = format!("Inspect project {}", p.name);
                view! {
                    <g class="vulp-mon-node"
                        class:is-selected=is_sel
                        tabindex="0" role="button" aria-label=aria
                        on:click=move |_| selected.set(SelectedNode::Project(pid_click.clone()))
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if matches!(ev.key().as_str(), "Enter" | " ") {
                                ev.prevent_default();
                                selected.set(SelectedNode::Project(pid_key.clone()));
                            }
                        }>
                        <rect x=format!("{rx:.0}") y="84" width="112" height="30" rx="8" class=rect_cls />
                        <text x=format!("{x:.0}") y="103" text-anchor="middle" class="vulp-mon-node__label">{label}</text>
                    </g>
                }
            }).collect_view()}

            // Tier 2: Ops & Infra node
            {
                let rx = ops_x - 52.0;
                let rect_cls = format!("vulp-mon-node__box {ops_tone}");
                view! {
                    <g class="vulp-mon-node"
                        class:is-selected=sel == SelectedNode::Ops
                        tabindex="0" role="button" aria-label="Inspect Ops and Infra"
                        on:click=move |_| selected.set(SelectedNode::Ops)
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if matches!(ev.key().as_str(), "Enter" | " ") {
                                ev.prevent_default();
                                selected.set(SelectedNode::Ops);
                            }
                        }>
                        <rect x=format!("{rx:.0}") y="84" width="104" height="30" rx="8" class=rect_cls />
                        <text x=format!("{ops_x:.0}") y="103" text-anchor="middle" class="vulp-mon-node__label">"Ops & Infra"</text>
                    </g>
                }
            }

            // Tier 3: Specialist agent nodes
            {if visible_agents.is_empty() {
                view! {
                    <text x="210" y="184" text-anchor="middle" class="vulp-mon-node__sub is-idle">
                        "No specialist agents yet — ask Vulp to create one"
                    </text>
                }.into_any()
            } else {
                visible_agents.into_iter().enumerate().map(|(i, a)| {
                    let cx = agent_xs[i];
                    let dot_x = cx + 15.0;
                    let aid = a.id.clone();
                    let aid_click = a.id.clone();
                    let aid_key = a.id.clone();
                    let is_sel = sel == SelectedNode::Agent(aid);
                    let tone = agent_tone(&a);
                    let ring_cls = if a.swarm_active > 0 {
                        format!("vulp-mon-node__ring {tone} is-swarm")
                    } else {
                        format!("vulp-mon-node__ring {tone}")
                    };
                    let dot_cls = format!("vulp-mon-node__dot {tone}");
                    let sub_cls = format!("vulp-mon-node__sub {tone}");
                    let name = short_label(&a.name, 7);
                    let sub = agent_sub_label(&a);
                    let aria = format!("Inspect agent {}", a.name);
                    view! {
                        <g class="vulp-mon-node"
                            class:is-selected=is_sel
                            tabindex="0" role="button" aria-label=aria
                            on:click=move |_| selected.set(SelectedNode::Agent(aid_click.clone()))
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                if matches!(ev.key().as_str(), "Enter" | " ") {
                                    ev.prevent_default();
                                    selected.set(SelectedNode::Agent(aid_key.clone()));
                                }
                            }>
                            <circle cx=format!("{cx:.0}") cy="176" r="20" class=ring_cls />
                            <text x=format!("{cx:.0}") y="180" text-anchor="middle" class="vulp-mon-node__agent">{name}</text>
                            <circle cx=format!("{dot_x:.0}") cy="161" r="4.5" class=dot_cls />
                            <text x=format!("{cx:.0}") y="212" text-anchor="middle" class=sub_cls>{sub}</text>
                        </g>
                    }
                }).collect_view().into_any()
            }}

            {(extra_agents > 0).then(|| view! {
                <text x="410" y="223" text-anchor="end" class="vulp-mon-node__sub is-idle">
                    {format!("+{extra_agents} more")}
                </text>
            })}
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
            let subtitle = if let Some(proj) = &agent.project_name {
                format!("{} · {} ({})", agent.name, agent.place, proj)
            } else {
                format!("{} · {}", agent.name, agent.place)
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
            let swarm_note = (agent.swarm_total > 0).then(|| {
                format!(
                    "Swarm: {} running · {} failed / {} workers",
                    agent.swarm_active, agent.swarm_failed, agent.swarm_total
                )
            });
            view! {
                <div class="vulp-mon-inspector">
                    <div class="vulp-mon-inspector__title">{subtitle}</div>
                    <p class="vulp-mon-inspector__desc">{detail}</p>
                    {swarm_note.map(|n| view! { <p class="vulp-mon-inspector__meta">{n}</p> })}
                    <div class="vulp-mon-inspector__actions">
                        {can_watch.then(|| view! {
                            <button type="button" class="k-btn k-btn--primary k-btn--sm"
                                on:click=move |_| computer_popup.open(aid.clone(), aname.clone(), None)>
                                "Watch Computer"
                            </button>
                        })}
                        <a class="k-btn k-btn--sm" href=href>"Open Chat"</a>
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
                <div class="vulp-mon-inspector">
                    <div class="vulp-mon-inspector__title">{format!("Project · {}", project.name)}</div>
                    <p class="vulp-mon-inspector__desc">{desc}</p>
                    <div class="vulp-mon-inspector__actions">
                        <a class="k-btn k-btn--primary k-btn--sm" href=href>"Open Project"</a>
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
            view! {
                <div class="vulp-mon-inspector">
                    <div class="vulp-mon-inspector__title">"Ops & Infra"</div>
                    <p class="vulp-mon-inspector__desc">{desc}</p>
                    <div class="vulp-mon-inspector__actions">
                        <a class="k-btn k-btn--sm" href="/settings/providers">"Providers"</a>
                        <a class="k-btn k-btn--sm" href="/settings/machines">"Machines"</a>
                    </div>
                </div>
            }
            .into_any()
        }
        SelectedNode::Vulp => render_vulp_inspector(&snap, profile).into_any(),
    }
}

fn render_vulp_inspector(snap: &MonitorSnapshot, profile: Callback<()>) -> impl IntoView {
    let router_state = if snap.vulp.decision_routing {
        format!("Decision Router active ({})", snap.vulp.decision_model)
    } else {
        "Decision Router off — enable in Settings > Decision model".into()
    };
    view! {
        <div class="vulp-mon-inspector">
            <div class="vulp-mon-inspector__title">{format!("{} · {}", snap.vulp.name, snap.vulp.role)}</div>
            <p class="vulp-mon-inspector__desc">{router_state}</p>
            <div class="vulp-mon-inspector__actions">
                <button type="button" class="k-btn k-btn--sm" on:click=move |_| profile.run(())>
                    "Edit Profile"
                </button>
                <a class="k-btn k-btn--sm" href="/settings/decisions">"Decision Model"</a>
            </div>
        </div>
    }
}
