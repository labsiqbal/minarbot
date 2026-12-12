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
        mk_ev(
            1,
            "coordinator",
            "assign",
            "@ui-lead @dsp-lead @qa-lead Kick off",
        ),
        mk_ev(
            2,
            "ui-lead",
            "assign",
            "@theme-tokens @layout-shell @markup-page Build UI",
        ),
        mk_ev(
            3,
            "dsp-lead",
            "assign",
            "@synth-core @seq-controls Build synth",
        ),
        mk_ev(
            4,
            "qa-lead",
            "assign",
            "@dom-checker @a11y-auditor Stand by and audit",
        ),
        mk_ev(
            5,
            "theme-tokens",
            "post",
            "@ui-lead [done] Wrote tokens.css",
        ),
        mk_ev(
            6,
            "layout-shell",
            "post",
            "@ui-lead [done] Wrote layout.css",
        ),
        mk_ev(7, "markup-page", "post", "@ui-lead [done] Wrote index.html"),
        mk_ev(8, "ui-lead", "post", "@qa-lead [done] UI ready"),
        mk_ev(9, "synth-core", "post", "@dsp-lead [done] Wrote synth.js"),
        mk_ev(
            10,
            "seq-controls",
            "post",
            "@dsp-lead [done] Wrote sequencer.js",
        ),
        mk_ev(11, "dsp-lead", "post", "@qa-lead [done] Audio engine ready"),
        mk_ev(12, "dom-checker", "post", "@qa-lead [done] DOM verified"),
        mk_ev(
            13,
            "a11y-auditor",
            "post",
            "@qa-lead [done] Contrast verified",
        ),
        mk_ev(
            14,
            "qa-lead",
            "post",
            "@coordinator [done] All 10 deliverables verified",
        ),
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
