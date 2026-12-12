#[cfg(target_arch = "wasm32")]
use crate::conversation::panels::swarm_api::SwarmDetailResponse;
#[cfg(target_arch = "wasm32")]
use crate::conversation::panels::swarm_files::compact_line;
#[cfg(target_arch = "wasm32")]
use crate::conversation::panels::swarm_hive::{HiveCell, HiveFlowKind, HiveOrbState, HiveScene};

#[cfg(target_arch = "wasm32")]
use super::{draw_frame_chrome, draw_frame_footer, draw_signal_dot, CanvasTheme};

#[cfg(target_arch = "wasm32")]
pub(super) fn draw_hive_to_canvas(
    ctx: &web_sys::CanvasRenderingContext2d,
    width: f64,
    height: f64,
    detail: &SwarmDetailResponse,
    hive: &HiveScene,
    theme: &CanvasTheme,
) {
    draw_frame_chrome(
        ctx,
        width,
        height,
        detail,
        hive.step_index,
        hive.total_steps,
        hive.elapsed_ms,
        hive.current_event.as_ref(),
        theme,
    );

    let stage_top = 44.0;
    let stage_h = 334.0;
    let scale = (width / hive.width).min(stage_h / hive.height).min(1.0);
    let off_x = (width - hive.width * scale) * 0.5;
    let off_y = stage_top + (stage_h - hive.height * scale) * 0.5;

    ctx.save();
    let _ = ctx.translate(off_x, off_y);
    let _ = ctx.scale(scale, scale);

    draw_hex_cell_shell(ctx, &hive.center_cell, true, theme);
    ctx.set_fill_style_str(&theme.muted);
    ctx.set_font("600 8.5px ui-monospace, monospace");
    ctx.set_text_align("center");
    let _ = ctx.fill_text(
        "COORDINATOR",
        hive.center_cell.cx,
        hive.center_cell.cy - 58.0,
    );

    let coord = &hive.coord_orb;
    ctx.set_fill_style_str(&theme.pill_coord);
    ctx.set_stroke_style_str(&theme.brand);
    ctx.set_line_width(1.8);
    ctx.begin_path();
    let _ = ctx.arc(coord.x, coord.y, 17.5, 0.0, std::f64::consts::TAU);
    ctx.fill();
    ctx.stroke();

    ctx.set_fill_style_str(&theme.ink);
    ctx.set_font("700 12px system-ui, -apple-system, sans-serif");
    let _ = ctx.fill_text(&coord.monogram, coord.x, coord.y + 4.0);
    let _ = ctx.fill_text(
        &compact_line(&hive.coord_name, 16),
        hive.center_cell.cx,
        hive.center_cell.cy + 16.0,
    );

    ctx.set_fill_style_str(
        if hive.total_workers > 0 && hive.total_done == hive.total_workers {
            &theme.success
        } else {
            &theme.muted
        },
    );
    ctx.set_font("600 10px ui-monospace, monospace");
    let _ = ctx.fill_text(
        &format!("{} of {} done", hive.total_done, hive.total_workers),
        hive.center_cell.cx,
        hive.center_cell.cy + 33.0,
    );

    for cell in &hive.group_cells {
        draw_hex_cell_shell(ctx, cell, false, theme);

        ctx.set_fill_style_str(&theme.ink);
        ctx.set_font("600 10.5px system-ui, -apple-system, sans-serif");
        ctx.set_text_align("center");
        let _ = ctx.fill_text(&compact_line(&cell.title, 16), cell.cx, cell.cy - 66.0);

        let complete = cell.total_count > 0 && cell.done_count == cell.total_count;
        ctx.set_fill_style_str(if complete {
            &theme.success
        } else {
            &theme.muted
        });
        ctx.set_font("600 9.5px ui-monospace, monospace");
        let _ = ctx.fill_text(
            &format!("{}/{}", cell.done_count, cell.total_count),
            cell.cx,
            cell.cy - 50.0,
        );

        for orb in &cell.orbs {
            let stroke = match orb.state {
                HiveOrbState::Working => &theme.brand,
                HiveOrbState::Waiting => &theme.warn,
                HiveOrbState::Done => &theme.success,
                HiveOrbState::Failed => &theme.danger,
                HiveOrbState::NotSpawnedYet | HiveOrbState::Stopped => &theme.border,
            };
            ctx.save();
            ctx.set_fill_style_str(&theme.pill);
            ctx.set_stroke_style_str(stroke);
            ctx.set_line_width(if orb.is_sender || orb.is_mentioned {
                2.2
            } else {
                1.6
            });
            if orb.state == HiveOrbState::NotSpawnedYet || (orb.is_mentioned && !orb.is_sender) {
                let dashes = js_sys::Array::of2(&3.0.into(), &2.5.into());
                let _ = ctx.set_line_dash(&dashes);
            }
            ctx.begin_path();
            let _ = ctx.arc(orb.x, orb.y, orb.r, 0.0, std::f64::consts::TAU);
            ctx.fill();
            ctx.stroke();
            ctx.restore();

            ctx.set_fill_style_str(if orb.state == HiveOrbState::NotSpawnedYet {
                &theme.muted
            } else {
                &theme.ink
            });
            ctx.set_font("650 9px ui-monospace, monospace");
            let _ = ctx.fill_text(&orb.monogram, orb.x, orb.y + 3.2);

            ctx.set_fill_style_str(&theme.muted);
            ctx.set_font("500 9px system-ui, -apple-system, sans-serif");
            let _ = ctx.fill_text(&orb.short_label, orb.x, orb.y + orb.r + 10.0);
        }
    }
    ctx.set_text_align("left");

    for flow in &hive.flows {
        let is_sent = flow.kind == HiveFlowKind::MessageSent;
        let color = if is_sent { &theme.brand } else { &theme.warn };
        ctx.save();
        ctx.set_stroke_style_str(color);
        ctx.set_line_width(if is_sent { 2.1 } else { 1.5 });
        if !is_sent {
            let dashes = js_sys::Array::of2(&5.0.into(), &4.0.into());
            let _ = ctx.set_line_dash(&dashes);
        }
        ctx.begin_path();
        ctx.move_to(flow.x1, flow.y1);
        ctx.quadratic_curve_to(flow.cx, flow.cy, flow.x2, flow.y2);
        ctx.stroke();

        let angle = (flow.y2 - flow.cy).atan2(flow.x2 - flow.cx);
        let len = if is_sent { 8.5 } else { 7.2 };
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        ctx.move_to(flow.x2, flow.y2);
        ctx.line_to(
            flow.x2 - len * (angle - 0.42).cos(),
            flow.y2 - len * (angle - 0.42).sin(),
        );
        ctx.line_to(
            flow.x2 - len * (angle + 0.42).cos(),
            flow.y2 - len * (angle + 0.42).sin(),
        );
        ctx.close_path();
        ctx.fill();
        ctx.restore();

        if is_sent {
            let mx = 0.25 * flow.x1 + 0.5 * flow.cx + 0.25 * flow.x2;
            let my = 0.25 * flow.y1 + 0.5 * flow.cy + 0.25 * flow.y2;
            draw_signal_dot(ctx, mx, my, theme);
        }
    }
    ctx.restore();

    draw_frame_footer(
        ctx,
        width,
        height,
        detail,
        hive.current_event.as_ref(),
        theme,
    );
}

