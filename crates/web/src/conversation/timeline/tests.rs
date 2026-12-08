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
    assert_eq!(
        format_duration_ms(3_720_000.0).as_deref(),
        Some("1h 2m")
    );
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
fn merges_live_partial_and_marks_running_trailing_work_group_live(
) -> Result<(), Box<dyn Error>> {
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
