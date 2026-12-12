use std::collections::{HashMap, HashSet};

use super::swarm_api::{SwarmEvent, SwarmWorker, WorkerStatus};
use super::swarm_files::compact_line;
use super::swarm_graph::canonical_member_key;
use super::{
    HiveAgentOrb, HiveCell, HiveFlowEdge, HiveFlowKind, HiveOrbState, HIVE_COORD_RADIUS,
    HIVE_HEIGHT,
};

pub(super) struct WorkGroupSpec {
    pub id: String,
    pub title: String,
    pub lead_key: Option<String>,
    pub members: Vec<String>,
}

pub(super) fn build_work_groups(
    worker_order: &[String],
    worker_map: &HashMap<String, &SwarmWorker>,
    parent_of: &HashMap<String, String>,
    coord_key: &str,
) -> Vec<WorkGroupSpec> {
    if worker_order.is_empty() {
        return Vec::new();
    }
    let has_tier2 = worker_order.iter().any(|k| {
        parent_of.get(k).is_some_and(|p| p != coord_key)
            || worker_map.get(k).is_some_and(|w| w.depth > 1)
    });

    let mut raw_groups: Vec<WorkGroupSpec> = Vec::new();
    if has_tier2 {
        let mut lead_idx: HashMap<String, usize> = HashMap::new();
        for key in worker_order {
            let parent = parent_of.get(key).map_or(coord_key, String::as_str);
            let is_top = parent == coord_key && worker_map.get(key).is_none_or(|w| w.depth <= 1);
            if is_top {
                let idx = raw_groups.len();
                lead_idx.insert(key.clone(), idx);
                raw_groups.push(WorkGroupSpec {
                    id: format!("cell-{key}"),
                    title: group_title_for_worker(key, worker_map),
                    lead_key: Some(key.clone()),
                    members: vec![key.clone()],
                });
            }
        }
        let mut orphans = Vec::new();
        for key in worker_order {
            if lead_idx.contains_key(key) {
                continue;
            }
            let parent = parent_of.get(key).map_or(coord_key, String::as_str);
            if let Some(&idx) = lead_idx.get(parent) {
                raw_groups[idx].members.push(key.clone());
            } else {
                orphans.push(key.clone());
            }
        }
        if !orphans.is_empty() {
            raw_groups.push(WorkGroupSpec {
                id: "cell-other".into(),
                title: "Other".into(),
                lead_key: orphans.first().cloned(),
                members: orphans,
            });
        }
    } else if worker_order.len() <= 6 {
        for key in worker_order {
            raw_groups.push(WorkGroupSpec {
                id: format!("cell-{key}"),
                title: group_title_for_worker(key, worker_map),
                lead_key: Some(key.clone()),
                members: vec![key.clone()],
            });
        }
    } else {
        let mut role_buckets: Vec<(String, Vec<String>)> = Vec::new();
        for key in worker_order {
            let bucket = worker_map
                .get(key)
                .and_then(|w| w.role.as_deref())
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|r| compact_line(r, 20))
                .unwrap_or_else(|| {
                    key.split_once(['-', '_'])
                        .map_or_else(|| key.clone(), |(prefix, _)| prefix.to_owned())
                });
            if let Some((_, list)) = role_buckets
                .iter_mut()
                .find(|(b, _)| b.eq_ignore_ascii_case(&bucket))
            {
                list.push(key.clone());
            } else {
                role_buckets.push((bucket, vec![key.clone()]));
            }
        }
        if (2..=6).contains(&role_buckets.len()) {
            for (idx, (bucket, members)) in role_buckets.into_iter().enumerate() {
                raw_groups.push(WorkGroupSpec {
                    id: format!("cell-group-{idx}"),
                    title: compact_line(&bucket, 22),
                    lead_key: members.first().cloned(),
                    members,
                });
            }
        } else {
            for key in worker_order.iter().take(5) {
                raw_groups.push(WorkGroupSpec {
                    id: format!("cell-{key}"),
                    title: group_title_for_worker(key, worker_map),
                    lead_key: Some(key.clone()),
                    members: vec![key.clone()],
                });
            }
            let rest: Vec<String> = worker_order.iter().skip(5).cloned().collect();
            raw_groups.push(WorkGroupSpec {
                id: "cell-other".into(),
                title: "Other".into(),
                lead_key: rest.first().cloned(),
                members: rest,
            });
        }
    }

    if raw_groups.len() > 6 {
        let mut capped: Vec<WorkGroupSpec> = raw_groups.drain(..5).collect();
        let mut other_members = Vec::new();
        for extra in raw_groups {
            other_members.extend(extra.members);
        }
        capped.push(WorkGroupSpec {
            id: "cell-other".into(),
            title: "Other".into(),
            lead_key: other_members.first().cloned(),
            members: other_members,
        });
        capped
    } else {
        raw_groups
    }
}