#[cfg(target_arch = "wasm32")]
fn draw_hex_cell_shell(
    ctx: &web_sys::CanvasRenderingContext2d,
    cell: &HiveCell,
    is_center: bool,
    theme: &CanvasTheme,
) {
    let v = &cell.vertices;
    ctx.set_fill_style_str(if is_center {
        &theme.pill_coord
    } else {
        &theme.card
    });
    ctx.set_stroke_style_str(&theme.border);
    ctx.set_line_width(1.3);
    ctx.begin_path();
    ctx.move_to(v[0].0, v[0].1);
    for pt in &v[1..] {
        ctx.line_to(pt.0, pt.1);
    }
    ctx.close_path();
    ctx.fill();
    ctx.stroke();

    if cell.done_count > 0 && cell.total_count > 0 {
        let frac = (cell.done_count as f64 / cell.total_count as f64).clamp(0.0, 1.0);
        let mut remaining = frac * 6.0;
        ctx.save();
        ctx.set_stroke_style_str(&theme.success);
        ctx.set_line_width(2.4);
        ctx.begin_path();
        ctx.move_to(v[0].0, v[0].1);
        for i in 0..6 {
            if remaining <= 0.0 {
                break;
            }
            let a = v[i];
            let b = v[(i + 1) % 6];
            let seg = remaining.min(1.0);
            ctx.line_to(a.0 + (b.0 - a.0) * seg, a.1 + (b.1 - a.1) * seg);
            remaining -= 1.0;
        }
        ctx.stroke();
        ctx.restore();
    }
}
