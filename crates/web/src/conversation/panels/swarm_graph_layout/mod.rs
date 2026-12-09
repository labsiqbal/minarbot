use std::collections::{HashMap, HashSet};

use super::swarm_graph::{EdgeKind, GraphEdge, GraphMode, GraphNode};

mod hierarchy;
mod traffic;

#[cfg(test)]
mod tests;

pub(super) type NodeBox = (f64, f64, f64, f64);
pub(super) type LayoutMap = HashMap<String, NodeBox>;

pub(super) struct LayoutContext<'a> {
    pub coord_key: &'a str,
    pub workers: &'a [String],
    /// Resolved visible parent for each worker (`coord_key` or another visible worker key).
    pub parents: &'a HashMap<String, String>,
    /// Cumulative direct message counts `(from, to) -> count` for peer-proximity ordering.
    pub direct_counts: &'a HashMap<(String, String), usize>,
}

pub(super) fn compute_layout(ctx: &LayoutContext<'_>, mode: GraphMode) -> (f64, f64, LayoutMap) {
    match mode {
        GraphMode::Hierarchy => hierarchy::layout_hierarchy(ctx),
        GraphMode::Traffic | GraphMode::Hive => traffic::layout_traffic(ctx),
    }
}

fn compute_tiers(
    coord_key: &str,
    workers: &[String],
    parents: &HashMap<String, String>,
) -> HashMap<String, usize> {
    let mut tiers = HashMap::with_capacity(workers.len() + 1);
    tiers.insert(coord_key.to_owned(), 0);
    let max_hops = workers.len() + 1;
    for key in workers {
        let mut cur = key.as_str();
        let mut depth = 0_usize;
        let mut seen = HashSet::new();
        seen.insert(cur);
        while cur != coord_key && depth < max_hops {
            let next = parents.get(cur).map_or(coord_key, String::as_str);
            depth += 1;
            if next == coord_key {
                break;
            }
            if !seen.insert(next) {
                depth = 1;
                break;
            }
            cur = next;
        }
        tiers.insert(key.clone(), depth.max(1));
    }
    tiers
}

#[allow(clippy::too_many_arguments)]
fn place_centered_row(
    pos: &mut LayoutMap,
    keys: &[String],
    width: f64,
    y: f64,
    pill_w: f64,
    pill_h: f64,
    desired_pitch: f64,
    stagger_x: f64,
    bow_y: f64,
) {
    let in_row = keys.len();
    if in_row == 0 {
        return;
    }
    let margin = 24.0 + pill_w * 0.5 + stagger_x.abs();
    let max_span = (width - margin * 2.0).max(0.0);
    let span = if in_row <= 1 {
        0.0
    } else {
        max_span.min((in_row - 1) as f64 * desired_pitch)
    };
    let start_x = (width - span) * 0.5 + stagger_x;
    for (col, key) in keys.iter().enumerate() {
        let x = if in_row <= 1 {
            width * 0.5 + stagger_x
        } else {
            start_x + span * (col as f64 / (in_row - 1) as f64)
        };
        let y_off = if bow_y.abs() > 0.1 && in_row >= 3 {
            let is_outer = col == 0 || col + 1 == in_row;
            if is_outer {
                bow_y
            } else {
                -bow_y
            }
        } else {
            0.0
        };
        pos.insert(key.clone(), (x, y + y_off, pill_w, pill_h));
    }
}

fn balanced_rows(count: usize, max_per_row: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let rows = count.div_ceil(max_per_row.max(1));
    let base = count / rows;
    let rem = count % rows;
    (0..rows).map(|r| base + usize::from(r < rem)).collect()
}

fn honeycomb_rows(count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let rows = count.div_ceil(4);
    let base = count / rows;
    let rem = count % rows;
    let mut sizes = vec![base; rows];
    if rem == 0 {
        return sizes;
    }
    if rows == 2 {
        sizes[1] += rem;
        return sizes;
    }
    if rem * 2 < rows {
        let start = (rows - rem) / 2;
        for slot in &mut sizes[start..start + rem] {
            *slot += 1;
        }
    } else if rem < rows {
        let mut out = vec![base + 1; rows];
        let narrow = rows - rem;
        let step = rows as f64 / (narrow + 1) as f64;
        for i in 0..narrow {
            let idx = ((i + 1) as f64 * step).floor() as usize;
            out[idx.min(rows - 1)] = base;
        }
        sizes = out;
    }
    sizes
}

/// Choose a quadratic curve offset that keeps edges from slicing through intermediate capsules.
pub(super) fn smart_curve_offset(
    src: &GraphNode,
    dst: &GraphNode,
    nodes: &[GraphNode],
    base_curve: f64,
    canvas_width: f64,
) -> f64 {
    let dx = dst.x - src.x;
    let dy = dst.y - src.y;
    let dist = (dx * dx + dy * dy).sqrt().max(1.0);
    let nx = -dy / dist;
    let ny = dx / dist;

    let count_hits = |offset: f64| -> (usize, bool) {
        let cx = (src.x + dst.x) * 0.5 + nx * offset;
        let cy = (src.y + dst.y) * 0.5 + ny * offset;
        let out_of_bounds = cx < 16.0 || cx > canvas_width - 16.0 || cy < 12.0;
        let mut hits = 0_usize;
        for node in nodes {
            if node.key == src.key || node.key == dst.key {
                continue;
            }
            let half_w = node.w * 0.5 + 8.0;
            let half_h = node.h * 0.5 + 8.0;
            let hit = [0.22_f64, 0.36, 0.5, 0.64, 0.78].into_iter().any(|t| {
                let u = 1.0 - t;
                let px = u * u * src.x + 2.0 * u * t * cx + t * t * dst.x;
                let py = u * u * src.y + 2.0 * u * t * cy + t * t * dst.y;
                (px - node.x).abs() < half_w && (py - node.y).abs() < half_h
            });
            if hit {
                hits += 1;
            }
        }
        (hits, out_of_bounds)
    };

    let (base_hits, base_oob) = count_hits(base_curve);
    if base_hits == 0 && !base_oob {
        return base_curve;
    }

    let prefer_sign = if base_curve.abs() > 0.1 {
        base_curve.signum()
    } else if (src.x + dst.x) * 0.5 > canvas_width * 0.5 {
        1.0
    } else {
        -1.0
    };
    let candidates: &[f64] = if dy.abs() < 28.0 {
        &[42.0, -42.0, 62.0, -62.0, 84.0, -84.0]
    } else {
        &[54.0, -54.0, 92.0, -92.0, 136.0, -136.0]
    };

    let mut best_offset = base_curve;
    let mut best_score = (base_hits, usize::from(base_oob), base_curve.abs() as usize);
    for &mag in candidates {
        let cand = mag * prefer_sign;
        let (hits, oob) = count_hits(cand);
        let score = (hits, usize::from(oob), cand.abs() as usize);
        if score < best_score {
            best_score = score;
            best_offset = cand;
            if hits == 0 && !oob {
                break;
            }
        }
    }
    best_offset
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
