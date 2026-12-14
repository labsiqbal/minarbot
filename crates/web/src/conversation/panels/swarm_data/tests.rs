use super::*;
use serde_json::json;

/// Whether `text` starts with `/swarm` in any case, followed by its end or whitespace,
/// worked out character by character.
fn starts_swarm(text: &str) -> bool {
    let mut chars = text.trim_start().chars();
    "/swarm".chars().all(|want| {
        chars
            .next()
            .is_some_and(|got| got.eq_ignore_ascii_case(&want))
    }) && chars.next().is_none_or(char::is_whitespace)
}

#[test]
fn swarm_prompts_survive_any_text() -> Result<(), Box<dyn std::error::Error>> {
    for base in [
        "/swarm",
        "/swarm go",
        "/SWARM\tgo",
        "ok there",
        "/swarmy",
        "  /swarm x",
    ] {
        for text in crate::text::tests::variants(base) {
            let swarm = is_swarm_prompt(&text);
            if swarm != starts_swarm(&text) {
                return Err(format!("{text:?}: swarm prompt {swarm}").into());
            }
            let rest = strip_swarm_prefix(&text);
            if !text.contains(&rest) {
                return Err(format!("{text:?} stripped to {rest:?}").into());
            }
        }
    }
    Ok(())
}

#[test]
fn detects_and_strips_swarm_prompt_prefix() -> Result<(), Box<dyn std::error::Error>> {
    assert!(is_swarm_prompt("/swarm build a landing page"));
    assert!(is_swarm_prompt("  /SWARM\nShip the release"));
    assert!(is_swarm_prompt("/swarm"));
    assert!(!is_swarm_prompt("/swarm-ui"));
    assert!(!is_swarm_prompt("Please run /swarm later"));
    assert_eq!(
        strip_swarm_prefix("  /swarm   Build Vela Sound landing page  "),
        "Build Vela Sound landing page"
    );
    Ok(())
}

#[test]
fn builds_swarm_snapshot_with_roster_enrichment_and_counts(
) -> Result<(), Box<dyn std::error::Error>> {
    let lead = routes::Agent {
        id: "04f21f64-ff7d-45af-9daf-df89e8644b35".into(),
        name: "Nadia".into(),
        role: Some("Creative Director".into()),
        runnable: true,
        hidden: false,
        avatar_revision: 0,
        model: Some("claude-sonnet-4-6".into()),
        provider_instance: None,
        instructions: String::new(),
        revision: 1,
        visibility_revision: 1,
        builtin: false,
    };
    let sora_id = "11111111-1111-4111-8111-111111111111";
    let directory = vec![AgentMeta {
        id: sora_id.into(),
        name: "Sora".into(),
        role: Some("Product Writer".into()),
        model: Some("gpt-5.4".into()),
    }];
    let turn = Turn {
        id: "turn-1".into(),
        text: "/swarm Launch Vela Sound landing page".into(),
        status: "running".into(),
        exchanges: vec![
            json!({
                "id": "e1",
                "name": "Sora",
                "agent": sora_id,
                "status": "done",
                "task": "Write product brief",
                "reply": "Saved `brief.md`.",
                "files": ["brief.md"]
            }),
            json!({
                "id": "e2",
                "name": "Kira",
                "role": "Frontend Engineer",
                "model": "claude-opus-4-6",
                "status": "running",
                "task": "Build index.html",
                "needsYou": true
            }),
        ],
        ..Turn::default()
    };
    let snapshot = SwarmSnapshot::build(&[turn], Some(&lead), "Nadia", &directory);
    assert!(snapshot.has_swarm);
    assert_eq!(snapshot.goal, "Launch Vela Sound landing page");
    assert_eq!(snapshot.summary.total, 2);
    assert_eq!(snapshot.summary.done, 1);
    assert_eq!(snapshot.summary.needs_approval, 1);
    assert_eq!(snapshot.roster.len(), 3);
    assert_eq!(snapshot.roster[0].name, "Nadia");
    assert!(snapshot.roster[0].is_lead);
    assert_eq!(snapshot.roster[1].name, "Sora");
    assert_eq!(snapshot.roster[1].role.as_deref(), Some("Product Writer"));
    assert_eq!(snapshot.roster[1].model.as_deref(), Some("gpt-5.4"));
    assert_eq!(snapshot.roster[2].name, "Kira");
    assert!(snapshot.roster[2].needs_you);
    assert_eq!(snapshot.tab_badge(), Some((1, "is-warn")));
    Ok(())
}

#[test]
fn roster_uses_latest_state_for_retried_agent_and_sanitizes_jargon(
) -> Result<(), Box<dyn std::error::Error>> {
    let turn = Turn {
        id: "turn-retry".into(),
        text: "/swarm Build landing page".into(),
        status: "done".into(),
        exchanges: vec![
            json!({
                "id": "e1",
                "name": "Kira",
                "status": "failed",
                "task": "Workspace folder (exact path): /home/iqbal/demo\nBuild index.html",
                "error": "Harness approval timed out on Coding harness."
            }),
            json!({
                "id": "e2",
                "name": "Kira",
                "status": "done",
                "task": "Retry index.html",
                "reply": "Built `index.html`."
            }),
        ],
        ..Turn::default()
    };
    let snapshot = SwarmSnapshot::build(&[turn], None, "Nadia", &[]);
    let kira = snapshot
        .roster
        .iter()
        .find(|entry| entry.name == "Kira")
        .ok_or("Kira roster entry")?;
    assert_eq!(kira.state, ExchangeState::Done);
    assert_eq!(kira.task_count, 2);
    assert_eq!(kira.done_count, 1);
    assert_eq!(
        snapshot.summary.segment_classes(),
        vec!["is-done", "is-danger"]
    );
    assert_eq!(
        snapshot.waves[0].items[0].task.as_deref(),
        Some("Build index.html")
    );
    assert_eq!(
        snapshot.waves[0].items[0].error.as_deref(),
        Some("Tool approval timed out on Agent engine.")
    );
    Ok(())
}
