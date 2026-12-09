use std::collections::HashMap;

use super::swarm_api::{
    parse_iso_ms, SwarmDetailResponse, SwarmEvent, SwarmRunSummary, SwarmWorker, FALLBACK_SWARM_ID,
};
use super::swarm_data::{ExchangeState, SwarmSnapshot};
use super::swarm_files::compact_line;

pub(super) fn synthesize_fallback_detail(snapshot: &SwarmSnapshot) -> SwarmDetailResponse {
    let lead_name = snapshot
        .roster
        .iter()
        .find(|entry| entry.is_lead)
        .map_or_else(|| "Coordinator".to_owned(), |entry| entry.name.clone());

    let mut workers: Vec<SwarmWorker> = Vec::new();
    let mut worker_idx: HashMap<String, usize> = HashMap::new();
    for entry in snapshot.roster.iter().filter(|entry| !entry.is_lead) {
        let state = match entry.state {
            ExchangeState::Working => "working",
            ExchangeState::NeedsApproval => "waiting",
            ExchangeState::Done => "done",
            ExchangeState::Failed => "failed",
            ExchangeState::Stopped => "stopped",
        };
        worker_idx.insert(entry.name.to_ascii_lowercase(), workers.len());
        workers.push(SwarmWorker {
            name: entry.name.clone(),
            role: entry.role.clone(),
            brief: entry.latest_task.clone(),
            model: entry.model.clone(),
            isolation: Some("shared".into()),
            state: state.into(),
            ..SwarmWorker::default()
        });
    }

    let mut events = Vec::new();
    let mut seq = 0_u64;
    let mut base_ts = 1_700_000_000_000_i64;
    for wave in &snapshot.waves {
        if let Some(parsed) = parse_iso_ms(&wave.created) {
            if parsed > 0 {
                base_ts = parsed;
            }
        }
        if !wave.goal.is_empty() && wave.items.len() > 1 {
            seq += 1;
            events.push(SwarmEvent {
                seq,
                sender: "coordinator".into(),
                kind: "broadcast".into(),
                text: format!("@all Starting wave: {}", compact_line(&wave.goal, 200)),
                mentions: Vec::new(),
                broadcast: true,
                files: Vec::new(),
                created_at: base_ts,
            });
            base_ts += 2000;
        }
        for item in &wave.items {
            let start_ts = item
                .started_at
                .as_deref()
                .and_then(parse_iso_ms)
                .unwrap_or(base_ts);
            seq += 1;
            let brief_text = item.task.as_deref().unwrap_or("Handle delegated task");
            events.push(SwarmEvent {
                seq,
                sender: "coordinator".into(),
                kind: "spawn".into(),
                text: format!("@{} {}", item.name, brief_text),
                mentions: vec![item.name.clone()],
                broadcast: false,
                files: Vec::new(),
                created_at: start_ts,
            });
            let key = item.name.to_ascii_lowercase();
            if let Some(&idx) = worker_idx.get(&key) {
                workers[idx].last_read_seq = seq;
                for file in &item.files {
                    if !workers[idx].files.contains(file) {
                        workers[idx].files.push(file.clone());
                    }
                }
                if workers[idx].error.is_none() {
                    workers[idx].error = item.error.clone();
                }
            }
            if item.reply.is_some() || item.error.is_some() || !item.state.is_working() {
                let end_ts = item
                    .updated_at
                    .as_deref()
                    .and_then(parse_iso_ms)
                    .unwrap_or(start_ts + 8000);
                seq += 1;
                let tag = match item.state {
                    ExchangeState::Done => "[done]",
                    ExchangeState::Failed => "[failed]",
                    ExchangeState::Stopped => "[stopped]",
                    ExchangeState::NeedsApproval => "[waiting]",
                    ExchangeState::Working => "",
                };
                let body = item
                    .display_text()
                    .map(|t| compact_line(t, 280))
                    .unwrap_or_else(|| item.state.label().to_owned());
                let text = if tag.is_empty() {
                    format!("@coordinator {body}")
                } else {
                    format!("@coordinator {tag} {body}")
                };
                events.push(SwarmEvent {
                    seq,
                    sender: item.name.clone(),
                    kind: if item.state == ExchangeState::Failed {
                        "failed".into()
                    } else {
                        "post".into()
                    },
                    text,
                    mentions: vec!["coordinator".into()],
                    broadcast: false,
                    files: item.files.clone(),
                    created_at: end_ts.max(start_ts + 1000),
                });
                if let Some(&idx) = worker_idx.get(&key) {
                    workers[idx].last_post_seq = seq;
                }
                base_ts = end_ts + 2000;
            } else {
                base_ts = start_ts + 2000;
            }
        }
    }

    let active_count = workers
        .iter()
        .filter(|worker| worker.status_kind().is_active())
        .count();
    let state = if active_count > 0 || snapshot.lead_active {
        "running"
    } else if snapshot.summary.failed > 0 && snapshot.summary.done == 0 {
        "failed"
    } else {
        "done"
    };
    let created_at = events.first().map_or(0, |e| e.created_at);
    let updated_at = events.last().map_or(created_at, |e| e.created_at);

    SwarmDetailResponse {
        swarm: SwarmRunSummary {
            id: FALLBACK_SWARM_ID.into(),
            title: "Project Delegation".into(),
            goal: snapshot.goal.clone(),
            agent: "coordinator".into(),
            agent_name: lead_name,
            workspace_root: String::new(),
            state: state.into(),
            worker_count: workers.len(),
            active_count,
            event_count: events.len(),
            max_parallel: workers.len().max(1),
            created_at,
            updated_at,
        },
        workers,
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Turn;
    use serde_json::json;

    #[test]
    fn synthesizes_fallback_swarm_from_conversation_turns() -> Result<(), Box<dyn std::error::Error>>
    {
        let turn = Turn {
            id: "t1".into(),
            text: "/swarm Build landing page".into(),
            status: "done".into(),
            created: "2026-04-01T10:00:00Z".into(),
            exchanges: vec![
                json!({
                    "id": "e1",
                    "name": "Sora",
                    "status": "done",
                    "task": "Write brief.md",
                    "reply": "Wrote brief.md",
                    "files": ["brief.md"]
                }),
                json!({
                    "id": "e2",
                    "name": "Kira",
                    "status": "done",
                    "task": "Build index.html",
                    "reply": "Built index.html",
                    "files": ["index.html"]
                }),
            ],
            ..Turn::default()
        };
        let snap = SwarmSnapshot::build(&[turn], None, "Nadia", &[]);
        let detail = synthesize_fallback_detail(&snap);
        assert_eq!(detail.workers.len(), 2);
        assert!(detail.events.len() >= 4);
        assert_eq!(detail.all_files(), vec!["brief.md", "index.html"]);
        Ok(())
    }
}
