use super::*;
use serde_json::json;

#[test]
fn deserializes_swarm_detail_and_extracts_mentions() -> Result<(), Box<dyn std::error::Error>> {
    let payload = json!({
        "swarm": {
            "id": "sw-1",
            "title": "Kira Subagent Swarm",
            "goal": "Build Pulse Mastering",
            "agent": "kira-id",
            "agentName": "Kira",
            "state": "running",
            "workerCount": 2,
            "activeCount": 1,
            "eventCount": 2,
            "maxParallel": 20,
            "createdAt": 1700000000,
            "updatedAt": 1700000045000_i64
        },
        "workers": [
            {
                "name": "design-tokens",
                "role": "CSS Author",
                "runtime": "claude",
                "model": "sonnet",
                "effort": "high",
                "isolation": "worktree",
                "readOnly": false,
                "state": "done",
                "lastReadSeq": 1,
                "lastPostSeq": 2,
                "files": ["tokens.css"]
            }
        ],
        "events": [
            {
                "seq": 1,
                "sender": "coordinator",
                "kind": "spawn",
                "text": "@design-tokens Create tokens.css and notify @all when done",
                "mentions": [],
                "broadcast": false,
                "files": [],
                "createdAt": 1700000010
            }
        ]
    });
    let detail: SwarmDetailResponse = serde_json::from_value(payload)?;
    assert_eq!(detail.swarm.id, "sw-1");
    assert_eq!(detail.swarm.created_at, 1_700_000_000_000);
    assert_eq!(detail.swarm.updated_at, 1_700_000_045_000);
    assert_eq!(
        detail.workers[0].harness_summary().as_deref(),
        Some("claude · sonnet · high")
    );
    assert_eq!(detail.workers[0].spawned_by, "coordinator");
    assert_eq!(detail.workers[0].depth, 1);
    assert_eq!(detail.workers[0].wake_count, 0);
    assert_eq!(detail.workers[0].peer_parent(), None);
    let (mentions, broadcast) = detail.events[0].effective_mentions();
    assert_eq!(mentions, vec!["design-tokens"]);
    assert!(broadcast);
    assert_eq!(detail.events[0].status_tag(), Some(("brief", "is-info")));
    Ok(())
}

#[test]
fn parses_peer_delegation_fields_and_infers_legacy_parent() -> Result<(), Box<dyn std::error::Error>>
{
    let payload = json!({
        "swarm": { "id": "sw-2", "agentName": "Kira" },
        "workers": [
            { "name": "ui-lead", "spawnedBy": "", "depth": 0, "wakeCount": 2 },
            { "name": "theme-tokens", "spawnedBy": "ui-lead", "depth": 2, "wakeCount": 1 },
            { "name": "legacy-child" }
        ],
        "events": [
            { "seq": 1, "sender": "ui-lead", "kind": "assign", "text": "@legacy-child Build CSS" }
        ]
    });
    let detail: SwarmDetailResponse = serde_json::from_value(payload)?;
    assert_eq!(detail.workers[0].spawned_by, "coordinator");
    assert_eq!(detail.workers[0].depth, 1);
    assert_eq!(detail.workers[0].wake_count, 2);
    assert_eq!(detail.workers[1].spawned_by, "ui-lead");
    assert_eq!(detail.workers[1].depth, 2);
    assert_eq!(detail.workers[1].peer_parent(), Some("ui-lead"));
    let inferred = detail.inferred_parent_map();
    assert_eq!(
        detail
            .peer_parent_for(&detail.workers[2], &inferred)
            .as_deref(),
        Some("ui-lead")
    );
    Ok(())
}

#[test]
fn assign_brief_with_done_instruction_badges_brief_and_filters_unknown_mentions(
) -> Result<(), Box<dyn std::error::Error>> {
    let assign_ev = SwarmEvent {
            seq: 1,
            sender: "coordinator".into(),
            kind: "assign".into(),
            text: "@design-tokens Add @media (prefers-reduced-motion: reduce). When written, call swarm_post with '@coordinator [done] <summary>'.".into(),
            mentions: vec!["design-tokens".into()],
            ..SwarmEvent::default()
        };
    assert_eq!(assign_ev.status_tag(), Some(("brief", "is-info")));
    let known: HashSet<String> = ["coordinator", "design-tokens"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let (mentions, broadcast) = assign_ev.mentions_for_participants(&known);
    assert_eq!(mentions, vec!["design-tokens", "coordinator"]);
    assert!(!mentions.iter().any(|m| m.eq_ignore_ascii_case("media")));
    assert!(!broadcast);

    let post_done = SwarmEvent {
        seq: 2,
        sender: "design-tokens".into(),
        kind: "post".into(),
        text: "@coordinator [done] Wrote tokens.css".into(),
        ..SwarmEvent::default()
    };
    assert_eq!(post_done.status_tag(), Some(("done", "is-success")));
    Ok(())
}

#[test]
fn effective_status_badge_refuses_green_completed_when_workers_fail_or_block(
) -> Result<(), Box<dyn std::error::Error>> {
    let all_blocked: SwarmDetailResponse = serde_json::from_value(json!({
        "swarm": { "id": "sw-b", "state": "done" },
        "workers": [
            { "name": "vega", "state": "blocked" },
            { "name": "alpha", "state": "blocked" }
        ]
    }))?;
    assert_eq!(all_blocked.effective_status_badge(), ("Blocked", "is-warn"));

    let all_failed: SwarmDetailResponse = serde_json::from_value(json!({
        "swarm": { "id": "sw-f", "state": "done" },
        "workers": [{ "name": "vega", "state": "failed" }]
    }))?;
    assert_eq!(all_failed.effective_status_badge(), ("Failed", "is-danger"));

    let partial: SwarmDetailResponse = serde_json::from_value(json!({
        "swarm": { "id": "sw-p", "state": "done" },
        "workers": [
            { "name": "alpha", "state": "done" },
            { "name": "vega", "state": "blocked" }
        ]
    }))?;
    assert_eq!(
        partial.effective_status_badge(),
        ("Completed with issues", "is-warn")
    );
    assert_eq!(partial.progress_text(), "1/2 completed · 1 blocked");

    let clean: SwarmDetailResponse = serde_json::from_value(json!({
        "swarm": { "id": "sw-ok", "state": "done" },
        "workers": [{ "name": "alpha", "state": "done" }]
    }))?;
    assert_eq!(clean.effective_status_badge(), ("Completed", "is-success"));
    Ok(())
}
