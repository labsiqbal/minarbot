use super::*;

pub(super) fn render_inspector(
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
                if project.member_ids.len() == 1 {
                    ""
                } else {
                    "s"
                },
                project.active_handoffs,
                if project.active_handoffs == 1 {
                    ""
                } else {
                    "s"
                },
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
                        <a class="swarm-ov-action-btn" href=crate::machine_scope::link("/settings/providers")>"Providers"</a>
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
                <a class="swarm-ov-action-btn" href=crate::machine_scope::link("/settings/decisions")>"Decision Model"</a>
            </div>
        </div>
    }
}
