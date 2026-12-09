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
                0..=3 => 152.0,
                4 => 140.0,
                _ => 124.0,
            };
            let pill_h = 34.0;
            let height = match rows {
                0..=1 => 300.0,
                2 => 360.0,
                3 => 428.0,
                _ => 496.0,
            };
            pos.insert(coord_key.to_owned(), (width / 2.0, 56.0, 166.0, 36.0));

            let top_y = if rows <= 1 { 196.0 } else { 158.0 };
            let row_gap = if rows >= 4 { 82.0 } else { 90.0 };
            for (idx, key) in workers.iter().enumerate() {
                let row = idx / max_per_row;
                let col = idx % max_per_row;
                let in_row = (count - row * max_per_row).min(max_per_row);
                let margin = 34.0 + pill_w / 2.0;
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
                pos.insert(coord_key.to_owned(), (width / 2.0, 150.0, 168.0, 36.0));
                return (width, 300.0, pos);
            }
            if count == 1 {
                pos.insert(coord_key.to_owned(), (210.0, 156.0, 162.0, 36.0));
                pos.insert(workers[0].clone(), (510.0, 156.0, 154.0, 34.0));
                return (width, 300.0, pos);
            }
            if count <= 10 {
                let height = if count <= 5 { 348.0 } else { 396.0 };
                let cx = width / 2.0;
                let cy = height / 2.0 + 8.0;
                let rx = if count <= 4 { 232.0 } else { 256.0 };
                let ry = if count <= 5 { 116.0 } else { 138.0 };
                let pill_w = if count <= 5 { 146.0 } else { 128.0 };
                let pill_h = 34.0;
                let total = count + 1;
                pos.insert(coord_key.to_owned(), (cx, cy - ry, 162.0, 36.0));
                for (idx, key) in workers.iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * (idx + 1) as f64) / total as f64;
                    let x = cx + rx * angle.cos();
                    let y = cy + ry * angle.sin();
                    pos.insert(key.clone(), (x, y, pill_w, pill_h));
                }
                (width, height, pos)
            } else {
                let height = 472.0;
                let cx = width / 2.0;
                let cy = height / 2.0;
                pos.insert(coord_key.to_owned(), (cx, cy, 150.0, 36.0));
                let inner_count = count / 3;
                let outer_count = count - inner_count;
                for (i, key) in workers[..inner_count].iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * i as f64) / inner_count.max(1) as f64;
                    let x = cx + 165.0 * angle.cos();
                    let y = cy + 102.0 * angle.sin();
                    pos.insert(key.clone(), (x, y, 118.0, 32.0));
                }
                for (i, key) in workers[inner_count..].iter().enumerate() {
                    let angle = -PI / 2.0 + (2.0 * PI * i as f64) / outer_count.max(1) as f64;
                    let x = cx + 286.0 * angle.cos();
                    let y = cy + 194.0 * angle.sin();
                    pos.insert(key.clone(), (x, y, 114.0, 32.0));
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

    let (x1, y1) = clip_to_capsule(src, mid_x - src.x, mid_y - src.y, 4.0);
    let (x2, y2) = clip_to_capsule(dst, mid_x - dst.x, mid_y - dst.y, 6.5);

    let label_x = 0.25 * x1 + 0.5 * mid_x + 0.25 * x2;
    let label_y = 0.25 * y1 + 0.5 * mid_y + 0.25 * y2;

    let stroke_width = match kind {
        EdgeKind::Direct => (1.35 + (count.saturating_sub(1) as f64) * 0.55).clamp(1.35, 3.8),
        EdgeKind::Broadcast => 1.35,
        EdgeKind::Hierarchy => {
            if is_active {
                2.0
            } else {
                1.2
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

/// Exact ray intersection from a stadium capsule's center to its padded perimeter.
fn clip_to_capsule(node: &GraphNode, vx: f64, vy: f64, pad: f64) -> (f64, f64) {
    let len = (vx * vx + vy * vy).sqrt();
    if len <= 1e-4 {
        return (node.x, node.y);
    }
    let ux = (vx / len).abs();
    let uy = (vy / len).abs();
    let radius = node.h * 0.5 + pad;
    let half_straight = ((node.w - node.h) * 0.5).max(0.0);

    let dist = if uy > 1e-6 {
        let t_flat = radius / uy;
        if ux * t_flat <= half_straight {
            t_flat
        } else {
            let disc = (radius * radius - half_straight * half_straight * uy * uy).max(0.0);
            half_straight * ux + disc.sqrt()
        }
    } else {
        half_straight + radius
    };

    let t = (dist / len).min(1.0);
    (node.x + vx * t, node.y + vy * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::panels::swarm_graph::NodeStepState;

    fn capsule_node(x: f64, y: f64, w: f64, h: f64) -> GraphNode {
        GraphNode {
            id: "n".into(),
            key: "n".into(),
            label: "n".into(),
            sublabel: String::new(),
            is_coordinator: false,
            x,
            y,
            w,
            h,
            state: NodeStepState::Working,
            is_sender: false,
            is_mentioned: false,
            status_post_ring: false,
            broadcast_count: 0,
            tooltip: String::new(),
        }
    }

    #[test]
    fn clip_to_capsule_hits_flat_edge_and_semicircular_endcap(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let node = capsule_node(200.0, 100.0, 140.0, 34.0);
        let pad = 4.0;
        let radius = 34.0 * 0.5 + pad;
        let half_straight = (140.0 - 34.0) * 0.5;

        // Pure vertical ray hits top/bottom flat edge at y = 100 + radius.
        let (vx, vy) = clip_to_capsule(&node, 0.0, 200.0, pad);
        assert!((vx - 200.0).abs() < 1e-6);
        assert!((vy - (100.0 + radius)).abs() < 1e-6);

        // Pure horizontal ray hits endcap tip at x = 200 + half_straight + radius.
        let (hx, hy) = clip_to_capsule(&node, 200.0, 0.0, pad);
        assert!((hx - (200.0 + half_straight + radius)).abs() < 1e-6);
        assert!((hy - 100.0).abs() < 1e-6);

        // Shallow diagonal ray hits the curved endcap circle centered at (200 + half_straight, 100).
        let (dx, dy) = clip_to_capsule(&node, 200.0, 40.0, pad);
        let cap_dist = ((dx - (200.0 + half_straight)).powi(2) + (dy - 100.0).powi(2)).sqrt();
        assert!((cap_dist - radius).abs() < 1e-5);
        Ok(())
    }
}
