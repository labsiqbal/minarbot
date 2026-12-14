mod stage;
mod threads;

use std::collections::{HashMap, HashSet};

use super::swarm_api::{SwarmDetailResponse, SwarmEvent, SwarmWorker, WorkerStatus};
use super::swarm_data::{compact_line, file_basename};
use super::swarm_files::normalize_workspace_file_in;
use super::swarm_rich_text::{is_clickable_file_ref, tokenize_feed_text_in, RichToken};

pub(super) use stage::view_progress_card;
pub(super) use threads::view_threads_section;

pub(super) const CHECK_CIRCLE_ICON: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><path d="m8.5 12.3 2.4 2.4 4.8-5"/></svg>"#;
pub(super) const CHEVRON_RIGHT_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m9 18 6-6-6-6"/></svg>"#;
pub(super) const EXPAND_STAGE_ICON: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="M21 3l-7 7"/><path d="M3 21l7-7"/></svg>"#;

const MAX_MILESTONES: usize = 18;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProgressMilestone {
    pub seq: u64,
    pub sender: String,
    pub display_sender: String,
    pub role: Option<String>,
    pub created_at: i64,
    pub summary: String,
    pub full_text: String,
    pub mentions: Vec<String>,
    pub broadcast: bool,
    pub files: Vec<String>,
    pub active_file: Option<String>,
    pub has_html: bool,
    pub done_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ThreadMember {
    pub worker: SwarmWorker,
    pub peer_parent: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ThreadGroup {
    pub lead: SwarmWorker,
    pub title: String,
    pub members: Vec<ThreadMember>,
    pub done_count: usize,
    pub total_count: usize,
    pub status: WorkerStatus,
    pub segment_classes: Vec<&'static str>,
}

pub(super) fn is_html_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

pub(super) fn is_image_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub(super) fn find_primary_html(files: &[String]) -> Option<String> {
    if let Some(index) = files.iter().find(|f| {
        let base = file_basename(f);
        base.eq_ignore_ascii_case("index.html") || base.eq_ignore_ascii_case("index.htm")
    }) {
        return Some(index.clone());
    }
    files.iter().find(|f| is_html_file(f)).cloned()
}

pub(super) fn extract_progress_milestones(detail: &SwarmDetailResponse) -> Vec<ProgressMilestone> {
    let events = detail.sorted_events();
    let worker_total = detail.workers.len();
    let actual_done = detail
        .workers
        .iter()
        .filter(|w| w.status_kind() == WorkerStatus::Done)
        .count();
    let coord_name = detail.swarm.coordinator_label();
    let workspace_root = &detail.swarm.workspace_root;
    let known_members = detail.participant_keys();
    let all_files = detail.all_files();

    if events.is_empty() {
        let active_file = find_primary_html(&all_files).or_else(|| all_files.first().cloned());
        let has_html = active_file.as_deref().is_some_and(is_html_file);
        let summary = if !detail.swarm.goal.trim().is_empty() {
            detail.swarm.goal.clone()
        } else {
            detail.swarm.display_title()
        };
        let ts = if detail.swarm.updated_at > 0 {
            detail.swarm.updated_at
        } else {
            detail.swarm.created_at
        };
        return vec![ProgressMilestone {
            seq: 0,
            sender: "coordinator".into(),
            display_sender: coord_name,
            role: Some("Coordinator".into()),
            created_at: ts,
            summary: summary.clone(),
            full_text: summary,
            mentions: Vec::new(),
            broadcast: false,
            files: all_files,
            active_file,
            has_html,
            done_count: actual_done,
        }];
    }

    let worker_map: HashMap<String, &SwarmWorker> = detail
        .workers
        .iter()
        .map(|w| (w.name.trim().to_ascii_lowercase(), w))
        .collect();

    let mut completed_workers = HashSet::new();
    let mut candidates = Vec::new();
    let include_all = events.len() <= 8;

    for (idx, ev) in events.iter().enumerate() {
        let tag = ev.status_tag().map(|(label, _)| label);
        let sender_key = ev.sender.trim().to_ascii_lowercase();
        let is_coord = sender_key == "coordinator" || sender_key == coord_name.to_ascii_lowercase();
        if tag == Some("done") && !is_coord && !sender_key.is_empty() {
            completed_workers.insert(sender_key.clone());
        }

        let is_first = idx == 0;
        let is_last = idx + 1 == events.len();
        let is_routine_assign = matches!(
            ev.kind.trim().to_ascii_lowercase().as_str(),
            "assign" | "spawn" | "brief"
        );
        let keep = include_all
            || is_first
            || is_last
            || matches!(tag, Some("done" | "failed"))
            || !is_routine_assign;
        if !keep {
            continue;
        }

        let mut done_count = if worker_total > 0 {
            completed_workers.len().min(worker_total)
        } else {
            completed_workers.len()
        };
        if is_last && !detail.swarm.is_running() {
            done_count = done_count.max(actual_done);
        }

        candidates.push(build_milestone_from_event(
            ev,
            is_coord,
            &coord_name,
            worker_map.get(&sender_key).copied(),
            &known_members,
            workspace_root,
            done_count,
        ));
    }

    cap_milestones(candidates, MAX_MILESTONES)
}

fn build_milestone_from_event(
    ev: &SwarmEvent,
    is_coord: bool,
    coord_name: &str,
    worker: Option<&SwarmWorker>,
    known_members: &HashSet<String>,
    workspace_root: &str,
    done_count: usize,
) -> ProgressMilestone {
    let display_sender = if is_coord {
        coord_name.to_owned()
    } else {
        ev.sender.clone()
    };
    let role = if is_coord {
        Some("Coordinator".to_owned())
    } else {
        worker
            .and_then(|w| w.role.as_deref())
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned)
    };

    let full_text = ev.clean_text();
    let summary = clean_milestone_caption(&full_text);
    let (mentions, broadcast) = ev.mentions_for_participants(known_members);

    let mut files = ev.clean_files(workspace_root);
    let mut seen: HashSet<String> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
    for tok in tokenize_feed_text_in(&full_text, Some(known_members), workspace_root) {
        if let RichToken::FileRef { rel_path, .. } = tok {
            if is_clickable_file_ref(&rel_path) {
                let clean =
                    normalize_workspace_file_in(&rel_path, workspace_root).unwrap_or(rel_path);
                if seen.insert(clean.to_ascii_lowercase()) && files.len() < 12 {
                    files.push(clean);
                }
            }
        }
    }
    if files.is_empty() && ev.status_tag().map(|(t, _)| t) == Some("done") {
        if let Some(w) = worker {
            files = w.clean_files(workspace_root);
        }
    }

    let active_file = find_primary_html(&files)
        .or_else(|| files.iter().find(|f| is_image_file(f)).cloned())
        .or_else(|| files.first().cloned());
    let has_html = files.iter().any(|f| is_html_file(f));

    ProgressMilestone {
        seq: ev.seq,
        sender: ev.sender.clone(),
        display_sender,
        role,
        created_at: ev.created_at,
        summary,
        full_text,
        mentions,
        broadcast,
        files,
        active_file,
        has_html,
        done_count,
    }
}

fn clean_milestone_caption(text: &str) -> String {
    let mut rest = text.trim();
    while let Some(after_at) = rest.strip_prefix('@') {
        let end = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
            .unwrap_or(after_at.len());
        if end == 0 {
            break;
        }
        rest = after_at[end..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    }
    for tag in ["[done]", "[failed]", "[stopped]", "[waiting]"] {
        if let Some(after) = crate::text::strip_prefix_ignore_ascii_case(rest, tag) {
            rest = after
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '-' | '—'));
            break;
        }
    }
    let chosen = if rest.is_empty() { text.trim() } else { rest };
    let first_line = chosen
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(chosen);
    compact_line(first_line, 110)
}

