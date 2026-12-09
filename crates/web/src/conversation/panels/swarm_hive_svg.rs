use super::swarm_files::compact_line;
use super::{HiveFlowKind, HiveOrbState, HiveScene};
use crate::conversation::*;

pub(in crate::conversation::panels) fn render_hive_svg(
    hive: &HiveScene,
    sel_node: &Option<String>,
    selected_node: RwSignal<Option<String>>,
) -> impl IntoView {
    let vb = format!("0 0 {} {}", hive.width, hive.height);
    let center = hive.center_cell.clone();
    let center_frac = if center.total_count == 0 {
        0.0
    } else {
        (center.done_count as f64 / center.total_count as f64).clamp(0.0, 1.0)
    };
    let center_dash = format!(
        "{:.1} {:.1}",
        center_frac * center.perimeter,
        center.perimeter
    );
    let coord = hive.coord_orb.clone();
    let coord_key = coord.key.clone();
    let coord_selected = sel_node.as_deref() == Some("coordinator");
    let coord_state_cls = coord.state.css_class();
    let coord_emp_cls = if coord.is_sender {
        "is-sender"
    } else if coord.is_mentioned {
        "is-mentioned"
    } else {
        ""
    };
    let coord_sel_cls = if coord_selected { "is-selected" } else { "" };
    let coord_title = compact_line(&hive.coord_name, 16);
    let coord_progress = format!("{} of {} done", hive.total_done, hive.total_workers);

    let cells_view = hive
        .group_cells
        .iter()
        .map(|cell| {
            let frac = if cell.total_count == 0 {
                0.0
            } else {
                (cell.done_count as f64 / cell.total_count as f64).clamp(0.0, 1.0)
            };
            let dash = format!("{:.1} {:.1}", frac * cell.perimeter, cell.perimeter);
            let show_progress = cell.done_count > 0 && cell.total_count > 0;
            let all_done = cell.total_count > 0 && cell.done_count == cell.total_count;
            let has_active_member = cell.orbs.iter().any(|o| o.is_sender || o.is_mentioned);
            let cell_cls = format!(
                "swarm-hive-cell {} {}",
                if all_done { "is-complete" } else { "" },
                if has_active_member { "is-active" } else { "" }
            );
            let points = cell.polygon_points.clone();
            let path_d = cell.closed_path_d.clone();
            let title = compact_line(&cell.title, 16);
            let count_str = format!("{}/{}", cell.done_count, cell.total_count);
            let cx_str = format!("{:.1}", cell.cx);
            let title_y = format!("{:.1}", cell.cy - 66.0);
            let count_y = format!("{:.1}", cell.cy - 50.0);
            let overflow = cell.overflow_count;
            let ov_x = format!("{:.1}", cell.cx - 14.0);
            let ov_y = format!("{:.1}", cell.cy + 58.0);
            let ov_ty = format!("{:.1}", cell.cy + 68.5);
            let orbs = cell.orbs.clone();

            view! {
                <g class=cell_cls>
                    <polygon class="swarm-hive-hex__bg" points=points />
                    {show_progress.then(|| view! {
                        <path
                            class="swarm-hive-hex__progress"
                            d=path_d
                            fill="none"
                            stroke-dasharray=dash
                        />
                    })}
                    <text
                        class="swarm-hive-cell__title"
                        x=cx_str.clone()
                        y=title_y
                        text-anchor="middle">
                        {title}
                    </text>
                    <text
                        class=if all_done {
                            "swarm-hive-cell__count is-complete"
                        } else {
                            "swarm-hive-cell__count"
                        }
                        x=cx_str.clone()
                        y=count_y
                        text-anchor="middle">
                        {count_str}
                    </text>

                    {orbs.into_iter().map(|orb| {
                        let is_selected = sel_node.as_deref() == Some(orb.key.as_str());
                        let state_cls = orb.state.css_class();
                        let emp_cls = if orb.is_sender {
                            "is-sender"
                        } else if orb.is_mentioned {
                            "is-mentioned"
                        } else {
                            ""
                        };
                        let lead_cls = if orb.is_lead { "is-lead" } else { "" };
                        let sel_cls = if is_selected { "is-selected" } else { "" };
                        let show_halo = orb.state == HiveOrbState::Working
                            || orb.is_sender
                            || orb.is_mentioned;
                        let badge_dash = if orb.state == HiveOrbState::NotSpawnedYet {
                            "3 2.5"
                        } else if orb.is_mentioned && !orb.is_sender {
                            "3.5 2.5"
                        } else {
                            ""
                        };
                        let ox = format!("{:.1}", orb.x);
                        let oy = format!("{:.1}", orb.y);
                        let r_str = format!("{:.1}", orb.r);
                        let halo_r = format!("{:.1}", orb.r + 5.5);
                        let ring_r = format!("{:.1}", orb.r + 3.0);
                        let mono_y = format!("{:.1}", orb.y + 3.4);
                        let lbl_y = format!("{:.1}", orb.y + orb.r + 10.5);
                        let orb_key = orb.key.clone();

                        view! {
                            <g class=format!("swarm-hive-orb {state_cls} {emp_cls} {lead_cls} {sel_cls}")
                                on:click=move |_| {
                                    selected_node.update(|cur| {
                                        if cur.as_deref() == Some(orb_key.as_str()) {
                                            *cur = None;
                                        } else {
                                            *cur = Some(orb_key.clone());
                                        }
                                    });
                                }>
                                <title>{orb.tooltip}</title>
                                {show_halo.then(|| view! {
                                    <circle
                                        class="swarm-hive-orb__halo"
                                        cx=ox.clone()
                                        cy=oy.clone()
                                        r=halo_r
                                    />
                                })}
                                {(orb.is_sender || orb.is_mentioned || is_selected).then(|| view! {
                                    <circle
                                        class="swarm-hive-orb__active-ring"
                                        cx=ox.clone()
                                        cy=oy.clone()
                                        r=ring_r
                                        stroke-dasharray=if orb.is_mentioned && !orb.is_sender { "3.5 2.5" } else { "" }
                                    />
                                })}
                                <circle
                                    class="swarm-hive-orb__badge"
                                    cx=ox.clone()
                                    cy=oy.clone()
                                    r=r_str
                                    stroke-dasharray=badge_dash
                                />
                                <text
                                    class="swarm-hive-orb__mono"
                                    x=ox.clone()
                                    y=mono_y
                                    text-anchor="middle">
                                    {orb.monogram}
                                </text>
                                <text
                                    class="swarm-hive-orb__label"
                                    x=ox
                                    y=lbl_y
                                    text-anchor="middle">
                                    {orb.short_label}
                                </text>
                            </g>
                        }
                    }).collect_view()}

                    {(overflow > 0).then(|| view! {
                        <g class="swarm-hive-overflow">
                            <rect x=ov_x y=ov_y width="28" height="14" rx="7" />
                            <text x=cx_str y=ov_ty text-anchor="middle">{format!("+{overflow}")}</text>
                        </g>
                    })}
                </g>
            }
        })
        .collect_view();

    let flows_view = hive
        .flows
        .iter()
        .map(|flow| {
            let dimmed = sel_node
                .as_deref()
                .is_some_and(|sel| flow.from != sel && flow.to != sel);
            let dim_cls = if dimmed { "is-dimmed" } else { "" };
            let d = flow.path_d.clone();
            match flow.kind {
                HiveFlowKind::MessageSent => {
                    let d_glow = d.clone();
                    let d_halo = d.clone();
                    let d_dot = d.clone();
                    view! {
                        <g class=format!("swarm-hive-flow is-sent {dim_cls}")>
                            <path
                                class="swarm-hive-flow__glow"
                                d=d_glow
                                fill="none"
                                stroke-linecap="round"
                            />
                            <path
                                class="swarm-hive-flow__line is-sent"
                                d=d
                                fill="none"
                                stroke-linecap="round"
                                marker-end="url(#swarm-arrow-active)"
                            />
                            <circle class="swarm-svg-flow-halo" r="6.5">
                                <animateMotion dur="1.15s" repeatCount="indefinite" path=d_halo />
                            </circle>
                            <circle class="swarm-svg-flow-dot" r="3.6">
                                <animateMotion dur="1.15s" repeatCount="indefinite" path=d_dot />
                            </circle>
                        </g>
                    }
                    .into_any()
                }
                HiveFlowKind::WaitingOn => view! {
                    <g class=format!("swarm-hive-flow is-waiting {dim_cls}")>
                        <path
                            class="swarm-hive-flow__line is-waiting"
                            d=d
                            fill="none"
                            stroke-dasharray="5 4"
                            stroke-linecap="round"
                            marker-end="url(#swarm-arrow-waiting)"
                        />
                    </g>
                }
                .into_any(),
            }
        })
        .collect_view();

    let show_center_progress = center.done_count > 0 && center.total_count > 0;
    let center_complete = center.total_count > 0 && center.done_count == center.total_count;
    let cx_c = format!("{:.1}", center.cx);
    let coord_x_str = format!("{:.1}", coord.x);
    let coord_y_str = format!("{:.1}", coord.y);
    let coord_mono_y = format!("{:.1}", coord.y + 4.0);
    let coord_dot_x = format!("{:.1}", coord.x + 13.0);
    let coord_dot_y = format!("{:.1}", coord.y + 12.0);

    view! {
        <svg class="swarm-net-svg swarm-hive-svg" viewBox=vb role="img" aria-label="Swarm live hive graph">
            <defs>
                <marker id="swarm-arrow-active" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.8" markerHeight="5.8" orient="auto-start-reverse">
                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-active" />
                </marker>
                <marker id="swarm-arrow-waiting" viewBox="0 0 10 10" refX="8.2" refY="5" markerWidth="5.4" markerHeight="5.4" orient="auto-start-reverse">
                    <path d="M 1 1.5 L 9 5 L 1 8.5 L 2.8 5 z" class="swarm-svg-arrow is-waiting" />
                </marker>
            </defs>

            <g class="swarm-hive-cells">
                <g class=format!(
                    "swarm-hive-cell is-center {}",
                    if center_complete { "is-complete" } else { "" }
                )>
                    <polygon class="swarm-hive-hex__bg is-center" points=center.polygon_points />
                    {show_center_progress.then(|| view! {
                        <path
                            class="swarm-hive-hex__progress"
                            d=center.closed_path_d
                            fill="none"
                            stroke-dasharray=center_dash
                        />
                    })}
                    <text
                        class="swarm-hive-center__eyebrow"
                        x=cx_c.clone()
                        y=format!("{:.1}", center.cy - 58.0)
                        text-anchor="middle">
                        "COORDINATOR"
                    </text>

                    <g class=format!("swarm-hive-orb is-coord {coord_state_cls} {coord_emp_cls} {coord_sel_cls}")
                        on:click=move |_| {
                            selected_node.update(|cur| {
                                if cur.as_deref() == Some(coord_key.as_str()) {
                                    *cur = None;
                                } else {
                                    *cur = Some(coord_key.clone());
                                }
                            });
                        }>
                        <title>{coord.tooltip}</title>
                        <circle
                            class="swarm-hive-coord__outer"
                            cx=coord_x_str.clone()
                            cy=coord_y_str.clone()
                            r="21.5"
                            stroke-dasharray=if coord.is_mentioned && !coord.is_sender { "3.5 2.5" } else { "" }
                        />
                        <circle
                            class="swarm-hive-orb__badge is-coord"
                            cx=coord_x_str.clone()
                            cy=coord_y_str.clone()
                            r="16.5"
                        />
                        <text
                            class="swarm-hive-orb__mono is-coord"
                            x=coord_x_str
                            y=coord_mono_y
                            text-anchor="middle">
                            {coord.monogram}
                        </text>
                        <circle
                            class=format!("swarm-svg-node__dot {coord_state_cls}")
                            cx=coord_dot_x
                            cy=coord_dot_y
                            r="3.8"
                        />
                    </g>

                    <text
                        class="swarm-hive-center__title"
                        x=cx_c.clone()
                        y=format!("{:.1}", center.cy + 16.0)
                        text-anchor="middle">
                        {coord_title}
                    </text>
                    <text
                        class=if center_complete {
                            "swarm-hive-center__sub is-complete"
                        } else {
                            "swarm-hive-center__sub"
                        }
                        x=cx_c
                        y=format!("{:.1}", center.cy + 33.0)
                        text-anchor="middle">
                        {coord_progress}
                    </text>
                </g>

                {cells_view}
            </g>

            <g class="swarm-hive-flows">
                {flows_view}
            </g>
        </svg>
    }
}
