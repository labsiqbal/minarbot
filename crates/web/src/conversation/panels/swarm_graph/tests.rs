use super::*;
use crate::conversation::panels::swarm_api::SwarmRunSummary;

fn sample_detail(worker_count: usize) -> SwarmDetailResponse {
    let workers: Vec<SwarmWorker> = (1..=worker_count)
        .map(|i| SwarmWorker {
            name: format!("worker-{i}"),
            role: Some("Builder".into()),
            model: Some("sonnet".into()),
            state: if i == worker_count {
                "stopped".into()
            } else {
                "done".into()
            },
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
fn ignores_unknown_at_tokens_like_css_media_in_graph() -> Result<(), Box<dyn std::error::Error>> {
    let mut detail = sample_detail(2);
    detail.events[0].text =
        "@worker-1 Include @media (prefers-reduced-motion: reduce) and @keyframes pulse.".into();
    for mode in [GraphMode::Hive, GraphMode::Traffic, GraphMode::Hierarchy] {
        let scene = build_graph_scene(
            &detail,
            4,
            GraphOptions {
                mode,
                hide_idle: false,
                expand_broadcasts: false,
            },
        );
        assert!(!scene
            .nodes
            .iter()
            .any(|n| n.key == "media" || n.key == "keyframes"));
        assert!(!scene
            .edges
            .iter()
            .any(|e| e.to == "media" || e.to == "keyframes"));
    }
    Ok(())
}

#[test]
fn hierarchy_draws_parent_to_child_delegation_edges_and_fallback_when_hidden(
) -> Result<(), Box<dyn std::error::Error>> {
    let detail = SwarmDetailResponse {
        swarm: SwarmRunSummary {
            id: "sw-tier".into(),
            agent_name: "Kira".into(),
            state: "running".into(),
            worker_count: 4,
            ..SwarmRunSummary::default()
        },
        workers: vec![
            SwarmWorker {
                name: "ui-lead".into(),
                state: "stopped".into(),
                ..SwarmWorker::default()
            },
            SwarmWorker {
                name: "qa-lead".into(),
                state: "working".into(),
                ..SwarmWorker::default()
            },
            SwarmWorker {
                name: "theme-tokens".into(),
                spawned_by: "ui-lead".into(),
                depth: 2,
                state: "working".into(),
                ..SwarmWorker::default()
            },
            SwarmWorker {
                name: "dom-check".into(),
                state: "working".into(),
                ..SwarmWorker::default()
            },
        ],
        events: vec![
            SwarmEvent {
                seq: 1,
                sender: "qa-lead".into(),
                kind: "assign".into(),
                text: "@dom-check Audit DOM".into(),
                ..SwarmEvent::default()
            },
            SwarmEvent {
                seq: 2,
                sender: "ui-lead".into(),
                kind: "post".into(),
                text: "@qa-lead Ready for review".into(),
                ..SwarmEvent::default()
            },
            SwarmEvent {
                seq: 3,
                sender: "dom-check".into(),
                kind: "post".into(),
                text: "@theme-tokens Verified palette".into(),
                ..SwarmEvent::default()
            },
        ],
    };
    let scene = build_graph_scene(
        &detail,
        2,
        GraphOptions {
            mode: GraphMode::Hierarchy,
            hide_idle: false,
            expand_broadcasts: false,
        },
    );
    assert!(scene
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Hierarchy && e.from == "ui-lead" && e.to == "theme-tokens"));
    assert!(scene
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Hierarchy && e.from == "qa-lead" && e.to == "dom-check"));
    assert!(scene
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Direct && e.from == "ui-lead" && e.to == "qa-lead" && e.is_active));

    // When parent `ui-lead` is stopped and hidden at live head (step 3), `theme-tokens` falls back to `coordinator`.
    let hidden = build_graph_scene(
        &detail,
        3,
        GraphOptions {
            mode: GraphMode::Hierarchy,
            hide_idle: true,
            expand_broadcasts: false,
        },
    );
    assert!(!hidden.nodes.iter().any(|n| n.key == "ui-lead"));
    assert!(hidden
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Hierarchy && e.from == "coordinator" && e.to == "theme-tokens"));
    Ok(())
}
