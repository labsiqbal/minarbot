use std::collections::{HashMap, HashSet};

#[path = "swarm_hive_geom.rs"]
mod swarm_hive_geom;
#[path = "swarm_hive_svg.rs"]
mod swarm_hive_svg;

use super::swarm_api;
use super::swarm_api::{SwarmDetailResponse, SwarmEvent, SwarmWorker};
use super::swarm_data::avatar_initial;
use super::swarm_files;
use super::swarm_files::compact_line;
use super::swarm_graph;
use super::swarm_graph::{canonical_member_key, resolve_key};
use swarm_hive_geom::{
    apply_handoff_shift, balanced_honeycomb_angles, build_work_groups, cell_monograms,
    cell_orb_offsets, format_orb_tooltip, hive_event_tag, hive_stage_metrics, is_child_of,
    make_hex_cell, make_hive_flow_edge, status_to_hive,
};

pub(super) use swarm_hive_svg::render_hive_svg;

pub(super) const HIVE_WIDTH: f64 = 760.0;
pub(super) const HIVE_HEIGHT: f64 = 500.0;
pub(super) const HIVE_CENTER_X: f64 = 380.0;
pub(super) const HIVE_COORD_RADIUS: f64 = 98.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HiveOrbState {
    NotSpawnedYet,
    Working,
    Waiting,
    Done,
    Failed,
    Stopped,
}

