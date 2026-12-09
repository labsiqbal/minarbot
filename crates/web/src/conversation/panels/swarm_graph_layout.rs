use std::collections::HashMap;
use std::f64::consts::PI;

use super::swarm_graph::{EdgeKind, GraphEdge, GraphMode, GraphNode, GRAPH_BASE_WIDTH};

pub(super) type NodeBox = (f64, f64, f64, f64);
pub(super) type LayoutMap = HashMap<String, NodeBox>;

pub(super) fn compute_layout(
    coord_key: &str,
    workers: &[String],
    mode: GraphMode,
) -> (f64, f64, LayoutMap) {
    let mut pos = HashMap::new();
    let count = workers.len();
    let width = GRAPH_BASE_WIDTH;

    match mode {
        GraphMode::Hierarchy => {
            let max_per_row = match count {
                0..=5 => count.max(1),
                6..=10 => count.div_ceil(2),
                11..=15 => count.div_ceil(3),
                _ => count.div_ceil(4),
            };
            let rows = if count == 0 { 0 } else { count.div_ceil(max_per_row) };
            let pill_w = match max_per_row {
                0..=3 => 148.0,
                4 => 136.0,
                _ => 122.0,
            };
            let pill_h = 44.0;
            let height = match rows {
                0..=1 => 340.0,
                2 => 390.0,
                3 => 450.0,
                _ => 520.0,
            };
            pos.insert(coord_key.to_owned(), (width / 2.0, 62.0, 164.0, 48.0));

            let top_y = if rows <= 1 { 215.0 } else { 172.0 };
            let row_gap = if rows >= 4 { 88.0 } else { 96.0 };
            for (idx, key) in workers.iter().enumerate() {
                let row = idx / max_per_row;
                let col = idx % max_per_row;
                let in_row = (count - row * max_per_row).min(max_per_row);
                let margin = 36.0 + pill_w / 2.0;
                let span = (width - margin * 2.0).max(0.0);
                let x = if in_row <= 1 {
                    width / 2.0
                } else {
                    margin + span * (col as f64 / (in_row - 1) as f64)
                };
                let y = top_y + row as f64 * row_gap;
                pos.insert(key.clone(), (x, y, pill_w, pill_h));
            }
            (width, height, pos)
        }
        GraphMode::Traffic => {
            if count == 0 {
                pos.insert(coord_key.to_owned(), (width / 2.0, 180.0, 168.0, 48.0));
                return (width, 340.0, pos);
            }
            if count == 1 {
                pos.insert(coord_key.to_owned(), (210.0, 185.0, 156.0, 48.0));
                pos.insert(workers[0].clone(), (510.0, 185.0, 156.0, 48.0));
                return (width, 340.0, pos);
            }
            if count <= 10 {
                let height = if count <= 5 { 380.0 } else { 420.0 };
                let cx = width / 2.0;
                let cy = height / 2.0 + 10.0;
                let rx = if count <= 4 { 230.0 } else { 255.0 };
                let ry = if count <= 5 { 128.0 } else { 148.0 };
                let pill_w = if count <= 5 { 142.0 } else { 126.0 };
                let pill_h = 44.0;
                let total = count + 1;
                pos.insert(coord_key.to_owned(), (cx, cy - ry, 158.0, 48.0));
                for (idx, key) in workers.iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * (idx + 1) as f64) / total as f64;
                    let x = cx + rx * angle.cos();
                    let y = cy + ry * angle.sin();
                    pos.insert(key.clone(), (x, y, pill_w, pill_h));
                }
                (width, height, pos)
            } else {
                let height = 490.0;
                let cx = width / 2.0;
                let cy = height / 2.0;
                pos.insert(coord_key.to_owned(), (cx, cy, 148.0, 46.0));
                let inner_count = count / 3;
                let outer_count = count - inner_count;
                for (i, key) in workers[..inner_count].iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * i as f64) / inner_count.max(1) as f64;
                    let x = cx + 165.0 * angle.cos();
                    let y = cy + 105.0 * angle.sin();
                    pos.insert(key.clone(), (x, y, 114.0, 40.0));
                }
                for (i, key) in workers[inner_count..].iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * i as f64) / outer_count.max(1) as f64;
                    let x = cx + 286.0 * angle.cos();
                    let y = cy + 200.0 * angle.sin();
                    pos.insert(key.clone(), (x, y, 112.0, 38.0));
                }
                (width, height, pos)
            }
        }
    }
}

pub(super) fn make_edge(
    src: &GraphNode,
    dst: &GraphNode,
    count: usize,
    kind: EdgeKind,
    is_active: bool,
    curve_offset: f64,
) -> GraphEdge {
    let dx = dst.x - src.x;
    let dy = dst.y - src.y;
    let dist = (dx * dx + dy * dy).sqrt().max(1.0);
    let nx = -dy / dist;
    let ny = dx / dist;

    let mid_x = (src.x + dst.x) * 0.5 + nx * curve_offset;
    let mid_y = (src.y + dst.y) * 0.5 + ny * curve_offset;

    let (x1, y1) = clip_to_pill(src, mid_x - src.x, mid_y - src.y, 4.0);
    let (x2, y2) = clip_to_pill(dst, mid_x - dst.x, mid_y - dst.y, 6.0);

    let label_x = 0.25 * x1 + 0.5 * mid_x + 0.25 * x2;
    let label_y = 0.25 * y1 + 0.5 * mid_y + 0.25 * y2;

    let stroke_width = match kind {
        EdgeKind::Direct => (1.2 + (count.saturating_sub(1) as f64) * 0.65).clamp(1.2, 4.5),
        EdgeKind::Broadcast => 1.5,
        EdgeKind::Hierarchy => {
            if is_active {
                2.2
            } else {
                1.3
            }
        }
    };

    let path_d = format!(
        "M {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1}",
        x1, y1, mid_x, mid_y, x2, y2
    );

    GraphEdge {
        from: src.key.clone(),
        to: dst.key.clone(),
        count,
        kind,
        is_active,
        stroke_width,
        x1,
        y1,
        cx: mid_x,
        cy: mid_y,
        x2,
        y2,
        path_d,
        label_x,
        label_y,
    }
}

fn clip_to_pill(node: &GraphNode, vx: f64, vy: f64, pad: f64) -> (f64, f64) {
    let hw = node.w * 0.5 + pad;
    let hh = node.h * 0.5 + pad;
    let tx = if vx.abs() > 1e-4 {
        hw / vx.abs()
    } else {
        f64::INFINITY
    };
    let ty = if vy.abs() > 1e-4 {
        hh / vy.abs()
    } else {
        f64::INFINITY
    };
    let t = tx.min(ty).min(1.0);
    (node.x + vx * t, node.y + vy * t)
}
