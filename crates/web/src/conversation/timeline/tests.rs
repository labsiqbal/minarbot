use super::*;
use crate::conversation::{Partial, ProviderCall, Segment};
use std::error::Error;

fn base_turn() -> Turn {
    Turn {
        id: "turn-1".into(),
        status: "done".into(),
        created: "2026-12-08T10:00:00Z".into(),
        ..Turn::default()
    }
}

#[test]
fn formats_durations_including_exact_minutes() -> Result<(), Box<dyn Error>> {
    assert_eq!(format_duration_ms(400.0).as_deref(), Some("<1s"));
    assert_eq!(format_duration_ms(28_000.0).as_deref(), Some("28s"));
    assert_eq!(format_duration_ms(12.0 * 60_000.0).as_deref(), Some("12m"));
    assert_eq!(
        format_duration_ms(((12 * 60 + 5) as f64) * 1000.0).as_deref(),
        Some("12m 5s")
    );
    assert_eq!(format_duration_ms(3_720_000.0).as_deref(), Some("1h 2m"));
    Ok(())
}

#[test]
fn builds_interleaved_work_groups_and_commentary_without_duplicating_reply(
) -> Result<(), Box<dyn Error>> {
    let mut turn = base_turn();
    turn.reply = Some("Final answer here.".into());
    turn.activity = Activity {
        started_at: Some("2026-12-08T10:00:00Z".into()),
        calls: vec![ProviderCall {
            created: "2026-12-08T10:00:00Z".into(),
            finished: Some("2026-12-08T10:12:40Z".into()),
            purpose: Some("completion".into()),
            phase: Some("answer".into()),
        }],
        stream: vec![
            Segment {
                seq: 1,
                id: "tool-t1".into(),
                kind: "tool".into(),
                text: "read_file".into(),
                state: Some("completed".into()),
                finished: 0,
                started: Some("2026-12-08T10:01:00Z".into()),
                finished_at: Some("2026-12-08T10:12:00Z".into()),
            },
            Segment {
                seq: 1,
                id: "text-1".into(),
                kind: "text".into(),
                text: "Lagi jalanin perbaikan cursor.".into(),
                state: None,
                finished: 0,
                started: Some("2026-12-08T10:12:01Z".into()),
                finished_at: Some("2026-12-08T10:12:02Z".into()),
            },
            Segment {
                seq: 1,
                id: "tool-t2".into(),
                kind: "tool".into(),
                text: "Bash".into(),
                state: Some("completed".into()),
                finished: 0,
                started: Some("2026-12-08T10:12:05Z".into()),
                finished_at: Some("2026-12-08T10:12:30Z".into()),
            },
            Segment {
                seq: 1,
                id: "text-3".into(),
                kind: "text".into(),
                text: "Fix sudah selesai ditulis.".into(),
                state: None,
                finished: 0,
                started: Some("2026-12-08T10:12:31Z".into()),
                finished_at: Some("2026-12-08T10:12:32Z".into()),
            },
            Segment {
                seq: 1,
                id: "tool-t3".into(),
                kind: "tool".into(),
                text: "Bash".into(),
                state: Some("completed".into()),
                finished: 0,
                started: Some("2026-12-08T10:12:33Z".into()),
                finished_at: Some("2026-12-08T10:12:38Z".into()),
            },
            Segment {
                seq: 1,
                id: "text-5".into(),
                kind: "text".into(),
                text: "Final answer here.".into(),
                state: None,
                finished: 0,
                started: Some("2026-12-08T10:12:39Z".into()),
                finished_at: Some("2026-12-08T10:12:40Z".into()),
            },
        ],
        harness: vec![
            serde_json::json!({"id":"t1","name":"read_file","state":"completed","started":"2026-12-08T10:01:00Z","finished":"2026-12-08T10:12:00Z"}),
            serde_json::json!({"id":"t2","name":"Bash","state":"completed","started":"2026-12-08T10:12:05Z","finished":"2026-12-08T10:12:30Z"}),
            serde_json::json!({"id":"t3","name":"Bash","state":"completed","summary":"Run workspace clippy check","started":"2026-12-08T10:12:33Z","finished":"2026-12-08T10:12:38Z"}),
        ],
        ..Activity::default()
    };

    let blocks = build(&turn);
    assert_eq!(blocks.len(), 6);
    let TimelineBlock::Work(g0) = &blocks[0] else {
        return Err("expected work group 0".into());
    };
    assert_eq!(group_label(&turn, g0, false, 0.0), "Worked for 12m");

    let TimelineBlock::Commentary(c1) = &blocks[1] else {
        return Err("expected commentary 1".into());
    };
    assert_eq!(c1.text, "Lagi jalanin perbaikan cursor.");
    assert!(!c1.is_final);

    let TimelineBlock::Work(g2) = &blocks[2] else {
        return Err("expected work group 2".into());
    };
    assert_eq!(group_label(&turn, g2, false, 0.0), "Worked for 28s");

    let TimelineBlock::Commentary(c3) = &blocks[3] else {
        return Err("expected commentary 3".into());
    };
    assert_eq!(c3.text, "Fix sudah selesai ditulis.");
    assert!(!c3.is_final);

    let TimelineBlock::Work(g4) = &blocks[4] else {
        return Err("expected work group 4".into());
    };
    assert_eq!(
        group_label(&turn, g4, false, 0.0),
        "Run workspace clippy check finished"
    );

    let TimelineBlock::Commentary(c5) = &blocks[5] else {
        return Err("expected final commentary 5".into());
    };
    assert_eq!(c5.text, "Final answer here.");
    assert!(c5.is_final);
    assert!(!c5.streaming);
    Ok(())
}

