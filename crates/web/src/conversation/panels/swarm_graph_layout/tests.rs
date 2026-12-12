use std::collections::HashMap;

use super::{clip_to_capsule, compute_layout, LayoutContext, LayoutMap, NodeBox};
use crate::conversation::panels::swarm_graph::{GraphMode, GraphNode, NodeStepState};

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

fn assert_collision_free(
    width: f64,
    height: f64,
    pos: &LayoutMap,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let items: Vec<(&String, &NodeBox)> = pos.iter().collect();
    for (name, &(x, y, w, h)) in &items {
        assert!(
            x - w * 0.5 >= 0.0 && x + w * 0.5 <= width + 0.5,
            "{label}: node {name} horizontally out of bounds ({x} +/- {}, width={width})",
            w * 0.5
        );
        assert!(
            y - h * 0.5 >= 0.0 && y + h * 0.5 <= height + 0.5,
            "{label}: node {name} vertically out of bounds ({y} +/- {}, height={height})",
            h * 0.5
        );
    }
    for (i, (na, &(x1, y1, w1, h1))) in items.iter().enumerate() {
        for (nb, &(x2, y2, w2, h2)) in &items[i + 1..] {
            let dy = (y1 - y2).abs();
            let dx = (x1 - x2).abs();
            if dy < (h1 + h2) * 0.5 + 12.0 {
                let min_dx = (w1 + w2) * 0.5 + 10.0;
                assert!(
                    dx >= min_dx,
                    "{label}: overlap between {na} ({x1:.1},{y1:.1},{w1}x{h1}) and {nb} ({x2:.1},{y2:.1},{w2}x{h2}): dx={dx:.1} < {min_dx:.1}, dy={dy:.1}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn clip_to_capsule_hits_flat_edge_and_semicircular_endcap() -> Result<(), Box<dyn std::error::Error>>
{
    let node = capsule_node(200.0, 100.0, 140.0, 34.0);
    let pad = 4.0;
    let radius = 34.0 * 0.5 + pad;
    let half_straight = (140.0 - 34.0) * 0.5;

    let (vx, vy) = clip_to_capsule(&node, 0.0, 200.0, pad);
    assert!((vx - 200.0).abs() < 1e-6);
    assert!((vy - (100.0 + radius)).abs() < 1e-6);

    let (hx, hy) = clip_to_capsule(&node, 200.0, 0.0, pad);
    assert!((hx - (200.0 + half_straight + radius)).abs() < 1e-6);
    assert!((hy - 100.0).abs() < 1e-6);

    let (dx, dy) = clip_to_capsule(&node, 200.0, 40.0, pad);
    let cap_dist = ((dx - (200.0 + half_straight)).powi(2) + (dy - 100.0).powi(2)).sqrt();
    assert!((cap_dist - radius).abs() < 1e-5);
    Ok(())
}

#[test]
fn zero_overlaps_across_all_worker_counts_1_to_20_in_traffic_and_hierarchy(
) -> Result<(), Box<dyn std::error::Error>> {
    let empty_direct = HashMap::new();
    for count in 1..=20 {
        let workers: Vec<String> = (1..=count).map(|i| format!("worker-{i}")).collect();
        let flat_parents: HashMap<String, String> = workers
            .iter()
            .map(|w| (w.clone(), "coordinator".to_owned()))
            .collect();
        let ctx = LayoutContext {
            coord_key: "coordinator",
            workers: &workers,
            parents: &flat_parents,
            direct_counts: &empty_direct,
        };
        for mode in [GraphMode::Traffic, GraphMode::Hierarchy] {
            let (w, h, pos) = compute_layout(&ctx, mode);
            assert_eq!(pos.len(), count + 1);
            assert_collision_free(w, h, &pos, &format!("flat count={count} mode={mode:?}"))?;
        }

        if count >= 2 {
            let t1_count = match count {
                2..=3 => 1,
                4..=7 => 2,
                8..=13 => 3,
                14..=17 => 4,
                _ => 5,
            };
            let mut mixed_parents = HashMap::new();
            for (i, w) in workers.iter().enumerate() {
                if i < t1_count {
                    mixed_parents.insert(w.clone(), "coordinator".to_owned());
                } else {
                    let parent = &workers[(i - t1_count) % t1_count];
                    mixed_parents.insert(w.clone(), parent.clone());
                }
            }
            let mixed_ctx = LayoutContext {
                coord_key: "coordinator",
                workers: &workers,
                parents: &mixed_parents,
                direct_counts: &empty_direct,
            };
            for mode in [GraphMode::Traffic, GraphMode::Hierarchy] {
                let (w, h, pos) = compute_layout(&mixed_ctx, mode);
                assert_eq!(pos.len(), count + 1);
                assert_collision_free(
                    w,
                    h,
                    &pos,
                    &format!("mixed count={count} t1={t1_count} mode={mode:?}"),
                )?;
            }
        }
    }
    Ok(())
}

#[test]
fn hierarchy_places_tier2_children_beneath_their_parent_leads_without_crossing(
) -> Result<(), Box<dyn std::error::Error>> {
    let workers: Vec<String> = [
        "ui-architect",
        "audio-lead",
        "theme-tokens",
        "hero-stage",
        "pricing-matrix",
        "synth-engine",
        "preset-router",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let parents: HashMap<String, String> = [
        ("ui-architect", "coordinator"),
        ("audio-lead", "coordinator"),
        ("theme-tokens", "ui-architect"),
        ("hero-stage", "ui-architect"),
        ("pricing-matrix", "ui-architect"),
        ("synth-engine", "audio-lead"),
        ("preset-router", "audio-lead"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let ctx = LayoutContext {
        coord_key: "coordinator",
        workers: &workers,
        parents: &parents,
        direct_counts: &HashMap::new(),
    };
    let (w, h, pos) = compute_layout(&ctx, GraphMode::Hierarchy);
    assert_collision_free(w, h, &pos, "2-tier-7-workers")?;

    let coord = pos.get("coordinator").ok_or("coordinator")?;
    let ui = pos.get("ui-architect").ok_or("ui-architect")?;
    let audio = pos.get("audio-lead").ok_or("audio-lead")?;
    assert!(coord.1 < ui.1 && (ui.1 - audio.1).abs() < 1.0);
    assert!(ui.0 < audio.0);

    let ui_children_max_x = ["theme-tokens", "hero-stage", "pricing-matrix"]
        .into_iter()
        .filter_map(|k| pos.get(k).map(|b| b.0))
        .fold(f64::NEG_INFINITY, f64::max);
    let audio_children_min_x = ["synth-engine", "preset-router"]
        .into_iter()
        .filter_map(|k| pos.get(k).map(|b| b.0))
        .fold(f64::INFINITY, f64::min);
    assert!(
        ui_children_max_x < audio_children_min_x,
        "Tier-2 children must stay separated by parent band (zero crossed trunks)"
    );
    for child in [
        "theme-tokens",
        "hero-stage",
        "pricing-matrix",
        "synth-engine",
        "preset-router",
    ] {
        let b = pos.get(child).ok_or(child)?;
        assert!(
            b.1 > ui.1 + 40.0,
            "{child} should sit in Tier-2 row below leads"
        );
    }
    Ok(())
}

#[test]
fn ten_node_three_lead_mesh_is_staggered_and_collision_free(
) -> Result<(), Box<dyn std::error::Error>> {
    let workers: Vec<String> = [
        "ui-lead",
        "dsp-lead",
        "qa-lead",
        "theme-tokens",
        "layout-shell",
        "markup-page",
        "synth-core",
        "seq-controls",
        "dom-checker",
        "a11y-auditor",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let parents: HashMap<String, String> = [
        ("ui-lead", "coordinator"),
        ("dsp-lead", "coordinator"),
        ("qa-lead", "coordinator"),
        ("theme-tokens", "ui-lead"),
        ("layout-shell", "ui-lead"),
        ("markup-page", "ui-lead"),
        ("synth-core", "dsp-lead"),
        ("seq-controls", "dsp-lead"),
        ("dom-checker", "qa-lead"),
        ("a11y-auditor", "qa-lead"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let direct: HashMap<(String, String), usize> = [
        (("ui-lead".into(), "qa-lead".into()), 2),
        (("dsp-lead".into(), "ui-lead".into()), 1),
    ]
    .into_iter()
    .collect();
    let ctx = LayoutContext {
        coord_key: "coordinator",
        workers: &workers,
        parents: &parents,
        direct_counts: &direct,
    };
    for mode in [GraphMode::Hierarchy, GraphMode::Traffic] {
        let (w, h, pos) = compute_layout(&ctx, mode);
        assert_eq!(pos.len(), 11);
        assert_collision_free(w, h, &pos, &format!("10-node-3-lead-{mode:?}"))?;
        let coord = pos.get("coordinator").ok_or("coordinator")?;
        for lead in ["ui-lead", "dsp-lead", "qa-lead"] {
            let lb = pos.get(lead).ok_or(lead)?;
            assert!(lb.1 > coord.1 + 50.0, "{lead} should sit below coordinator");
        }
        let max_lead_y = ["ui-lead", "dsp-lead", "qa-lead"]
            .into_iter()
            .filter_map(|k| pos.get(k).map(|b| b.1))
            .fold(f64::NEG_INFINITY, f64::max);
        for child in [
            "theme-tokens",
            "layout-shell",
            "markup-page",
            "synth-core",
            "seq-controls",
            "dom-checker",
            "a11y-auditor",
        ] {
            let cb = pos.get(child).ok_or(child)?;
            assert!(
                cb.1 > max_lead_y + 40.0,
                "{child} should sit below Tier-1 leads"
            );
        }
    }
    Ok(())
}
