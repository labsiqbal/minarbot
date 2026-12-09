use std::collections::{HashMap, HashSet};

use super::swarm_api::{SwarmDetailResponse, SwarmEvent, SwarmWorker, WorkerStatus};
use super::swarm_graph_layout::{compute_layout, make_edge};

pub(super) const GRAPH_BASE_WIDTH: f64 = 720.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GraphMode {
    Hierarchy,
    Traffic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PacingMode {
    Even,
    RealTiming,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GraphOptions {
    pub mode: GraphMode,
    pub hide_idle: bool,
    pub expand_broadcasts: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeStepState {
    Working,
    Waiting,
    Done,
    Failed,
    Stopped,
    Idle,
}

impl NodeStepState {
    pub(super) const fn css_class(self) -> &'static str {
        match self {
            Self::Working => "is-working",
            Self::Waiting => "is-waiting",
            Self::Done => "is-done",
            Self::Failed => "is-failed",
            Self::Stopped => "is-stopped",
            Self::Idle => "is-idle",
        }
    }

    pub(super) const fn is_inactive_pill(self) -> bool {
        matches!(self, Self::Stopped | Self::Idle)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphNode {
    pub id: String,
    pub key: String,
    pub label: String,
    pub sublabel: String,
    pub is_coordinator: bool,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub state: NodeStepState,
    pub is_sender: bool,
    pub is_mentioned: bool,
    pub status_post_ring: bool,
    pub broadcast_count: usize,
    pub tooltip: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EdgeKind {
    Direct,
    Broadcast,
    Hierarchy,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphEdge {
    pub from: String,
    pub to: String,
    pub count: usize,
    pub kind: EdgeKind,
    pub is_active: bool,
    pub stroke_width: f64,
    pub x1: f64,
    pub y1: f64,
    pub cx: f64,
    pub cy: f64,
    pub x2: f64,
    pub y2: f64,
    pub path_d: String,
    pub label_x: f64,
    pub label_y: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphScene {
    pub width: f64,
    pub height: f64,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub current_event: Option<SwarmEvent>,
    pub step_index: usize,
    pub total_steps: usize,
    pub elapsed_ms: i64,
}

pub(super) fn canonical_member_key(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('@');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("coordinator") {
        "coordinator".to_owned()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

pub(super) fn step_delay_ms(
    events: &[SwarmEvent],
    current_idx_1based: usize,
    pacing: PacingMode,
    speed: f64,
) -> u64 {
    let speed = speed.clamp(0.25, 8.0);
    let base_ms = match pacing {
        PacingMode::Even => 1100.0,
        PacingMode::RealTiming => {
            if current_idx_1based == 0 || current_idx_1based >= events.len() {
                1100.0
            } else {
                let cur = events[current_idx_1based - 1].created_at;
                let next = events[current_idx_1based].created_at;
                let delta = (next - cur).max(0) as f64;
                if delta <= 0.0 {
                    900.0
                } else {
                    // Compress long waits logarithmically so replay stays lively.
                    (350.0 + (delta * 0.22)).clamp(350.0, 3200.0)
                }
            }
        }
    };
    ((base_ms / speed).round() as u64).clamp(180, 5000)
}

pub(super) fn build_graph_scene(
    detail: &SwarmDetailResponse,
    step_1based: usize,
    options: GraphOptions,
) -> GraphScene {
    let events = detail.sorted_events();
    let total_steps = events.len();
    let step_index = if total_steps == 0 {
        0
    } else {
        step_1based.clamp(1, total_steps)
    };
    let slice = &events[..step_index];
    let current_event = step_index.checked_sub(1).and_then(|idx| events.get(idx)).cloned();
    let first_ts = events.first().map_or(0, |e| e.created_at);
    let current_ts = current_event.as_ref().map_or(first_ts, |e| e.created_at);
    let elapsed_ms = (current_ts - first_ts).max(0);

    let coord_label = detail.swarm.coordinator_label();
    let coord_key = "coordinator".to_owned();
    let coord_alias = coord_label.to_ascii_lowercase();

    let mut worker_order: Vec<String> = Vec::new();
    let mut worker_map: HashMap<String, &SwarmWorker> = HashMap::new();
    for worker in &detail.workers {
        let key = canonical_member_key(&worker.name);
        if key != coord_key && !worker_map.contains_key(&key) {
            worker_order.push(key.clone());
            worker_map.insert(key, worker);
        }
    }
    // Include actual event senders even if not yet listed in workers,
    // but never invent phantom nodes from unknown @tokens (e.g. CSS `@media`) in freeform text.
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

    // Compute per-node activity, cumulative mentions, and broadcasts up to `step_index`.
    let mut active_set: HashSet<String> = HashSet::new();
    let mut seen_activity: HashSet<String> = HashSet::new();
    let mut node_step_state: HashMap<String, NodeStepState> = HashMap::new();
    let mut direct_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut broadcast_counts: HashMap<String, usize> = HashMap::new();
    let mut broadcast_edges: HashMap<(String, String), usize> = HashMap::new();

    seen_activity.insert(coord_key.clone());
    node_step_state.insert(
        coord_key.clone(),
        if detail.swarm.is_running() || step_index < total_steps {
            NodeStepState::Working
        } else {
            NodeStepState::Done
        },
    );

    for ev in slice {
        let sender = resolve_key(&ev.sender, &coord_alias);
        seen_activity.insert(sender.clone());
        let (mentions, is_broadcast) = ev.effective_mentions();
        let tag = ev.status_tag().map(|(label, _)| label);

        if sender != coord_key {
            match tag {
                Some("done") => {
                    active_set.remove(&sender);
                    node_step_state.insert(sender.clone(), NodeStepState::Done);
                }
                Some("failed") => {
                    active_set.remove(&sender);
                    node_step_state.insert(sender.clone(), NodeStepState::Failed);
                }
                Some("stopped") => {
                    active_set.remove(&sender);
                    node_step_state.insert(sender.clone(), NodeStepState::Stopped);
                }
                _ => {
                    active_set.insert(sender.clone());
                    node_step_state.insert(sender.clone(), NodeStepState::Working);
                }
            }
        }

        for target_raw in &mentions {
            let target = resolve_key(target_raw, &coord_alias);
            if target == sender || !known_participants.contains(&target) {
                continue;
            }
            seen_activity.insert(target.clone());
            *direct_counts.entry((sender.clone(), target.clone())).or_insert(0) += 1;
            if target != coord_key
                && (ev.kind.eq_ignore_ascii_case("spawn")
                    || ev.kind.eq_ignore_ascii_case("assign")
                    || sender == coord_key)
            {
                active_set.insert(target.clone());
                node_step_state.entry(target).or_insert(NodeStepState::Working);
            }
        }

        if is_broadcast {
            *broadcast_counts.entry(sender.clone()).or_insert(0) += 1;
            for peer in std::iter::once(&coord_key).chain(worker_order.iter()) {
                if peer != &sender {
                    *broadcast_edges.entry((sender.clone(), peer.clone())).or_insert(0) += 1;
                }
            }
        }
    }

    // At the live head (last step), align worker states with authoritative worker.state.
    let at_head = total_steps == 0 || step_index == total_steps;
    for key in &worker_order {
        if at_head {
            if let Some(worker) = worker_map.get(key) {
                let st = match worker.status_kind() {
                    WorkerStatus::Working => NodeStepState::Working,
                    WorkerStatus::Waiting => NodeStepState::Waiting,
                    WorkerStatus::Done => NodeStepState::Done,
                    WorkerStatus::Failed => NodeStepState::Failed,
                    WorkerStatus::Stopped => NodeStepState::Stopped,
                };
                node_step_state.insert(key.clone(), st);
                if st == WorkerStatus::Working.into() {
                    seen_activity.insert(key.clone());
                }
            }
        }
        node_step_state.entry(key.clone()).or_insert(NodeStepState::Idle);
    }

    let (cur_sender, cur_mentions, cur_broadcast) = if let Some(ev) = &current_event {
        let sender = resolve_key(&ev.sender, &coord_alias);
        let (ms, bc) = ev.effective_mentions();
        let mset: HashSet<String> = ms
            .iter()
            .map(|m| resolve_key(m, &coord_alias))
            .filter(|k| k != &sender && known_participants.contains(k))
            .collect();
        (Some(sender), mset, bc)
    } else {
        (None, HashSet::new(), false)
    };
    let cur_is_status_post =
        cur_sender.is_some() && cur_mentions.is_empty() && !cur_broadcast;

    // Filter visible workers when `hide_idle` is enabled.
    let visible_workers: Vec<String> = worker_order
        .iter()
        .filter(|key| {
            if !options.hide_idle {
                return true;
            }
            let st = node_step_state.get(*key).copied().unwrap_or(NodeStepState::Idle);
            let is_cur = cur_sender.as_deref() == Some(key.as_str()) || cur_mentions.contains(*key);
            is_cur
                || (seen_activity.contains(*key)
                    && !matches!(st, NodeStepState::Stopped | NodeStepState::Idle))
        })
        .cloned()
        .collect();

    let (width, height, positions) = compute_layout(&coord_key, &visible_workers, options.mode);

    let mut nodes = Vec::with_capacity(1 + visible_workers.len());
    if let Some(&(x, y, w, h)) = positions.get(&coord_key) {
        let state = node_step_state
            .get(&coord_key)
            .copied()
            .unwrap_or(NodeStepState::Working);
        let is_sender = cur_sender.as_deref() == Some(coord_key.as_str());
        let is_mentioned = cur_mentions.contains(&coord_key);
        nodes.push(GraphNode {
            id: coord_key.clone(),
            key: coord_key.clone(),
            label: coord_label.clone(),
            sublabel: "coordinator".into(),
            is_coordinator: true,
            x,
            y,
            w,
            h,
            state,
            is_sender,
            is_mentioned,
            status_post_ring: is_sender && cur_is_status_post,
            broadcast_count: broadcast_counts.get(&coord_key).copied().unwrap_or(0),
            tooltip: format!("{coord_label} (Coordinator)"),
        });
    }

    for key in &visible_workers {
        let Some(&(x, y, w, h)) = positions.get(key) else {
            continue;
        };
        let worker = worker_map.get(key).copied();
        let label = worker.map_or_else(|| key.clone(), |w| w.name.clone());
        let sublabel = worker
            .and_then(|w| {
                w.model
                    .as_deref()
                    .or(w.role.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "subagent".into());
        let state = node_step_state
            .get(key)
            .copied()
            .unwrap_or(NodeStepState::Idle);
        let is_sender = cur_sender.as_deref() == Some(key.as_str());
        let is_mentioned = cur_mentions.contains(key);
        let tooltip = match worker {
            Some(w) => {
                let extra = w
                    .harness_summary()
                    .or_else(|| w.role.clone())
                    .unwrap_or_else(|| w.state.clone());
                format!("{} · {} ({})", w.name, extra, w.status_kind().label())
            }
            None => label.clone(),
        };
        nodes.push(GraphNode {
            id: label.clone(),
            key: key.clone(),
            label,
            sublabel,
            is_coordinator: false,
            x,
            y,
            w,
            h,
            state,
            is_sender,
            is_mentioned,
            status_post_ring: is_sender && cur_is_status_post,
            broadcast_count: broadcast_counts.get(key).copied().unwrap_or(0),
            tooltip,
        });
    }

    let node_pos: HashMap<&str, &GraphNode> = nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let mut edges = Vec::new();

    match options.mode {
        GraphMode::Hierarchy => {
            for key in &visible_workers {
                let is_active = (cur_sender.as_deref() == Some(coord_key.as_str())
                    && (cur_mentions.contains(key) || cur_broadcast))
                    || (cur_sender.as_deref() == Some(key.as_str())
                        && cur_mentions.contains(&coord_key));
                if let (Some(src), Some(dst)) = (node_pos.get(coord_key.as_str()), node_pos.get(key.as_str())) {
                    edges.push(make_edge(
                        src,
                        dst,
                        1,
                        EdgeKind::Hierarchy,
                        is_active,
                        0.0,
                    ));
                }
            }
            // If current event is peer-to-peer or broadcast in Hierarchy mode, overlay it cleanly.
            if let Some(sender) = &cur_sender {
                for target in &cur_mentions {
                    if sender != &coord_key && target != &coord_key {
                        if let (Some(src), Some(dst)) = (node_pos.get(sender.as_str()), node_pos.get(target.as_str())) {
                            let count = direct_counts
                                .get(&(sender.clone(), target.clone()))
                                .copied()
                                .unwrap_or(1);
                            edges.push(make_edge(src, dst, count, EdgeKind::Direct, true, 18.0));
                        }
                    }
                }
                if options.expand_broadcasts && cur_broadcast {
                    for peer in &visible_workers {
                        if peer != sender {
                            if let (Some(src), Some(dst)) = (node_pos.get(sender.as_str()), node_pos.get(peer.as_str())) {
                                edges.push(make_edge(src, dst, 1, EdgeKind::Broadcast, true, 14.0));
                            }
                        }
                    }
                }
            }
        }
        GraphMode::Traffic => {
            let mut sorted_direct: Vec<((String, String), usize)> = direct_counts.into_iter().collect();
            sorted_direct.sort_by(|a, b| a.0.cmp(&b.0));
            let pair_set: HashSet<(String, String)> =
                sorted_direct.iter().map(|(pair, _)| pair.clone()).collect();

            for ((from, to), count) in sorted_direct {
                let (Some(src), Some(dst)) = (node_pos.get(from.as_str()), node_pos.get(to.as_str())) else {
                    continue;
                };
                let is_bidir = pair_set.contains(&(to.clone(), from.clone()));
                let curve = if is_bidir { 26.0 } else { 12.0 };
                let is_active =
                    cur_sender.as_deref() == Some(from.as_str()) && cur_mentions.contains(&to);
                edges.push(make_edge(src, dst, count, EdgeKind::Direct, is_active, curve));
            }

            if options.expand_broadcasts {
                let mut sorted_bc: Vec<((String, String), usize)> =
                    broadcast_edges.into_iter().collect();
                sorted_bc.sort_by(|a, b| a.0.cmp(&b.0));
                for ((from, to), count) in sorted_bc {
                    let (Some(src), Some(dst)) = (node_pos.get(from.as_str()), node_pos.get(to.as_str())) else {
                        continue;
                    };
                    let is_active = cur_broadcast && cur_sender.as_deref() == Some(from.as_str());
                    edges.push(make_edge(
                        src,
                        dst,
                        count,
                        EdgeKind::Broadcast,
                        is_active,
                        -18.0,
                    ));
                }
            }
        }
    }

    GraphScene {
        width,
        height,
        nodes,
        edges,
        current_event,
        step_index,
        total_steps,
        elapsed_ms,
    }
}

impl From<WorkerStatus> for NodeStepState {
    fn from(value: WorkerStatus) -> Self {
        match value {
            WorkerStatus::Working => Self::Working,
            WorkerStatus::Waiting => Self::Waiting,
            WorkerStatus::Done => Self::Done,
            WorkerStatus::Failed => Self::Failed,
            WorkerStatus::Stopped => Self::Stopped,
        }
    }
}

fn resolve_key(raw: &str, coord_alias: &str) -> String {
    let key = canonical_member_key(raw);
    if !coord_alias.is_empty() && key == coord_alias {
        "coordinator".to_owned()
    } else {
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::panels::swarm_api::SwarmRunSummary;

    fn sample_detail(worker_count: usize) -> SwarmDetailResponse {
        let workers: Vec<SwarmWorker> = (1..=worker_count)
            .map(|i| SwarmWorker {
                name: format!("worker-{i}"),
                role: Some("Builder".into()),
                model: Some("sonnet".into()),
                state: if i == worker_count { "stopped".into() } else { "done".into() },
                ..SwarmWorker::default()
            })
            .collect();
        let events = vec![
            SwarmEvent {
                seq: 1,
                sender: "coordinator".into(),
                kind: "broadcast".into(),
                text: "@all Start parallel build".into(),
                broadcast: true,
                created_at: 1_700_000_000_000,
                ..SwarmEvent::default()
            },
            SwarmEvent {
                seq: 2,
                sender: "coordinator".into(),
                kind: "spawn".into(),
                text: "@worker-1 Build tokens.css".into(),
                mentions: vec!["worker-1".into()],
                created_at: 1_700_000_005_000,
                ..SwarmEvent::default()
            },
            SwarmEvent {
                seq: 3,
                sender: "worker-1".into(),
                kind: "post".into(),
                text: "Checking progress without mentions".into(),
                created_at: 1_700_000_012_000,
                ..SwarmEvent::default()
            },
            SwarmEvent {
                seq: 4,
                sender: "coordinator".into(),
                kind: "post".into(),
                text: "@worker-1 Please also check dark mode".into(),
                mentions: vec!["worker-1".into()],
                created_at: 1_700_000_020_000,
                ..SwarmEvent::default()
            },
        ];
        SwarmDetailResponse {
            swarm: SwarmRunSummary {
                id: "sw-test".into(),
                agent_name: "Kira".into(),
                state: "done".into(),
                worker_count,
                event_count: events.len(),
                ..SwarmRunSummary::default()
            },
            workers,
            events,
        }
    }

    #[test]
    fn traffic_mode_computes_weighted_edges_broadcasts_and_status_ring(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let detail = sample_detail(3);
        let scene_step3 = build_graph_scene(
            &detail,
            3,
            GraphOptions {
                mode: GraphMode::Traffic,
                hide_idle: false,
                expand_broadcasts: false,
            },
        );
        let w1 = scene_step3
            .nodes
            .iter()
            .find(|n| n.key == "worker-1")
            .ok_or("worker-1 node")?;
        assert!(w1.status_post_ring);
        let coord = scene_step3
            .nodes
            .iter()
            .find(|n| n.is_coordinator)
            .ok_or("coordinator node")?;
        assert_eq!(coord.broadcast_count, 1);

        let scene_step4 = build_graph_scene(
            &detail,
            4,
            GraphOptions {
                mode: GraphMode::Traffic,
                hide_idle: true,
                expand_broadcasts: true,
            },
        );
        let direct = scene_step4
            .edges
            .iter()
            .find(|e| e.kind == EdgeKind::Direct && e.from == "coordinator" && e.to == "worker-1")
            .ok_or("direct edge")?;
        assert_eq!(direct.count, 2);
        assert!(direct.stroke_width > 1.5);
        assert!(direct.is_active);
        assert!(scene_step4
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Broadcast));
        // Stopped/idle worker-3 should be hidden when hide_idle=true.
        assert!(!scene_step4.nodes.iter().any(|n| n.key == "worker-3"));
        Ok(())
    }

    #[test]
    fn hierarchy_layout_scales_cleanly_to_twenty_workers() -> Result<(), Box<dyn std::error::Error>> {
        let detail = sample_detail(20);
        let scene = build_graph_scene(
            &detail,
            4,
            GraphOptions {
                mode: GraphMode::Hierarchy,
                hide_idle: false,
                expand_broadcasts: false,
            },
        );
        assert_eq!(scene.nodes.len(), 21);
        assert_eq!(scene.edges.len(), 20);
        // Verify no two nodes overlap.
        for (i, a) in scene.nodes.iter().enumerate() {
            for b in &scene.nodes[i + 1..] {
                let dx = (a.x - b.x).abs();
                let dy = (a.y - b.y).abs();
                let overlap = dx < (a.w + b.w) * 0.45 && dy < (a.h + b.h) * 0.45;
                assert!(!overlap, "Nodes {} and {} overlapped", a.id, b.id);
            }
        }
        Ok(())
    }

    #[test]
    fn ignores_unknown_at_tokens_like_css_media_in_graph() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut detail = sample_detail(2);
        detail.events[0].text =
            "@worker-1 Include @media (prefers-reduced-motion: reduce) and @keyframes pulse.".into();
        for mode in [GraphMode::Traffic, GraphMode::Hierarchy] {
            let scene = build_graph_scene(
                &detail,
                4,
                GraphOptions {
                    mode,
                    hide_idle: false,
                    expand_broadcasts: false,
                },
            );
            assert!(!scene.nodes.iter().any(|n| n.key == "media" || n.key == "keyframes"));
            assert!(!scene
                .edges
                .iter()
                .any(|e| e.to == "media" || e.to == "keyframes"));
        }
        Ok(())
    }
}