#[test]
fn merges_live_partial_and_marks_running_trailing_work_group_live() -> Result<(), Box<dyn Error>> {
    let mut turn = base_turn();
    turn.status = "running".into();
    let partial: Partial = serde_json::from_value(serde_json::json!({
        "seq": 1,
        "text": "Streaming update...",
        "model": "fixture",
        "status": "pending",
        "segment": "text-1",
        "revision": 2,
        "final": false
    }))?;
    turn.partial = Some(partial);
    turn.activity.stream = vec![
        Segment {
            seq: 1,
            id: "tool-t1".into(),
            kind: "tool".into(),
            text: "Bash".into(),
            state: Some("completed".into()),
            finished: 0,
            started: Some("2026-12-08T10:00:01Z".into()),
            finished_at: Some("2026-12-08T10:00:05Z".into()),
        },
        Segment {
            seq: 1,
            id: "text-1".into(),
            kind: "text".into(),
            text: "Streaming ".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:06Z".into()),
            finished_at: None,
        },
    ];

    let blocks = build(&turn);
    assert_eq!(blocks.len(), 2);
    let TimelineBlock::Commentary(c) = &blocks[1] else {
        return Err("expected streaming commentary".into());
    };
    assert_eq!(c.text, "Streaming update...");
    assert!(c.streaming);
    assert!(c.is_final);
    Ok(())
}