impl HiveOrbState {
    pub(super) const fn css_class(self) -> &'static str {
        match self {
            Self::NotSpawnedYet => "is-unspawned",
            Self::Working => "is-working",
            Self::Waiting => "is-waiting",
            Self::Done => "is-done",
            Self::Failed => "is-failed",
            Self::Stopped => "is-stopped",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::NotSpawnedYet => "Not started",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HiveAgentOrb {
    pub key: String,
    pub label: String,
    pub short_label: String,
    pub monogram: String,
    pub is_lead: bool,
    pub x: f64,
    pub y: f64,
    pub r: f64,
    pub state: HiveOrbState,
    pub is_sender: bool,
    pub is_mentioned: bool,
    pub tooltip: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HiveCell {
    pub id: String,
    pub title: String,
    pub cx: f64,
    pub cy: f64,
    pub radius: f64,
    pub vertices: [(f64, f64); 6],
    pub polygon_points: String,
    pub closed_path_d: String,
    pub perimeter: f64,
    pub done_count: usize,
    pub total_count: usize,
    pub orbs: Vec<HiveAgentOrb>,
    pub overflow_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HiveFlowKind {
    MessageSent,
    WaitingOn,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HiveFlowEdge {
    pub from: String,
    pub to: String,
    pub kind: HiveFlowKind,
    pub x1: f64,
    pub y1: f64,
    pub cx: f64,
    pub cy: f64,
    pub x2: f64,
    pub y2: f64,
    pub path_d: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HiveScene {
    pub width: f64,
    pub height: f64,
    pub coord_name: String,
    pub coord_orb: HiveAgentOrb,
    pub center_cell: HiveCell,
    pub group_cells: Vec<HiveCell>,
    pub flows: Vec<HiveFlowEdge>,
    pub total_done: usize,
    pub total_workers: usize,
    pub current_event: Option<SwarmEvent>,
    pub step_index: usize,
    pub total_steps: usize,
    pub elapsed_ms: i64,
}

pub(super) fn build_hive_scene(
    detail: &SwarmDetailResponse,
    step_1based: usize,
    hide_idle: bool,
    expand_broadcasts: bool,
) -> HiveScene {
    let events = detail.sorted_events();
    let total_steps = events.len();
    let step_index = if total_steps == 0 {
        0
    } else {
        step_1based.clamp(1, total_steps)
    };
    let slice = &events[..step_index];
    let current_event = step_index
        .checked_sub(1)
        .and_then(|idx| events.get(idx))
        .cloned();
    let first_ts = events.first().map_or(0, |e| e.created_at);
    let current_ts = current_event.as_ref().map_or(first_ts, |e| e.created_at);
    let elapsed_ms = (current_ts - first_ts).max(0);

    let coord_name = detail.swarm.coordinator_label();
    let coord_key = "coordinator".to_owned();
    let coord_alias = coord_name.to_ascii_lowercase();

    let mut worker_order: Vec<String> = Vec::new();
    let mut worker_map: HashMap<String, &SwarmWorker> = HashMap::new();
    for worker in &detail.workers {
        let key = canonical_member_key(&worker.name);
        if key != coord_key && !worker_map.contains_key(&key) {
            worker_order.push(key.clone());
            worker_map.insert(key, worker);
        }
    }
    for ev in &events {
        let sender_key = resolve_key(&ev.sender, &coord_alias);
        if sender_key != coord_key
            && !worker_map.contains_key(&sender_key)
            && !worker_order.contains(&sender_key)
        {
            worker_order.push(sender_key);
        }
    }
    let known_participants: HashSet<String> = std::iter::once(coord_key.clone())
        .chain(worker_order.iter().cloned())
        .collect();

    let inferred_parents = detail.inferred_parent_map();
    let mut parent_of: HashMap<String, String> = HashMap::with_capacity(worker_order.len());
    for key in &worker_order {
        let raw_parent = worker_map
            .get(key)
            .and_then(|w| detail.peer_parent_for(w, &inferred_parents))
            .or_else(|| inferred_parents.get(key).cloned());
        let p_key = raw_parent
            .as_deref()
            .map(|p| resolve_key(p, &coord_alias))
            .filter(|p| p != key && p != &coord_key && known_participants.contains(p))
            .unwrap_or_else(|| coord_key.clone());
        parent_of.insert(key.clone(), p_key);
    }

    let groups = build_work_groups(&worker_order, &worker_map, &parent_of, &coord_key);

    // Compute exact per-step worker states over `events[..step_index]`.
    let mut orb_states: HashMap<String, HiveOrbState> = worker_order
        .iter()
        .map(|k| {
            let init = if total_steps == 0 {
                worker_map
                    .get(k)
                    .map_or(HiveOrbState::NotSpawnedYet, |w| status_to_hive(w.status_kind()))
            } else {
                HiveOrbState::NotSpawnedYet
            };
            (k.clone(), init)
        })
        .collect();
    let mut waiting_targets: HashMap<String, Vec<String>> = HashMap::new();

    for ev in slice {
        let sender = resolve_key(&ev.sender, &coord_alias);
        let (raw_mentions, _) = ev.effective_mentions();
        let mentions: Vec<String> = raw_mentions
            .iter()
            .map(|m| resolve_key(m, &coord_alias))
            .filter(|k| k != &sender && known_participants.contains(k))
            .collect();
        let tag = hive_event_tag(ev);

        if sender != coord_key && orb_states.contains_key(&sender) {
            match tag {
                Some("done") => {
                    waiting_targets.remove(&sender);
                    orb_states.insert(sender.clone(), HiveOrbState::Done);
                }
                Some("failed") => {
                    waiting_targets.remove(&sender);
                    orb_states.insert(sender.clone(), HiveOrbState::Failed);
                }
                Some("stopped") => {
                    waiting_targets.remove(&sender);
                    orb_states.insert(sender.clone(), HiveOrbState::Stopped);
                }
                Some("waiting") => {
                    let peers: Vec<String> = mentions
                        .iter()
                        .filter(|m| *m != &coord_key)
                        .cloned()
                        .collect();
                    if !peers.is_empty() {
                        waiting_targets.insert(sender.clone(), peers);
                    }
                    orb_states.insert(sender.clone(), HiveOrbState::Waiting);
                }
                _ => {
                    waiting_targets.remove(&sender);
                    orb_states.insert(sender.clone(), HiveOrbState::Working);
                }
            }
        }

        let is_assign = ev.kind.eq_ignore_ascii_case("assign")
            || ev.kind.eq_ignore_ascii_case("spawn")
            || ev.kind.eq_ignore_ascii_case("brief");
        let is_stall_ping = tag == Some("waiting");

        for target in &mentions {
            if target == &coord_key {
                continue;
            }
            let Some(&prev) = orb_states.get(target) else {
                continue;
            };
            let is_parent_sender = parent_of.get(target).is_some_and(|p| p == &sender);
            match prev {
                HiveOrbState::NotSpawnedYet
                    if is_assign || sender == coord_key || is_parent_sender =>
                {
                    orb_states.insert(target.clone(), HiveOrbState::Working);
                }
                HiveOrbState::Done | HiveOrbState::Waiting
                    if !is_stall_ping
                        && (tag != Some("done") || !is_child_of(&sender, target, &parent_of)) =>
                {
                    orb_states.insert(target.clone(), HiveOrbState::Working);
                }
                _ => {}
            }
        }
    }

    if total_steps > 0 && step_index == total_steps && !detail.swarm.is_running() {
        for key in &worker_order {
            if let Some(w) = worker_map.get(key) {
                if !w.state.trim().is_empty() {
                    orb_states.insert(key.clone(), status_to_hive(w.status_kind()));
                }
            }
        }
    }

    let mut children_by_lead: HashMap<String, Vec<String>> = HashMap::new();
    for (child, parent) in &parent_of {
        if parent != &coord_key {
            children_by_lead
                .entry(parent.clone())
                .or_default()
                .push(child.clone());
        }
    }
    for (lead, children) in &children_by_lead {
        let any_child_working = children
            .iter()
            .any(|c| orb_states.get(c) == Some(&HiveOrbState::Working));
        if any_child_working && orb_states.get(lead) == Some(&HiveOrbState::Working) {
            orb_states.insert(lead.clone(), HiveOrbState::Waiting);
        }
    }

    let (cur_sender, cur_mentions, cur_broadcast, cur_tag) = if let Some(ev) = &current_event {
        let sender = resolve_key(&ev.sender, &coord_alias);
        let (ms, bc) = ev.effective_mentions();
        let mset: HashSet<String> = ms
            .iter()
            .map(|m| resolve_key(m, &coord_alias))
            .filter(|k| k != &sender && known_participants.contains(k))
            .collect();
        (Some(sender), mset, bc, hive_event_tag(ev))
    } else {
        (None, HashSet::new(), false, None)
    };

    let total_workers = worker_order.len();
    let total_done = worker_order
        .iter()
        .filter(|k| orb_states.get(*k) == Some(&HiveOrbState::Done))
        .count();

    let angles = balanced_honeycomb_angles(groups.len());
    let (center_y, cell_radius, cell_dist) = hive_stage_metrics(angles);
    let stage_center = (HIVE_CENTER_X, center_y);

    let mut member_cell_center: HashMap<String, (f64, f64)> = HashMap::new();
    member_cell_center.insert(coord_key.clone(), stage_center);
    let mut cell_centers: Vec<(f64, f64)> = Vec::with_capacity(groups.len());
    for (idx, group) in groups.iter().enumerate() {
        let deg = angles.get(idx).copied().unwrap_or(-30.0);
        let rad = deg.to_radians();
        let cx = HIVE_CENTER_X + cell_dist * rad.cos();
        let cy = center_y + cell_dist * rad.sin();
        cell_centers.push((cx, cy));
        for m in &group.members {
            member_cell_center.insert(m.clone(), (cx, cy));
        }
    }

    let mut base_positions: HashMap<String, (f64, f64)> = HashMap::new();
    base_positions.insert(coord_key.clone(), (HIVE_CENTER_X, center_y - 19.0));

    let mut group_visible_members: Vec<(Vec<String>, usize)> = Vec::with_capacity(groups.len());
    for (idx, group) in groups.iter().enumerate() {
        let (cx, cy) = cell_centers[idx];
        let filtered: Vec<String> = group
            .members
            .iter()
            .filter(|key| {
                if !hide_idle {
                    return true;
                }
                let is_cur =
                    cur_sender.as_deref() == Some(key.as_str()) || cur_mentions.contains(*key);
                let st = orb_states
                    .get(*key)
                    .copied()
                    .unwrap_or(HiveOrbState::NotSpawnedYet);
                is_cur || !matches!(st, HiveOrbState::NotSpawnedYet | HiveOrbState::Stopped)
            })
            .cloned()
            .collect();
        let overflow = filtered.len().saturating_sub(6);
        let shown: Vec<String> = filtered.into_iter().take(6).collect();
        let slots = cell_orb_offsets(shown.len(), overflow > 0);
        for (i, key) in shown.iter().enumerate() {
            let (ox, oy) = slots[i];
            base_positions.insert(key.clone(), (cx + ox, cy + oy));
        }
        group_visible_members.push((shown, overflow));
    }

    let mut orb_lookup: HashMap<String, (f64, f64, f64)> = HashMap::new();
    let mut group_cells = Vec::with_capacity(groups.len());

    for (idx, group) in groups.iter().enumerate() {
        let (cx, cy) = cell_centers[idx];
        let cell_done = group
            .members
            .iter()
            .filter(|k| orb_states.get(*k) == Some(&HiveOrbState::Done))
            .count();
        let cell_total = group.members.len();
        let (ref shown, overflow_count) = group_visible_members[idx];
        let shown_labels: Vec<String> = shown
            .iter()
            .map(|k| worker_map.get(k).map_or_else(|| k.clone(), |w| w.name.clone()))
            .collect();
        let monograms = cell_monograms(&shown_labels);
        let mut cell_pts: Vec<(f64, f64)> = shown
            .iter()
            .map(|k| base_positions.get(k).copied().unwrap_or((cx, cy + 8.0)))
            .collect();

        let mut orbs = Vec::with_capacity(shown.len());
        for (slot_idx, key) in shown.iter().enumerate() {
            let (bx, by) = cell_pts[slot_idx];
            let siblings: Vec<(f64, f64)> = cell_pts
                .iter()
                .enumerate()
                .filter_map(|(j, &pt)| (j != slot_idx).then_some(pt))
                .collect();
            let is_sender = cur_sender.as_deref() == Some(key.as_str());
            let is_mentioned = cur_mentions.contains(key);
            let (x, y) = apply_handoff_shift(
                key,
                (bx, by),
                (cx, cy),
                stage_center,
                cell_radius - 22.0,
                6.0,
                Some(cy - 20.0),
                &siblings,
                is_sender,
                is_mentioned,
                cur_sender.as_deref(),
                &cur_mentions,
                &base_positions,
                &member_cell_center,
            );
            cell_pts[slot_idx] = (x, y);
            let worker = worker_map.get(key).copied();
            let label = shown_labels[slot_idx].clone();
            let short_label = compact_line(&label, 9);
            let monogram = monograms[slot_idx].clone();
            let state = orb_states
                .get(key)
                .copied()
                .unwrap_or(HiveOrbState::NotSpawnedYet);
            let is_lead = group.lead_key.as_deref() == Some(key.as_str());
            let tooltip = format_orb_tooltip(&label, worker, state, &parent_of, &coord_key);
            let r = 12.5;
            orb_lookup.insert(key.clone(), (x, y, r));
            orbs.push(HiveAgentOrb {
                key: key.clone(),
                label,
                short_label,
                monogram,
                is_lead,
                x,
                y,
                r,
                state,
                is_sender,
                is_mentioned,
                tooltip,
            });
        }

        group_cells.push(make_hex_cell(
            group.id.clone(),
            group.title.clone(),
            cx,
            cy,
            cell_radius,
            cell_done,
            cell_total,
            orbs,
            overflow_count,
        ));
    }

    let coord_is_sender = cur_sender.as_deref() == Some(coord_key.as_str());
    let coord_is_mentioned = cur_mentions.contains(&coord_key);
    let (coord_x, coord_y) = apply_handoff_shift(
        &coord_key,
        (HIVE_CENTER_X, center_y - 19.0),
        stage_center,
        stage_center,
        46.0,
        5.0,
        None,
        &[],
        coord_is_sender,
        coord_is_mentioned,
        cur_sender.as_deref(),
        &cur_mentions,
        &base_positions,
        &member_cell_center,
    );
    let coord_state =
        if total_workers > 0 && total_done == total_workers && !detail.swarm.is_running() {
            HiveOrbState::Done
        } else if cur_tag == Some("waiting") {
            HiveOrbState::Waiting
        } else {
            HiveOrbState::Working
        };
    let coord_r = 18.0;
    orb_lookup.insert(coord_key.clone(), (coord_x, coord_y, coord_r));
    let coord_orb = HiveAgentOrb {
        key: coord_key.clone(),
        label: coord_name.clone(),
        short_label: compact_line(&coord_name, 14),
        monogram: avatar_initial(&coord_name),
        is_lead: true,
        x: coord_x,
        y: coord_y,
        r: coord_r,
        state: coord_state,
        is_sender: coord_is_sender,
        is_mentioned: coord_is_mentioned,
        tooltip: format!("{coord_name} (Coordinator) · {total_done} of {total_workers} done"),
    };

    let center_cell = make_hex_cell(
        "coordinator".into(),
        coord_name.clone(),
        HIVE_CENTER_X,
        center_y,
        cell_radius,
        total_done,
        total_workers,
        Vec::new(),
        0,
    );

    let mut flows = Vec::new();
    let mut active_pairs: HashSet<(String, String)> = HashSet::new();

    if let Some(sender) = &cur_sender {
        let src_pt = orb_lookup
            .get(sender)
            .copied()
            .or_else(|| member_cell_center.get(sender).map(|&(cx, cy)| (cx, cy, 10.0)));
        if let Some((sx, sy, sr)) = src_pt {
            let mut targets: Vec<String> = cur_mentions.iter().cloned().collect();
            targets.sort();
            for target in &targets {
                let (tx, ty, tr) = orb_lookup
                    .get(target)
                    .copied()
                    .or_else(|| member_cell_center.get(target).map(|&(cx, cy)| (cx, cy, 12.0)))
                    .unwrap_or((HIVE_CENTER_X, center_y, 14.0));
                flows.push(make_hive_flow_edge(
                    sender,
                    target,
                    HiveFlowKind::MessageSent,
                    (sx, sy, sr),
                    (tx, ty, tr),
                ));
                active_pairs.insert((sender.clone(), target.clone()));
                active_pairs.insert((target.clone(), sender.clone()));
            }

            if cur_broadcast && expand_broadcasts {
                if sender == &coord_key {
                    for cell in &group_cells {
                        flows.push(make_hive_flow_edge(
                            sender,
                            &cell.id,
                            HiveFlowKind::MessageSent,
                            (sx, sy, sr),
                            (cell.cx, cell.cy, 10.0),
                        ));
                    }
                } else {
                    flows.push(make_hive_flow_edge(
                        sender,
                        &coord_key,
                        HiveFlowKind::MessageSent,
                        (sx, sy, sr),
                        (coord_x, coord_y, coord_r),
                    ));
                    active_pairs.insert((sender.clone(), coord_key.clone()));
                    active_pairs.insert((coord_key.clone(), sender.clone()));
                }
            }
        }
    }

    let mut waiting_edges: Vec<(String, String)> = Vec::new();
    let mut seen_waiting: HashSet<(String, String)> = HashSet::new();

    for (lead, children) in &children_by_lead {
        let lead_state = orb_states
            .get(lead)
            .copied()
            .unwrap_or(HiveOrbState::NotSpawnedYet);
        if matches!(lead_state, HiveOrbState::Waiting | HiveOrbState::Working) {
            let mut sorted_children = children.clone();
            sorted_children.sort();
            for child in sorted_children {
                if orb_states.get(&child) == Some(&HiveOrbState::Working)
                    && !active_pairs.contains(&(lead.clone(), child.clone()))
                    && seen_waiting.insert((lead.clone(), child.clone()))
                {
                    waiting_edges.push((lead.clone(), child));
                }
            }
        }
    }

    for (waiter, targets) in &waiting_targets {
        if orb_states.get(waiter) == Some(&HiveOrbState::Waiting) {
            for target in targets {
                if orb_states.get(target) == Some(&HiveOrbState::Working)
                    && !active_pairs.contains(&(waiter.clone(), target.clone()))
                    && seen_waiting.insert((waiter.clone(), target.clone()))
                {
                    waiting_edges.push((waiter.clone(), target.clone()));
                }
            }
        }
    }

    if cur_tag == Some("waiting") {
        for key in &worker_order {
            let is_top_tier = parent_of.get(key).is_none_or(|p| p == &coord_key);
            if is_top_tier
                && orb_states.get(key) == Some(&HiveOrbState::Working)
                && !active_pairs.contains(&(coord_key.clone(), key.clone()))
                && seen_waiting.insert((coord_key.clone(), key.clone()))
            {
                waiting_edges.push((coord_key.clone(), key.clone()));
            }
        }
    }

    waiting_edges.sort();
    for (from, to) in waiting_edges {
        if let (Some(&src), Some(&dst)) = (orb_lookup.get(&from), orb_lookup.get(&to)) {
            flows.push(make_hive_flow_edge(
                &from,
                &to,
                HiveFlowKind::WaitingOn,
                src,
                dst,
            ));
        }
    }

    HiveScene {
        width: HIVE_WIDTH,
        height: HIVE_HEIGHT,
        coord_name,
        coord_orb,
        center_cell,
        group_cells,
        flows,
        total_done,
        total_workers,
        current_event,
        step_index,
        total_steps,
        elapsed_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::panels::swarm_api::SwarmRunSummary;

    fn multi_tier_showcase_detail() -> SwarmDetailResponse {
        let mk_worker = |name: &str, role: &str, spawned_by: &str, depth: u32| SwarmWorker {
            name: name.into(),
            role: Some(role.into()),
            spawned_by: spawned_by.into(),
            depth,
            state: "done".into(),
            ..SwarmWorker::default()
        };
        let workers = vec![
            mk_worker("ui-lead", "UI Architecture", "coordinator", 1),
            mk_worker("dsp-lead", "DSP Audio Engine", "coordinator", 1),
            mk_worker("qa-lead", "QA Verification", "coordinator", 1),
            mk_worker("theme-tokens", "Tokens", "ui-lead", 2),
            mk_worker("layout-shell", "Layout", "ui-lead", 2),
            mk_worker("markup-page", "Markup", "ui-lead", 2),
            mk_worker("synth-core", "Synth", "dsp-lead", 2),
            mk_worker("seq-controls", "Sequencer", "dsp-lead", 2),
            mk_worker("dom-checker", "DOM Audit", "qa-lead", 2),
            mk_worker("a11y-auditor", "A11y Audit", "qa-lead", 2),
        ];
        let mk_ev = |seq: u64, sender: &str, kind: &str, text: &str| SwarmEvent {
            seq,
            sender: sender.into(),
            kind: kind.into(),
            text: text.into(),
            created_at: 1_700_000_000_000 + (seq as i64) * 2_000,
            ..SwarmEvent::default()
        };
        let events = vec![
            mk_ev(1, "coordinator", "assign", "@ui-lead @dsp-lead @qa-lead Kick off"),
            mk_ev(2, "ui-lead", "assign", "@theme-tokens @layout-shell @markup-page Build UI"),
            mk_ev(3, "dsp-lead", "assign", "@synth-core @seq-controls Build synth"),
            mk_ev(4, "qa-lead", "assign", "@dom-checker @a11y-auditor Stand by and audit"),
            mk_ev(5, "theme-tokens", "post", "@ui-lead [done] Wrote tokens.css"),
            mk_ev(6, "layout-shell", "post", "@ui-lead [done] Wrote layout.css"),
            mk_ev(7, "markup-page", "post", "@ui-lead [done] Wrote index.html"),
            mk_ev(8, "ui-lead", "post", "@qa-lead [done] UI ready"),
            mk_ev(9, "synth-core", "post", "@dsp-lead [done] Wrote synth.js"),
            mk_ev(10, "seq-controls", "post", "@dsp-lead [done] Wrote sequencer.js"),
            mk_ev(11, "dsp-lead", "post", "@qa-lead [done] Audio engine ready"),
            mk_ev(12, "dom-checker", "post", "@qa-lead [done] DOM verified"),
            mk_ev(13, "a11y-auditor", "post", "@qa-lead [done] Contrast verified"),
            mk_ev(14, "qa-lead", "post", "@coordinator [done] All 10 deliverables verified"),
        ];
        SwarmDetailResponse {
            swarm: SwarmRunSummary {
                id: "sw-hive".into(),
                agent_name: "Kira".into(),
                state: "done".into(),
                worker_count: 10,
                event_count: events.len(),
                ..SwarmRunSummary::default()
            },
            workers,
            events,
        }
    }

    #[test]
    fn groups_three_tier1_leads_and_seven_tier2_children_into_honeycomb_cells(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let detail = multi_tier_showcase_detail();
        let step1 = build_hive_scene(&detail, 1, false, false);
        assert_eq!(step1.center_cell.id, "coordinator");
        assert_eq!(step1.center_cell.radius, HIVE_COORD_RADIUS);
        assert_eq!(step1.group_cells.len(), 3);
        assert_eq!(step1.group_cells[0].title, "UI Architecture");
        assert_eq!(step1.group_cells[0].total_count, 4);
        assert_eq!(step1.group_cells[1].title, "DSP Audio Engine");
        assert_eq!(step1.group_cells[1].total_count, 3);
        assert_eq!(step1.group_cells[2].title, "QA Verification");
        assert_eq!(step1.group_cells[2].total_count, 3);
        assert_eq!(step1.total_done, 0);
        assert_eq!(step1.total_workers, 10);

        for cell in std::iter::once(&step1.center_cell).chain(step1.group_cells.iter()) {
            for &(vx, vy) in &cell.vertices {
                assert!(
                    (0.0..=HIVE_WIDTH).contains(&vx) && (0.0..=HIVE_HEIGHT).contains(&vy),
                    "Hex vertex ({vx:.1}, {vy:.1}) out of bounds in {}",
                    cell.id
                );
            }
        }
        Ok(())
    }

    #[test]
    fn tracks_per_step_done_counts_message_sent_arcs_and_waiting_on_edges(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let detail = multi_tier_showcase_detail();

        let step3 = build_hive_scene(&detail, 3, false, false);
        assert_eq!(step3.total_done, 0);
        assert!(step3.flows.iter().any(|f| {
            f.kind == HiveFlowKind::MessageSent
                && f.from == "dsp-lead"
                && f.to == "synth-core"
                && f.x1 > 0.0
                && f.y1 > 0.0
                && f.cx > 0.0
                && f.cy > 0.0
                && f.x2 > 0.0
                && f.y2 > 0.0
        }));
        assert!(step3.flows.iter().any(|f| {
            f.kind == HiveFlowKind::MessageSent && f.from == "dsp-lead" && f.to == "seq-controls"
        }));
        assert!(step3.flows.iter().any(|f| {
            f.kind == HiveFlowKind::WaitingOn && f.from == "ui-lead" && f.to == "theme-tokens"
        }));
        assert!(!step3.flows.iter().any(|f| {
            f.kind == HiveFlowKind::WaitingOn && f.from == "dsp-lead" && f.to == "synth-core"
        }));

        let step8 = build_hive_scene(&detail, 8, false, false);
        assert_eq!(step8.total_done, 4);
        assert_eq!(step8.group_cells[0].done_count, 4);
        assert!(step8.flows.iter().any(|f| {
            f.kind == HiveFlowKind::MessageSent && f.from == "ui-lead" && f.to == "qa-lead"
        }));

        let step14 = build_hive_scene(&detail, 14, false, false);
        assert_eq!(step14.total_done, 10);
        assert_eq!(step14.center_cell.done_count, 10);
        assert!(!step14
            .flows
            .iter()
            .any(|f| f.kind == HiveFlowKind::WaitingOn));
        Ok(())
    }
}