fn group_title_for_worker(key: &str, worker_map: &HashMap<String, &SwarmWorker>) -> String {
    if let Some(w) = worker_map.get(key) {
        if let Some(role) = w.role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return compact_line(role, 22);
        }
        return compact_line(&w.name, 22);
    }
    compact_line(key, 22)
}

pub(super) const fn balanced_honeycomb_angles(count: usize) -> &'static [f64] {
    match count {
        0 => &[],
        1 => &[-30.0],
        2 => &[-150.0, -30.0],
        3 => &[-150.0, -30.0, 90.0],
        4 => &[-150.0, -30.0, 150.0, 30.0],
        5 => &[-150.0, -90.0, -30.0, 150.0, 30.0],
        _ => &[-150.0, -90.0, -30.0, 30.0, 90.0, 150.0],
    }
}

pub(super) fn hive_stage_metrics(angles: &[f64]) -> (f64, f64, f64) {
    let has_north = angles.iter().any(|&a| (a + 90.0).abs() < 1.0);
    let has_south = angles.iter().any(|&a| (a - 90.0).abs() < 1.0);
    match (has_north, has_south) {
        (false, true) => (204.0, HIVE_COORD_RADIUS, 184.0),
        (true, false) => (HIVE_HEIGHT - 204.0, HIVE_COORD_RADIUS, 184.0),
        (true, true) => (HIVE_HEIGHT * 0.5, 86.0, 164.0),
        (false, false) => (HIVE_HEIGHT * 0.5, HIVE_COORD_RADIUS, 184.0),
    }
}