#[test]
fn collapses_adjacent_duplicate_and_prefix_commentary_segments() -> Result<(), Box<dyn Error>> {
    let mut turn = base_turn();
    turn.reply = Some("The explanation above covers the key HTTP/2 benefits.".into());
    turn.activity.stream = vec![
        Segment {
            seq: 1,
            id: "text-1".into(),
            kind: "text".into(),
            text: "Catatan: wait_task di sini menunggu hasil Kira.".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:01Z".into()),
            finished_at: Some("2026-12-08T10:00:02Z".into()),
        },
        Segment {
            seq: 1,
            id: "msg_011Chpk:0".into(),
            kind: "text".into(),
            text: "Catatan: wait_task di sini menunggu hasil Kira.".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:02Z".into()),
            finished_at: Some("2026-12-08T10:00:02Z".into()),
        },
        Segment {
            seq: 1,
            id: "tool-t1".into(),
            kind: "tool".into(),
            text: "wait_task".into(),
            state: Some("completed".into()),
            finished: 0,
            started: Some("2026-12-08T10:00:03Z".into()),
            finished_at: Some("2026-12-08T10:00:05Z".into()),
        },
        Segment {
            seq: 1,
            id: "text-2".into(),
            kind: "text".into(),
            text: "HTTP/2 multiplexes streams over a single TCP connection.".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:06Z".into()),
            finished_at: Some("2026-12-08T10:00:07Z".into()),
        },
        Segment {
            seq: 1,
            id: "msg_022:0".into(),
            kind: "text".into(),
            text: "HTTP/2 multiplexes streams over a single TCP connection. The explanation above covers the key HTTP/2 benefits.".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:07Z".into()),
            finished_at: Some("2026-12-08T10:00:08Z".into()),
        },
        Segment {
            seq: 1,
            id: "msg_022:1".into(),
            kind: "text".into(),
            text: "The explanation above covers the key HTTP/2 benefits.".into(),
            state: None,
            finished: 0,
            started: Some("2026-12-08T10:00:08Z".into()),
            finished_at: Some("2026-12-08T10:00:08Z".into()),
        },
    ];

    let blocks = build(&turn);
    assert_eq!(blocks.len(), 3);
    let TimelineBlock::Commentary(first) = &blocks[0] else {
        return Err("expected first commentary".into());
    };
    assert_eq!(
        first.text,
        "Catatan: wait_task di sini menunggu hasil Kira."
    );
    let TimelineBlock::Commentary(final_block) = &blocks[2] else {
        return Err("expected final commentary".into());
    };
    assert!(final_block.is_final);
    assert!(final_block.text.contains("HTTP/2 multiplexes"));
    assert!(final_block.text.contains("key HTTP/2 benefits."));
    Ok(())
}

#[test]
fn excludes_memory_background_calls_and_formats_surface_and_delegation_labels(
) -> Result<(), Box<dyn Error>> {
    let mut turn = base_turn();
    turn.activity = Activity {
        started_at: Some("2026-12-08T10:00:00Z".into()),
        calls: vec![
            ProviderCall {
                created: "2026-12-08T10:00:00Z".into(),
                finished: Some("2026-12-08T10:00:03Z".into()),
                purpose: Some("completion".into()),
                phase: Some("answer".into()),
            },
            ProviderCall {
                created: "2026-12-08T10:00:04Z".into(),
                finished: None,
                purpose: Some("completion".into()),
                phase: Some("memory_extract_prompt".into()),
            },
            ProviderCall {
                created: "2026-12-08T10:00:05Z".into(),
                finished: Some("2026-12-08T10:00:25Z".into()),
                purpose: Some("completion".into()),
                phase: Some("memory_consolidate_reply".into()),
            },
        ],
        stream: vec![Segment {
            seq: 1,
            id: "tool-t1".into(),
            kind: "tool".into(),
            text: "Bash".into(),
            state: Some("completed".into()),
            finished: 0,
            started: Some("2026-12-08T10:00:01Z".into()),
            finished_at: None,
        }],
        ..Activity::default()
    };
    let blocks = build(&turn);
    let TimelineBlock::Work(group) = &blocks[0] else {
        return Err("expected work group".into());
    };
    assert_eq!(group_label(&turn, group, true, 0.0), "Worked for 3s");

    let mut surface_turn = base_turn();
    surface_turn.status = "running".into();
    surface_turn.harness_approvals = vec![serde_json::json!({
        "id": "00000000-0000-4000-8000-000000000001",
        "kind": "surface",
        "state": "approval"
    })];
    assert!(!surface_turn.live_activity());
    assert_eq!(
        group_label(&surface_turn, group, true, 0.0),
        "Waiting for your response"
    );

    let mut delegated_turn = base_turn();
    delegated_turn.status = "running".into();
    delegated_turn.paused = 1;
    delegated_turn.waiting_for = Some("delegation".into());
    assert_eq!(
        group_label(&delegated_turn, group, true, 0.0),
        "Waiting for delegation"
    );
    Ok(())
}