fn cap_milestones(items: Vec<ProgressMilestone>, limit: usize) -> Vec<ProgressMilestone> {
    let len = items.len();
    if len <= limit || limit < 3 {
        return items;
    }
    let mut chosen = HashSet::new();
    chosen.insert(0);
    chosen.insert(len - 1);
    for (idx, item) in items.iter().enumerate() {
        if chosen.len() >= limit {
            break;
        }
        if item.has_html || item.broadcast {
            chosen.insert(idx);
        }
    }
    let slots_left = limit.saturating_sub(chosen.len());
    if slots_left > 0 {
        for slot in 0..slots_left {
            let idx = 1 + ((slot * (len - 2)) / slots_left.max(1));
            let mut probe = idx.min(len - 2);
            while probe < len - 1 && chosen.contains(&probe) {
                probe += 1;
            }
            if probe < len - 1 {
                chosen.insert(probe);
            }
        }
    }
    items
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| chosen.contains(idx))
        .map(|(_, m)| m)
        .collect()
}

pub(super) fn build_thread_groups(detail: &SwarmDetailResponse) -> Vec<ThreadGroup> {
    if detail.workers.is_empty() {
        return Vec::new();
    }
    let inferred = detail.inferred_parent_map();
    let parents: Vec<Option<String>> = detail
        .workers
        .iter()
        .map(|w| detail.peer_parent_for(w, &inferred))
        .collect();

    let key_to_worker_idx: HashMap<String, usize> = detail
        .workers
        .iter()
        .enumerate()
        .map(|(i, w)| (w.name.trim().to_ascii_lowercase(), i))
        .collect();

    let mut groups: Vec<(SwarmWorker, Option<String>, Vec<ThreadMember>)> = Vec::new();
    let mut lead_group_idx: HashMap<String, usize> = HashMap::new();

    for (idx, worker) in detail.workers.iter().enumerate() {
        if worker.depth <= 1 && parents[idx].is_none() {
            let key = worker.name.trim().to_ascii_lowercase();
            let g_idx = groups.len();
            groups.push((worker.clone(), None, Vec::new()));
            if !key.is_empty() {
                lead_group_idx.insert(key, g_idx);
            }
        }
    }

    for (idx, worker) in detail.workers.iter().enumerate() {
        if worker.depth <= 1 && parents[idx].is_none() {
            continue;
        }
        let immediate_parent = parents[idx].clone();
        let mut target_group = None;
        let mut cursor = immediate_parent.as_deref().map(str::to_ascii_lowercase);
        for _ in 0..6 {
            let Some(ref p_key) = cursor else {
                break;
            };
            if let Some(&g_idx) = lead_group_idx.get(p_key) {
                target_group = Some(g_idx);
                break;
            }
            cursor = key_to_worker_idx
                .get(p_key)
                .and_then(|&w_idx| parents[w_idx].as_deref())
                .map(str::to_ascii_lowercase);
        }

        if let Some(g_idx) = target_group {
            groups[g_idx].2.push(ThreadMember {
                worker: worker.clone(),
                peer_parent: immediate_parent,
            });
        } else {
            groups.push((worker.clone(), immediate_parent, Vec::new()));
        }
    }

    groups
        .into_iter()
        .map(|(lead, lead_parent, children)| {
            let mut members = Vec::with_capacity(1 + children.len());
            members.push(ThreadMember {
                worker: lead.clone(),
                peer_parent: lead_parent,
            });
            members.extend(children);

            let total_count = members.len();
            let (mut done, mut working, mut waiting, mut blocked, mut failed, mut stopped) =
                (0, 0, 0, 0, 0, 0);
            for m in &members {
                match m.worker.status_kind() {
                    WorkerStatus::Done => done += 1,
                    WorkerStatus::Working => working += 1,
                    WorkerStatus::Waiting => waiting += 1,
                    WorkerStatus::Blocked => blocked += 1,
                    WorkerStatus::Failed => failed += 1,
                    WorkerStatus::Stopped => stopped += 1,
                }
            }
            let status = if working > 0 {
                WorkerStatus::Working
            } else if waiting > 0 {
                WorkerStatus::Waiting
            } else if failed > 0 {
                WorkerStatus::Failed
            } else if blocked > 0 {
                WorkerStatus::Blocked
            } else if done == total_count && total_count > 0 {
                WorkerStatus::Done
            } else {
                WorkerStatus::Stopped
            };

            let mut segment_classes = Vec::with_capacity(total_count);
            segment_classes.extend(std::iter::repeat_n("is-done", done));
            segment_classes.extend(std::iter::repeat_n("is-working", working + waiting));
            segment_classes.extend(std::iter::repeat_n("is-warn", blocked));
            segment_classes.extend(std::iter::repeat_n("is-danger", failed));
            segment_classes.extend(std::iter::repeat_n("is-pending", stopped));

            let title = lead
                .role
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or(&lead.name)
                .to_owned();

            ThreadGroup {
                lead,
                title,
                members,
                done_count: done,
                total_count,
                status,
                segment_classes,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn milestone_captions_survive_any_text() -> Result<(), Box<dyn std::error::Error>> {
        for base in [
            "@lead [done]: shipped",
            "[waiting] x",
            "@a, @b [FAILED] - y",
            "plain",
        ] {
            for text in crate::text::tests::variants(base) {
                let caption = clean_milestone_caption(&text);
                if caption.is_empty() && !text.trim().is_empty() {
                    return Err(format!("{text:?} lost its caption").into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn groups_workers_by_tier1_lead_and_extracts_milestones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let payload = json!({
            "swarm": {
                "id": "sw-nebula",
                "title": "Nebula Synth Showcase",
                "goal": "Build interactive WebAudio synth in index.html",
                "agentName": "Kira",
                "state": "done"
            },
            "workers": [
                { "name": "ui-lead", "role": "UI Lead", "depth": 1, "spawnedBy": "coordinator", "state": "done", "wakeCount": 2 },
                { "name": "theme-tokens", "role": "Tokens", "depth": 2, "spawnedBy": "ui-lead", "state": "done", "files": ["tokens.css"] },
                { "name": "markup-page", "role": "Markup", "depth": 2, "spawnedBy": "ui-lead", "state": "done", "files": ["index.html"] },
                { "name": "dsp-lead", "role": "DSP Lead", "depth": 1, "spawnedBy": "coordinator", "state": "done", "wakeCount": 1 },
                { "name": "synth-core", "role": "Audio Engine", "depth": 2, "spawnedBy": "dsp-lead", "state": "done", "files": ["synth.js"] }
            ],
            "events": [
                { "seq": 1, "sender": "coordinator", "kind": "assign", "text": "@ui-lead Coordinate UI shell", "createdAt": 1700000001 },
                { "seq": 2, "sender": "ui-lead", "kind": "assign", "text": "@theme-tokens Build tokens.css", "createdAt": 1700000002 },
                { "seq": 3, "sender": "theme-tokens", "kind": "post", "text": "@ui-lead [done] Wrote tokens.css", "createdAt": 1700000005 },
                { "seq": 4, "sender": "markup-page", "kind": "post", "text": "@ui-lead [done] Built index.html", "createdAt": 1700000009 },
                { "seq": 5, "sender": "synth-core", "kind": "post", "text": "@dsp-lead [done] Built synth.js", "createdAt": 1700000012 },
                { "seq": 6, "sender": "ui-lead", "kind": "post", "text": "@coordinator [done] UI complete", "createdAt": 1700000015 },
                { "seq": 7, "sender": "dsp-lead", "kind": "post", "text": "@coordinator [done] DSP complete", "createdAt": 1700000018 },
                { "seq": 8, "sender": "coordinator", "kind": "post", "text": "@all Shipped index.html showcase", "broadcast": true, "createdAt": 1700000020 }
            ]
        });
        let detail: SwarmDetailResponse = serde_json::from_value(payload)?;
        let groups = build_thread_groups(&detail);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].lead.name, "ui-lead");
        assert_eq!(groups[0].title, "UI Lead");
        assert_eq!(groups[0].total_count, 3);
        assert_eq!(groups[0].done_count, 3);
        assert_eq!(groups[1].lead.name, "dsp-lead");
        assert_eq!(groups[1].total_count, 2);
        assert_eq!(groups[1].done_count, 2);

        let milestones = extract_progress_milestones(&detail);
        assert!(!milestones.is_empty());
        assert!(milestones.len() <= MAX_MILESTONES);
        let last = milestones.last().ok_or("missing last milestone")?;
        assert_eq!(last.seq, 8);
        assert_eq!(last.done_count, 5);
        assert!(last.has_html);
        assert_eq!(
            find_primary_html(&detail.all_files()).as_deref(),
            Some("index.html")
        );
        Ok(())
    }

    #[test]
    fn caps_large_event_logs_to_eighteen_milestones() -> Result<(), Box<dyn std::error::Error>> {
        let mut events = Vec::new();
        for seq in 1..=35_u64 {
            events.push(json!({
                "seq": seq,
                "sender": format!("worker-{seq}"),
                "kind": "post",
                "text": format!("@coordinator [done] Step {seq} updated app.js"),
                "createdAt": 1700000000_i64 + (seq as i64)
            }));
        }
        let payload = json!({
            "swarm": { "id": "sw-many", "state": "done" },
            "workers": [{ "name": "worker-1", "state": "done" }],
            "events": events
        });
        let detail: SwarmDetailResponse = serde_json::from_value(payload)?;
        let milestones = extract_progress_milestones(&detail);
        assert_eq!(milestones.len(), MAX_MILESTONES);
        assert_eq!(milestones.first().map(|m| m.seq), Some(1));
        assert_eq!(milestones.last().map(|m| m.seq), Some(35));
        Ok(())
    }
}
