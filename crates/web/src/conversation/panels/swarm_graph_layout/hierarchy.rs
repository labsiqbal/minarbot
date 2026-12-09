use std::collections::HashMap;

use super::super::swarm_graph::GRAPH_BASE_WIDTH;
use super::{balanced_rows, compute_tiers, place_centered_row, LayoutContext, LayoutMap};

fn allocate_band_columns(child_counts: &[usize], cap: usize) -> Vec<usize> {
    let mut cols = vec![1_usize; child_counts.len()];
    let mut used = cols.len();
    while used < cap {
        let mut best: Option<(usize, usize, usize, usize)> = None;
        for (idx, &children) in child_counts.iter().enumerate() {
            if cols[idx] >= children {
                continue;
            }
            let rows_needed = children.div_ceil(cols[idx]);
            let score = (rows_needed, usize::MAX - cols[idx], children);
            if best.is_none_or(|b| score > (b.0, b.1, b.2)) {
                best = Some((score.0, score.1, score.2, idx));
            }
        }
        let Some((_, _, _, idx)) = best else {
            break;
        };
        cols[idx] += 1;
        used += 1;
    }
    cols
}

fn max_subrows(child_counts: &[usize], cols: &[usize]) -> usize {
    child_counts
        .iter()
        .zip(cols.iter())
        .map(|(&n, &c)| if n == 0 { 0 } else { n.div_ceil(c.max(1)) })
        .max()
        .unwrap_or(0)
}

pub(super) fn layout_hierarchy(ctx: &LayoutContext<'_>) -> (f64, f64, LayoutMap) {
    let mut pos = HashMap::new();
    let count = ctx.workers.len();
    if count == 0 {
        pos.insert(
            ctx.coord_key.to_owned(),
            (GRAPH_BASE_WIDTH * 0.5, 150.0, 166.0, 36.0),
        );
        return (GRAPH_BASE_WIDTH, 300.0, pos);
    }

    let tiers = compute_tiers(ctx.coord_key, ctx.workers, ctx.parents);
    let max_tier = tiers.values().copied().max().unwrap_or(1);
    let tier1: Vec<String> = ctx
        .workers
        .iter()
        .filter(|k| tiers.get(*k).copied().unwrap_or(1) == 1)
        .cloned()
        .collect();

    // Flat 1-tier swarm: wrap Tier-1 cleanly into <= 4 capsules per row.
    if max_tier <= 1 {
        let row_sizes = balanced_rows(count, 4);
        let max_in_row = row_sizes.iter().copied().max().unwrap_or(1);
        let width = if count >= 8 || max_in_row >= 4 {
            740.0
        } else {
            GRAPH_BASE_WIDTH
        };
        let pill_w = if max_in_row <= 3 { 152.0 } else { 140.0 };
        let pill_h = 34.0;
        pos.insert(ctx.coord_key.to_owned(), (width * 0.5, 52.0, 166.0, 36.0));

        let top_y = if row_sizes.len() <= 1 { 178.0 } else { 146.0 };
        let row_gap = match row_sizes.len() {
            0..=2 => 90.0,
            3 => 86.0,
            _ => 80.0,
        };
        let mut cursor = 0_usize;
        let mut last_y = top_y;
        for (r, &in_row) in row_sizes.iter().enumerate() {
            let y = top_y + r as f64 * row_gap;
            place_centered_row(
                &mut pos,
                &ctx.workers[cursor..cursor + in_row],
                width,
                y,
                pill_w,
                pill_h,
                220.0,
                0.0,
                0.0,
            );
            cursor += in_row;
            last_y = y;
        }
        let height = (last_y + 58.0).max(280.0);
        return (width, height, pos);
    }

    // Multi-tier tree with 1..=4 Tier-1 leads: contiguous column bands eliminate crossed trunks.
    if !tier1.is_empty() && tier1.len() <= 4 {
        let mut t2_by_parent: Vec<Vec<String>> = vec![Vec::new(); tier1.len()];
        let t1_idx: HashMap<&str, usize> = tier1
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect();
        for key in ctx.workers {
            if tiers.get(key).copied().unwrap_or(1) == 2 {
                let p = ctx.parents.get(key).map_or(ctx.coord_key, String::as_str);
                if let Some(&idx) = t1_idx.get(p) {
                    t2_by_parent[idx].push(key.clone());
                }
            }
        }
        let child_counts: Vec<usize> = t2_by_parent.iter().map(Vec::len).collect();
        let total_t2: usize = child_counts.iter().sum();
        let cols_4 = allocate_band_columns(&child_counts, 4);
        let cols_5 = allocate_band_columns(&child_counts, 5);
        let use_5 = (tier1.len() <= 3 && total_t2 >= 5)
            || max_subrows(&child_counts, &cols_5) < max_subrows(&child_counts, &cols_4);
        let cols = if use_5 { cols_5 } else { cols_4 };
        let total_cols: usize = cols.iter().sum::<usize>().max(1);

        let width = match total_cols {
            5 => 760.0,
            4 => 740.0,
            _ => GRAPH_BASE_WIDTH,
        };
        let pill_w = match total_cols {
            5 => 128.0,
            4 => 140.0,
            _ => 150.0,
        };
        let pill_h = 34.0;
        pos.insert(ctx.coord_key.to_owned(), (width * 0.5, 52.0, 166.0, 36.0));

        let (col_x, col_pitch) = if total_cols == 1 {
            (vec![width * 0.5], 0.0)
        } else {
            let margin = 24.0 + pill_w * 0.5;
            let max_span = (total_cols - 1) as f64 * 240.0;
            let span = (width - margin * 2.0).min(max_span).max(0.0);
            let start = (width - span) * 0.5;
            let pitch = span / (total_cols - 1) as f64;
            let xs = (0..total_cols).map(|c| start + c as f64 * pitch).collect();
            (xs, pitch)
        };

        let subrows_max = max_subrows(&child_counts, &cols);
        let subrow_gap = if subrows_max <= 3 { 86.0 } else { 78.0 };
        let mut col_cursor = 0_usize;
        let mut max_y = 144.0_f64;

        for (i, t1_key) in tier1.iter().enumerate() {
            let band_cols = cols[i];
            let band_start = col_cursor;
            let band_end = col_cursor + band_cols - 1;
            let lead_x = (col_x[band_start] + col_x[band_end]) * 0.5;
            pos.insert(t1_key.clone(), (lead_x, 144.0, pill_w, pill_h));

            let children = &t2_by_parent[i];
            for (c_idx, child_key) in children.iter().enumerate() {
                let r = c_idx / band_cols;
                let c = c_idx % band_cols;
                let in_sub = (children.len() - r * band_cols).min(band_cols);
                let x = if in_sub == 1 {
                    lead_x
                } else {
                    col_x[band_start + c] + ((band_cols - in_sub) as f64 * 0.5) * col_pitch
                };
                let y = 236.0 + r as f64 * subrow_gap;
                pos.insert(child_key.clone(), (x, y, pill_w, pill_h));
                max_y = max_y.max(y);
            }
            col_cursor += band_cols;
        }

        place_deeper_tiers(
            &mut pos,
            ctx,
            &tiers,
            3..=max_tier,
            width,
            pill_w,
            pill_h,
            total_cols.clamp(4, 5),
            &mut max_y,
        );
        let height = (max_y + 56.0).max(320.0);
        return (width, height, pos);
    }

    // Multi-tier tree with > 4 Tier-1 leads: wrap Tier-1 into <= 4/row, then order Tier-2+ by parent X.
    let width = 760.0;
    let pill_w = 138.0;
    let pill_h = 34.0;
    pos.insert(ctx.coord_key.to_owned(), (width * 0.5, 52.0, 166.0, 36.0));
    let t1_rows = balanced_rows(tier1.len(), 4);
    let mut cursor = 0_usize;
    let mut max_y = 144.0_f64;
    for (r, &in_row) in t1_rows.iter().enumerate() {
        let y = 144.0 + r as f64 * 82.0;
        place_centered_row(
            &mut pos,
            &tier1[cursor..cursor + in_row],
            width,
            y,
            pill_w,
            pill_h,
            190.0,
            0.0,
            0.0,
        );
        cursor += in_row;
        max_y = y;
    }
    place_deeper_tiers(
        &mut pos,
        ctx,
        &tiers,
        2..=max_tier,
        width,
        pill_w,
        pill_h,
        4,
        &mut max_y,
    );
    let height = (max_y + 56.0).max(340.0);
    (width, height, pos)
}