#[test]
fn a_skipped_side_step_is_a_note_in_the_turn() -> Result<(), Box<dyn Error>> {
    let mut turn = base_turn();
    turn.activity = Activity {
        notices: vec![
            "No checkpoint for this turn: git operation stopped before completion.".into(),
            "Folder AGENTS.md not used: it is larger than 64 KiB.".into(),
        ],
        ..Activity::default()
    };
    let blocks = build(&turn);
    let TimelineBlock::Work(group) = &blocks[0] else {
        return Err("expected work group".into());
    };
    let titles: Vec<&str> = group.steps.iter().map(|step| step.title.as_str()).collect();
    assert_eq!(titles, turn.activity.notices);
    Ok(())
}

#[test]
fn folded_steps_keep_their_place_before_the_next_step_with_a_segment() -> Result<(), Box<dyn Error>>
{
    let segment = |id: &str, kind: &str, text: &str| Segment {
        seq: 1,
        id: id.into(),
        kind: kind.into(),
        text: text.into(),
        state: Some("completed".into()),
        finished: 0,
        started: None,
        finished_at: None,
    };
    let mut turn = base_turn();
    turn.reply = Some("Done.".into());
    // A long turn folded steps a and b into the text before c.
    turn.activity.stream = vec![
        segment("msg_1:text-0", "text", "Earlier lines."),
        segment("tool-c", "tool", "Bash"),
        segment("msg_9:text-0", "text", "Later line."),
        segment("tool-d", "tool", "Bash"),
        segment("final", "text", "Done."),
    ];
    turn.activity.harness = ["a", "b", "c", "d"]
        .iter()
        .map(|id| serde_json::json!({"id": id, "name": "Bash", "state": "completed"}))
        .collect();
    let blocks = build(&turn);
    let groups: Vec<Vec<&str>> = blocks
        .iter()
        .filter_map(|block| match block {
            TimelineBlock::Work(group) => {
                Some(group.steps.iter().map(|step| step.id.as_str()).collect())
            }
            TimelineBlock::Commentary(_) => None,
        })
        .collect();
    assert_eq!(groups, vec![vec!["a", "b", "c"], vec!["d"]]);
    Ok(())
}

#[test]
fn rule_blocked_steps_label_as_blocked_by_rule_not_declined() -> Result<(), Box<dyn Error>> {
    let mut blocked_turn = base_turn();
    blocked_turn.activity = Activity {
        harness: vec![serde_json::json!({
            "id": "cmd-1",
            "name": "commandExecution",
            "summary": "Run rm -rf dist",
            "state": "blocked",
            "failed": 0
        })],
        stream: vec![Segment {
            seq: 1,
            id: "tool-cmd-1".into(),
            kind: "tool".into(),
            text: "commandExecution".into(),
            state: Some("blocked".into()),
            finished: 0,
            started: None,
            finished_at: None,
        }],
        ..Activity::default()
    };
    let blocks = build(&blocked_turn);
    let TimelineBlock::Work(group) = &blocks[0] else {
        return Err("expected work group".into());
    };
    assert_eq!(group.steps[0].state, Some("Blocked by rule"));
    assert_eq!(
        group_label(&blocked_turn, group, true, 0.0),
        "Run rm -rf dist blocked by rule"
    );

    let mut declined_turn = base_turn();
    declined_turn.activity = Activity {
        harness: vec![serde_json::json!({
            "id": "cmd-2",
            "name": "commandExecution",
            "summary": "Run mv files Trash",
            "state": "declined",
            "failed": 0
        })],
        ..Activity::default()
    };
    let declined_blocks = build(&declined_turn);
    let TimelineBlock::Work(declined_group) = &declined_blocks[0] else {
        return Err("expected declined work group".into());
    };
    assert_eq!(declined_group.steps[0].state, Some("Declined"));
    assert_eq!(
        group_label(&declined_turn, declined_group, true, 0.0),
        "Run mv files Trash declined"
    );
    Ok(())
}
