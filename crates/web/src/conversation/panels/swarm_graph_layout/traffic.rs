use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;

use super::super::swarm_graph::GRAPH_BASE_WIDTH;
use super::{compute_tiers, honeycomb_rows, place_centered_row, LayoutContext, LayoutMap};

fn order_by_peer_affinity(
    keys: &[String],
    direct_counts: &HashMap<(String, String), usize>,
) -> Vec<String> {
    if keys.len() <= 2 {
        return keys.to_vec();
    }
    let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let mut weight: HashMap<(&str, &str), usize> = HashMap::new();
    let mut degree: HashMap<&str, usize> = HashMap::new();
    for ((from, to), &cnt) in direct_counts {
        if from != to && key_set.contains(from.as_str()) && key_set.contains(to.as_str()) {
            *weight.entry((from.as_str(), to.as_str())).or_insert(0) += cnt;
            *weight.entry((to.as_str(), from.as_str())).or_insert(0) += cnt;
            *degree.entry(from.as_str()).or_insert(0) += cnt;
            *degree.entry(to.as_str()).or_insert(0) += cnt;
        }
    }
    if weight.is_empty() {
        return keys.to_vec();
    }
    let mut remaining: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut ordered: Vec<String> = Vec::with_capacity(keys.len());
    let start_idx = remaining
        .iter()
        .enumerate()
        .max_by_key(|&(idx, k)| (degree.get(k).copied().unwrap_or(0), usize::MAX - idx))
        .map_or(0, |(idx, _)| idx);
    ordered.push(remaining.remove(start_idx).to_owned());

    while !remaining.is_empty() {
        let last = ordered.last().map_or("", String::as_str);
        let next_idx = remaining
            .iter()
            .enumerate()
            .max_by_key(|&(idx, k)| {
                let link = weight.get(&(last, *k)).copied().unwrap_or(0);
                (link, usize::MAX - idx)
            })
            .map_or(0, |(idx, _)| idx);
        ordered.push(remaining.remove(next_idx).to_owned());
    }
    ordered
}