#[allow(clippy::too_many_arguments)]
fn place_deeper_tiers(
    pos: &mut LayoutMap,
    ctx: &LayoutContext<'_>,
    tiers: &HashMap<String, usize>,
    tier_range: std::ops::RangeInclusive<usize>,
    width: f64,
    pill_w: f64,
    pill_h: f64,
    max_per_row: usize,
    max_y: &mut f64,
) {
    let orig_idx: HashMap<&str, usize> = ctx
        .workers
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    for tier in tier_range {
        let mut nodes: Vec<String> = ctx
            .workers
            .iter()
            .filter(|k| tiers.get(*k).copied().unwrap_or(1) == tier)
            .cloned()
            .collect();
        if nodes.is_empty() {
            continue;
        }
        nodes.sort_by(|a, b| {
            let pa = ctx.parents.get(a).map_or(ctx.coord_key, String::as_str);
            let pb = ctx.parents.get(b).map_or(ctx.coord_key, String::as_str);
            let (xa, ya) = pos.get(pa).map_or((width * 0.5, 0.0), |b| (b.0, b.1));
            let (xb, yb) = pos.get(pb).map_or((width * 0.5, 0.0), |b| (b.0, b.1));
            xa.total_cmp(&xb)
                .then_with(|| ya.total_cmp(&yb))
                .then_with(|| orig_idx.get(a.as_str()).cmp(&orig_idx.get(b.as_str())))
        });
        let row_sizes = balanced_rows(nodes.len(), max_per_row);
        let mut cursor = 0_usize;
        for &in_row in &row_sizes {
            *max_y += 84.0;
            place_centered_row(
                pos,
                &nodes[cursor..cursor + in_row],
                width,
                *max_y,
                pill_w,
                pill_h,
                if max_per_row >= 5 { 148.0 } else { 188.0 },
                0.0,
                0.0,
            );
            cursor += in_row;
        }
    }
}