pub(super) fn cell_orb_offsets(count: usize, has_overflow: bool) -> Vec<(f64, f64)> {
    let lift = if has_overflow { -3.0 } else { 0.0 };
    match count {
        0 => Vec::new(),
        1 => vec![(0.0, 8.0 + lift)],
        2 => vec![(-36.0, 8.0 + lift), (36.0, 8.0 + lift)],
        3 => vec![
            (0.0, -14.0 + lift),
            (-36.0, 30.0 + lift),
            (36.0, 30.0 + lift),
        ],
        4 => vec![
            (-36.0, -14.0 + lift),
            (36.0, -14.0 + lift),
            (-36.0, 31.0 + lift),
            (36.0, 31.0 + lift),
        ],
        5 => vec![
            (-36.0, -14.0 + lift),
            (36.0, -14.0 + lift),
            (-48.0, 23.0 + lift),
            (0.0, 35.0 + lift),
            (48.0, 23.0 + lift),
        ],
        _ => vec![
            (-48.0, -11.0 + lift),
            (0.0, -15.0 + lift),
            (48.0, -11.0 + lift),
            (-48.0, 26.0 + lift),
            (0.0, 35.0 + lift),
            (48.0, 26.0 + lift),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_handoff_shift(
    key: &str,
    base: (f64, f64),
    cell_center: (f64, f64),
    stage_center: (f64, f64),
    max_radial: f64,
    shift_px: f64,
    min_y: Option<f64>,
    siblings: &[(f64, f64)],
    is_sender: bool,
    is_mentioned: bool,
    cur_sender: Option<&str>,
    cur_mentions: &HashSet<String>,
    base_positions: &HashMap<String, (f64, f64)>,
    member_cell_center: &HashMap<String, (f64, f64)>,
) -> (f64, f64) {
    if !is_sender && !is_mentioned {
        return base;
    }
    let partner_pt = if is_sender {
        if cur_mentions.is_empty() {
            if key == "coordinator" {
                None
            } else {
                Some(stage_center)
            }
        } else {
            let mut sx = 0.0;
            let mut sy = 0.0;
            let mut n = 0_usize;
            for t in cur_mentions {
                if let Some(&(px, py)) = base_positions.get(t).or_else(|| member_cell_center.get(t))
                {
                    sx += px;
                    sy += py;
                    n += 1;
                }
            }
            (n > 0).then(|| (sx / n as f64, sy / n as f64))
        }
    } else {
        cur_sender.and_then(|s| {
            base_positions
                .get(s)
                .or_else(|| member_cell_center.get(s))
                .copied()
        })
    };

    let Some((tx, ty)) = partner_pt else {
        return base;
    };
    let dx = tx - base.0;
    let dy = ty - base.1;
    let dist = dx.hypot(dy);
    if dist < 16.0 {
        return base;
    }
    let max_step = shift_px.min(dist * 0.35);
    let ux = dx / dist;
    let uy = dy / dist;

    for frac in [1.0, 0.75, 0.5, 0.25] {
        let mut nx = base.0 + ux * (max_step * frac);
        let mut ny = base.1 + uy * (max_step * frac);
        if let Some(floor_y) = min_y {
            if ny < floor_y {
                ny = floor_y;
            }
        }
        let rdx = nx - cell_center.0;
        let rdy = ny - cell_center.1;
        let rdist = rdx.hypot(rdy);
        if rdist > max_radial && rdist > 1.0 {
            nx = cell_center.0 + (rdx / rdist) * max_radial;
            ny = cell_center.1 + (rdy / rdist) * max_radial;
        }
        if min_y.is_some_and(|floor_y| ny < floor_y) {
            continue;
        }
        let clear = siblings
            .iter()
            .all(|&(sx, sy)| (nx - sx).hypot(ny - sy) >= 36.0);
        if clear {
            return (nx, ny);
        }
    }
    base
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_hex_cell(
    id: String,
    title: String,
    cx: f64,
    cy: f64,
    radius: f64,
    done_count: usize,
    total_count: usize,
    orbs: Vec<HiveAgentOrb>,
    overflow_count: usize,
) -> HiveCell {
    // Flat-top regular hexagon starting at top-left vertex (-120°), wrapping clockwise.
    let degs = [-120.0_f64, -60.0, 0.0, 60.0, 120.0, 180.0];
    let mut vertices = [(0.0, 0.0); 6];
    for (i, deg) in degs.into_iter().enumerate() {
        let rad = deg.to_radians();
        vertices[i] = (cx + radius * rad.cos(), cy + radius * rad.sin());
    }
    let polygon_points = vertices
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" ");
    let closed_path_d = format!(
        "M {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} Z",
        vertices[0].0,
        vertices[0].1,
        vertices[1].0,
        vertices[1].1,
        vertices[2].0,
        vertices[2].1,
        vertices[3].0,
        vertices[3].1,
        vertices[4].0,
        vertices[4].1,
        vertices[5].0,
        vertices[5].1,
    );
    HiveCell {
        id,
        title,
        cx,
        cy,
        radius,
        vertices,
        polygon_points,
        closed_path_d,
        perimeter: 6.0 * radius,
        done_count,
        total_count,
        orbs,
        overflow_count,
    }
}

pub(super) fn make_hive_flow_edge(
    from: &str,
    to: &str,
    kind: HiveFlowKind,
    src: (f64, f64, f64),
    dst: (f64, f64, f64),
) -> HiveFlowEdge {
    let dx = dst.0 - src.0;
    let dy = dst.1 - src.1;
    let dist = dx.hypot(dy).max(1.0);
    let nx = -dy / dist;
    let ny = dx / dist;
    let mag = (dist * 0.16).clamp(12.0, 36.0);
    let sign = if kind == HiveFlowKind::WaitingOn {
        -1.0
    } else {
        1.0
    };
    let mid_x = (src.0 + dst.0) * 0.5 + nx * mag * sign;
    let mid_y = (src.1 + dst.1) * 0.5 + ny * mag * sign;

    let (x1, y1) = clip_circle((src.0, src.1), (mid_x, mid_y), src.2 + 3.0);
    let (x2, y2) = clip_circle((dst.0, dst.1), (mid_x, mid_y), dst.2 + 5.0);
    let path_d = format!(
        "M {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1}",
        x1, y1, mid_x, mid_y, x2, y2
    );

    HiveFlowEdge {
        from: from.to_owned(),
        to: to.to_owned(),
        kind,
        x1,
        y1,
        cx: mid_x,
        cy: mid_y,
        x2,
        y2,
        path_d,
    }
}

fn clip_circle(center: (f64, f64), toward: (f64, f64), r: f64) -> (f64, f64) {
    let vx = toward.0 - center.0;
    let vy = toward.1 - center.1;
    let len = vx.hypot(vy);
    if len <= 1e-4 {
        return center;
    }
    let t = (r / len).min(0.48);
    (center.0 + vx * t, center.1 + vy * t)
}

pub(super) fn cell_monograms(labels: &[String]) -> Vec<String> {
    let mut monos: Vec<String> = labels.iter().map(|l| worker_monogram(l)).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for m in &monos {
        *counts.entry(m.clone()).or_insert(0) += 1;
    }
    for (idx, label) in labels.iter().enumerate() {
        if counts.get(&monos[idx]).copied().unwrap_or(0) > 1 {
            let alt = first_word_monogram(label);
            if alt.len() == 2 {
                monos[idx] = alt;
            }
        }
    }
    let mut counts2: HashMap<String, usize> = HashMap::new();
    for m in &monos {
        *counts2.entry(m.clone()).or_insert(0) += 1;
    }
    for (idx, label) in labels.iter().enumerate() {
        if counts2.get(&monos[idx]).copied().unwrap_or(0) > 1 {
            if let Some(alt2) = second_word_second_char_monogram(label) {
                if !monos.contains(&alt2) {
                    monos[idx] = alt2;
                }
            }
        }
    }
    monos
}

fn first_word_monogram(name: &str) -> String {
    let first = name
        .split(['-', '_', ' '])
        .find(|s| !s.is_empty())
        .unwrap_or(name);
    first
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn second_word_second_char_monogram(name: &str) -> Option<String> {
    let parts: Vec<&str> = name
        .split(['-', '_', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 {
        let c1 = parts[0].chars().find(|c| c.is_ascii_alphanumeric())?;
        let c2 = parts[1]
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .nth(1)?;
        Some(format!(
            "{}{}",
            c1.to_ascii_uppercase(),
            c2.to_ascii_uppercase()
        ))
    } else {
        None
    }
}

pub(super) fn worker_monogram(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(['-', '_', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 {
        let a = parts[0].chars().find(|c| c.is_ascii_alphanumeric());
        let b = parts[1].chars().find(|c| c.is_ascii_alphanumeric());
        if let (Some(c1), Some(c2)) = (a, b) {
            return format!("{}{}", c1.to_ascii_uppercase(), c2.to_ascii_uppercase());
        }
    }
    let chars: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if chars.is_empty() {
        "AG".into()
    } else {
        chars
    }
}

pub(super) fn format_orb_tooltip(
    label: &str,
    worker: Option<&SwarmWorker>,
    state: HiveOrbState,
    parent_of: &HashMap<String, String>,
    coord_key: &str,
) -> String {
    let key = canonical_member_key(label);
    let via = parent_of
        .get(&key)
        .filter(|p| p.as_str() != coord_key)
        .map(|p| format!(" (via @{p})"))
        .unwrap_or_default();
    let role = worker
        .and_then(|w| w.harness_summary().or_else(|| w.role.clone()))
        .map(|r| format!(" · {r}"))
        .unwrap_or_default();
    format!("{label}{via}{role} · {}", state.label())
}

pub(super) fn hive_event_tag(ev: &SwarmEvent) -> Option<&'static str> {
    let kind = ev.kind.trim();
    if kind.eq_ignore_ascii_case("waiting") || kind.eq_ignore_ascii_case("stall") {
        return Some("waiting");
    }
    if let Some((label, _)) = ev.status_tag() {
        if label != "brief" {
            return Some(label);
        }
    }
    let mut rest = ev.text.trim_start();
    while let Some(after_at) = rest.strip_prefix('@') {
        let end = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
            .unwrap_or(after_at.len());
        if end == 0 {
            break;
        }
        rest = after_at[end..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    }
    let lower = rest.to_ascii_lowercase();
    if lower.starts_with("[waiting]") || lower.starts_with("[stall]") {
        Some("waiting")
    } else {
        ev.status_tag().map(|(l, _)| l)
    }
}

pub(super) fn is_child_of(
    child: &str,
    candidate_parent: &str,
    parent_of: &HashMap<String, String>,
) -> bool {
    parent_of.get(child).is_some_and(|p| p == candidate_parent)
}

pub(super) const fn status_to_hive(status: WorkerStatus) -> HiveOrbState {
    match status {
        WorkerStatus::Working => HiveOrbState::Working,
        WorkerStatus::Waiting | WorkerStatus::Blocked => HiveOrbState::Waiting,
        WorkerStatus::Done => HiveOrbState::Done,
        WorkerStatus::Failed => HiveOrbState::Failed,
        WorkerStatus::Stopped => HiveOrbState::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disambiguates_colliding_cell_monograms_and_enforces_orb_clearance(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let monos = cell_monograms(&[
            "dsp-lead".to_owned(),
            "synth-core".to_owned(),
            "seq-controls".to_owned(),
        ]);
        assert_eq!(monos, vec!["DL", "SY", "SE"]);

        for count in 1..=6 {
            for overflow in [false, true] {
                let slots = cell_orb_offsets(count, overflow);
                assert!(slots.iter().all(|&(_, oy)| oy >= -18.0));
                for (i, &a) in slots.iter().enumerate() {
                    for &b in &slots[i + 1..] {
                        let d = (a.0 - b.0).hypot(a.1 - b.1);
                        assert!(d >= 36.0, "count={count} overflow={overflow} d={d:.1}");
                    }
                }
            }
        }

        // Leaning upward toward (380, 50) clamps at cy - 20 and avoids 36px sibling collision.
        let mut base_positions = HashMap::new();
        base_positions.insert("target".to_owned(), (380.0, 50.0));
        let mentions: HashSet<String> = ["target".to_owned()].into_iter().collect();
        let (_, ny) = apply_handoff_shift(
            "ui-lead",
            (200.0, 100.0 - 16.0),
            (200.0, 100.0),
            (380.0, 204.0),
            76.0,
            6.0,
            Some(100.0 - 20.0),
            &[(200.0, 100.0 + 30.0)],
            true,
            false,
            Some("ui-lead"),
            &mentions,
            &base_positions,
            &HashMap::new(),
        );
        assert!(ny >= 80.0, "expected ny >= cy - 20 (80.0), got {ny:.1}");
        Ok(())
    }
}