pub(super) fn layout_traffic(ctx: &LayoutContext<'_>) -> (f64, f64, LayoutMap) {
    let mut pos = HashMap::new();
    let count = ctx.workers.len();
    let base_w = GRAPH_BASE_WIDTH;

    if count == 0 {
        pos.insert(ctx.coord_key.to_owned(), (base_w * 0.5, 150.0, 168.0, 36.0));
        return (base_w, 300.0, pos);
    }
    if count == 1 {
        pos.insert(ctx.coord_key.to_owned(), (210.0, 156.0, 162.0, 36.0));
        pos.insert(ctx.workers[0].clone(), (510.0, 156.0, 154.0, 34.0));
        return (base_w, 300.0, pos);
    }
    if count <= 5 {
        let height = 348.0;
        let cx = base_w * 0.5;
        let cy = height * 0.5 + 8.0;
        let rx = if count <= 4 { 232.0 } else { 256.0 };
        let ry = 116.0;
        let pill_w = 146.0;
        let pill_h = 34.0;
        let total = count + 1;
        pos.insert(ctx.coord_key.to_owned(), (cx, cy - ry, 162.0, 36.0));
        for (idx, key) in ctx.workers.iter().enumerate() {
            let angle = -PI / 2.0 + (2.0 * PI * (idx + 1) as f64) / total as f64;
            let x = cx + rx * angle.cos();
            let y = cy + ry * angle.sin();
            pos.insert(key.clone(), (x, y, pill_w, pill_h));
        }
        return (base_w, height, pos);
    }

    // 6..=20+ workers: spacious, collision-guaranteed staggered multi-row mesh stage.
    let width = if count >= 8 { 760.0 } else { base_w };
    let tiers = compute_tiers(ctx.coord_key, ctx.workers, ctx.parents);
    let tier1_raw: Vec<String> = ctx
        .workers
        .iter()
        .filter(|k| tiers.get(*k).copied().unwrap_or(1) == 1)
        .cloned()
        .collect();
    let deeper_raw: Vec<String> = ctx
        .workers
        .iter()
        .filter(|k| tiers.get(*k).copied().unwrap_or(1) >= 2)
        .cloned()
        .collect();

    let rows: Vec<Vec<String>> =
        if !deeper_raw.is_empty() && !tier1_raw.is_empty() && tier1_raw.len() <= 4 {
            let tier1 = order_by_peer_affinity(&tier1_raw, ctx.direct_counts);
            let mut groups: Vec<Vec<String>> = vec![Vec::new(); tier1.len()];
            let t1_idx: HashMap<&str, usize> = tier1
                .iter()
                .enumerate()
                .map(|(i, k)| (k.as_str(), i))
                .collect();
            for key in &deeper_raw {
                let mut cur = key.as_str();
                let mut root_idx = 0_usize;
                for _ in 0..=ctx.workers.len() {
                    if let Some(&idx) = t1_idx.get(cur) {
                        root_idx = idx;
                        break;
                    }
                    let next = ctx.parents.get(cur).map_or(ctx.coord_key, String::as_str);
                    if next == ctx.coord_key || next == cur {
                        break;
                    }
                    cur = next;
                }
                groups[root_idx].push(key.clone());
            }
            let sub_sizes = honeycomb_rows(deeper_raw.len());
            let sub_row_count = sub_sizes.len().max(1);
            let mut sub_rows: Vec<Vec<String>> = vec![Vec::new(); sub_row_count];
            for mut group in groups {
                group = order_by_peer_affinity(&group, ctx.direct_counts);
                let g_len = group.len();
                let mut g_cursor = 0_usize;
                for (r, sub_row) in sub_rows.iter_mut().enumerate() {
                    let remaining_rows = sub_row_count - r;
                    let remaining_items = g_len.saturating_sub(g_cursor);
                    let take = remaining_items.div_ceil(remaining_rows);
                    for item in group.iter().skip(g_cursor).take(take) {
                        sub_row.push(item.clone());
                    }
                    g_cursor += take;
                }
            }
            let flat_sub: Vec<String> = sub_rows.into_iter().flatten().collect();
            let mut out = vec![tier1];
            let mut c = 0_usize;
            for sz in sub_sizes {
                out.push(flat_sub[c..c + sz].to_vec());
                c += sz;
            }
            out
        } else {
            let ordered = order_by_peer_affinity(ctx.workers, ctx.direct_counts);
            let sizes = honeycomb_rows(ordered.len());
            let mut out = Vec::with_capacity(sizes.len());
            let mut c = 0_usize;
            for sz in sizes {
                out.push(ordered[c..c + sz].to_vec());
                c += sz;
            }
            out
        };

    let max_in_row = rows.iter().map(Vec::len).max().unwrap_or(3);
    let pill_w = if max_in_row <= 3 {
        150.0
    } else if width >= 760.0 {
        142.0
    } else {
        136.0
    };
    let pill_h = 34.0;
    pos.insert(ctx.coord_key.to_owned(), (width * 0.5, 52.0, 162.0, 36.0));

    let row_pitch = match rows.len() {
        0..=3 => 92.0,
        4 => 86.0,
        _ => 82.0,
    };
    let first_row_y = 144.0;
    let mut max_y = first_row_y;
    for (r, row_keys) in rows.iter().enumerate() {
        let in_row = row_keys.len();
        let prev_same = r > 0 && rows[r - 1].len() == in_row;
        let next_same = r + 1 < rows.len() && rows[r + 1].len() == in_row;
        let stagger_x = if in_row >= 3 && (prev_same || next_same) {
            if r % 2 == 1 {
                14.0
            } else {
                -14.0
            }
        } else {
            0.0
        };
        let desired_pitch = match in_row {
            4 => 176.0,
            3 => 224.0,
            2 => 280.0,
            _ => 0.0,
        };
        let y = first_row_y + r as f64 * row_pitch;
        let bow_y = if in_row >= 3 { 5.0 } else { 0.0 };
        place_centered_row(
            &mut pos,
            row_keys,
            width,
            y,
            pill_w,
            pill_h,
            desired_pitch,
            stagger_x,
            bow_y,
        );
        max_y = y + bow_y;
    }
    let height = (max_y + 56.0).max(336.0);
    (width, height, pos)
}
