use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Deserializer};

mod time;

use super::swarm_files::dedupe_workspace_files;
use crate::conversation::timeline::clean_harness_jargon;
use time::de_timestamp_ms;
pub(super) use time::{format_clock_ms, format_elapsed_ms, parse_iso_ms};

pub(super) const FALLBACK_SWARM_ID: &str = "__conversation_delegation__";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwarmListResponse {
    #[serde(default)]
    pub swarms: Vec<SwarmRunSummary>,
    #[serde(default, alias = "active_swarm_id")]
    pub active_swarm_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwarmRunSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default, alias = "agent_name")]
    pub agent_name: String,
    #[serde(default, alias = "workspace_root")]
    pub workspace_root: String,
    #[serde(default)]
    pub state: String,
    #[serde(default, alias = "worker_count")]
    pub worker_count: usize,
    #[serde(default, alias = "active_count")]
    pub active_count: usize,
    #[serde(default, alias = "event_count")]
    pub event_count: usize,
    #[serde(default, alias = "max_parallel")]
    pub max_parallel: usize,
    #[serde(default, alias = "created_at", deserialize_with = "de_timestamp_ms")]
    pub created_at: i64,
    #[serde(default, alias = "updated_at", deserialize_with = "de_timestamp_ms")]
    pub updated_at: i64,
}

impl SwarmRunSummary {
    pub(super) fn is_running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running") || self.active_count > 0
    }

    pub(super) fn display_title(&self) -> String {
        let title = self.title.trim();
        if !title.is_empty() {
            return title.to_owned();
        }
        let agent = self.coordinator_label();
        if self.worker_count > 0 {
            format!("{agent} · Subagent Swarm ({})", self.worker_count)
        } else {
            format!("{agent} · Swarm")
        }
    }

    pub(super) fn coordinator_label(&self) -> String {
        let name = self.agent_name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        let agent = self.agent.trim();
        if !agent.is_empty() {
            return agent.to_owned();
        }
        "Coordinator".to_owned()
    }

    pub(super) fn status_badge(&self) -> (&'static str, &'static str) {
        match self.state.to_ascii_lowercase().as_str() {
            "running" | "working" => ("Working", "is-info"),
            "done" | "completed" | "succeeded" => ("Completed", "is-success"),
            "blocked" => ("Blocked", "is-warn"),
            "partial" => ("Completed with issues", "is-warn"),
            "failed" | "error" => ("Failed", "is-danger"),
            "stopped" | "cancelled" => ("Stopped", "is-neutral"),
            _ if self.active_count > 0 => ("Working", "is-info"),
            _ => ("Ready", "is-neutral"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwarmDetailResponse {
    #[serde(default)]
    pub swarm: SwarmRunSummary,
    #[serde(default)]
    pub workers: Vec<SwarmWorker>,
    #[serde(default)]
    pub events: Vec<SwarmEvent>,
}

impl SwarmDetailResponse {
    pub(super) fn is_synthetic(&self) -> bool {
        self.swarm.id == FALLBACK_SWARM_ID || self.swarm.id.is_empty()
    }

    pub(super) fn supports_stop(&self) -> bool {
        !self.is_synthetic() && !self.swarm.id.starts_with("delegation-")
    }

    pub(super) fn sorted_events(&self) -> Vec<SwarmEvent> {
        let mut out = self.events.clone();
        out.sort_by_key(|ev| ev.seq);
        out
    }

    pub(super) fn worker_status_counts(&self) -> (usize, usize, usize, usize, usize) {
        let (mut done, mut working, mut blocked, mut failed, mut stopped) = (0, 0, 0, 0, 0);
        for w in &self.workers {
            match w.status_kind() {
                WorkerStatus::Done => done += 1,
                WorkerStatus::Working | WorkerStatus::Waiting => working += 1,
                WorkerStatus::Blocked => blocked += 1,
                WorkerStatus::Failed => failed += 1,
                WorkerStatus::Stopped => stopped += 1,
            }
        }
        (done, working, blocked, failed, stopped)
    }

    pub(super) fn effective_status_badge(&self) -> (&'static str, &'static str) {
        let (label, tone) = self.swarm.status_badge();
        if self.swarm.is_running() || self.workers.is_empty() {
            return (label, tone);
        }
        let (done, working, blocked, failed, stopped) = self.worker_status_counts();
        if working > 0 {
            return ("Working", "is-info");
        }
        if label == "Completed" {
            if done == 0 && failed > 0 {
                return ("Failed", "is-danger");
            }
            if done == 0 && blocked > 0 {
                return ("Blocked", "is-warn");
            }
            if failed > 0 || blocked > 0 || stopped > 0 {
                return ("Completed with issues", "is-warn");
            }
        }
        (label, tone)
    }

    pub(super) fn segment_classes(&self) -> Vec<&'static str> {
        if self.workers.is_empty() {
            return if self.swarm.is_running() {
                vec!["is-working"]
            } else {
                Vec::new()
            };
        }
        let (done, working, blocked, failed, stopped) = self.worker_status_counts();
        let mut out = Vec::with_capacity(self.workers.len());
        out.extend(std::iter::repeat_n("is-done", done));
        out.extend(std::iter::repeat_n("is-working", working));
        out.extend(std::iter::repeat_n("is-warn", blocked));
        out.extend(std::iter::repeat_n("is-danger", failed));
        out.extend(std::iter::repeat_n("is-pending", stopped));
        out
    }

    pub(super) fn progress_text(&self) -> String {
        let total = self.workers.len();
        if total == 0 {
            return if self.swarm.is_running() {
                "Coordinating subagents…".into()
            } else {
                "Ready".into()
            };
        }
        let (done, working, blocked, failed, stopped) = self.worker_status_counts();
        if working > 0 {
            if done > 0 {
                format!("{working} active · {done}/{total} done")
            } else {
                format!("{working} active of {total}")
            }
        } else if failed > 0 {
            format!("{done}/{total} completed · {failed} failed")
        } else if blocked > 0 {
            format!("{done}/{total} completed · {blocked} blocked")
        } else if stopped > 0 {
            format!("{done}/{total} completed · {stopped} stopped")
        } else {
            format!("{done}/{total} completed")
        }
    }

    pub(super) fn participant_keys(&self) -> HashSet<String> {
        let mut known = HashSet::new();
        known.insert("coordinator".to_owned());
        let coord = self.swarm.coordinator_label().trim().to_ascii_lowercase();
        if !coord.is_empty() {
            known.insert(coord);
        }
        for worker in &self.workers {
            let key = worker.name.trim().to_ascii_lowercase();
            if !key.is_empty() {
                known.insert(key);
            }
        }
        for event in &self.events {
            let sender = event.sender.trim().to_ascii_lowercase();
            if !sender.is_empty() {
                known.insert(sender);
            }
        }
        known
    }

    pub(super) fn all_files(&self) -> Vec<String> {
        let iter = self
            .workers
            .iter()
            .flat_map(|worker| worker.files.iter().map(String::as_str))
            .chain(
                self.events
                    .iter()
                    .flat_map(|event| event.files.iter().map(String::as_str)),
            );
        dedupe_workspace_files(iter, &self.swarm.workspace_root, 24)
    }

    pub(super) fn harness_badges(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for worker in &self.workers {
            if let Some(summary) = worker.harness_summary() {
                if seen.insert(summary.clone()) {
                    out.push(summary);
                }
            }
        }
        out
    }

    /// Infer parent worker display names from the earliest non-coordinator `assign`/`spawn` event
    /// mentioning each worker (used as fallback for legacy payloads where `spawnedBy == "coordinator"`).
    pub(super) fn inferred_parent_map(&self) -> HashMap<String, String> {
        let coord_alias = self.swarm.coordinator_label().trim().to_ascii_lowercase();
        let mut map = HashMap::new();
        for ev in self.sorted_events() {
            let kind = ev.kind.trim();
            if !kind.eq_ignore_ascii_case("assign") && !kind.eq_ignore_ascii_case("spawn") {
                continue;
            }
            let raw_sender = ev.sender.trim().trim_start_matches('@');
            let sender_key = raw_sender.to_ascii_lowercase();
            if sender_key.is_empty()
                || sender_key == "coordinator"
                || (!coord_alias.is_empty() && sender_key == coord_alias)
            {
                continue;
            }
            let (mentions, _) = ev.effective_mentions();
            for target in mentions {
                let target_key = target.trim().trim_start_matches('@').to_ascii_lowercase();
                if target_key.is_empty()
                    || target_key == "coordinator"
                    || (!coord_alias.is_empty() && target_key == coord_alias)
                    || target_key == sender_key
                {
                    continue;
                }
                map.entry(target_key).or_insert_with(|| raw_sender.to_owned());
            }
        }
        map
    }

    pub(super) fn peer_parent_for(
        &self,
        worker: &SwarmWorker,
        inferred: &HashMap<String, String>,
    ) -> Option<String> {
        let coord_alias = self.swarm.coordinator_label().trim().to_ascii_lowercase();
        let self_key = worker.name.trim().trim_start_matches('@').to_ascii_lowercase();
        if let Some(parent) = worker.peer_parent() {
            let p_key = parent.to_ascii_lowercase();
            if p_key != self_key && (coord_alias.is_empty() || p_key != coord_alias) {
                return Some(parent.to_owned());
            }
        }
        inferred
            .get(&self_key)
            .filter(|p| !p.eq_ignore_ascii_case(&self_key))
            .cloned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkerStatus {
    Working,
    Waiting,
    Done,
    Blocked,
    Failed,
    Stopped,
}

impl WorkerStatus {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Blocked => "Blocked",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    pub(super) const fn badge_class(self) -> &'static str {
        match self {
            Self::Working => "is-info",
            Self::Waiting | Self::Blocked => "is-warn",
            Self::Done => "is-success",
            Self::Failed => "is-danger",
            Self::Stopped => "is-neutral",
        }
    }

    pub(super) const fn dot_class(self) -> &'static str {
        match self {
            Self::Working => "swarm-status-dot is-working",
            Self::Waiting | Self::Blocked => "swarm-status-dot is-warn",
            Self::Done => "swarm-status-dot is-done",
            Self::Failed => "swarm-status-dot is-failed",
            Self::Stopped => "swarm-status-dot is-stopped",
        }
    }

    pub(super) const fn is_active(self) -> bool {
        matches!(self, Self::Working | Self::Waiting)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwarmWorker {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub brief: Option<String>,
    #[serde(default, alias = "provider_instance")]
    pub provider_instance: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub isolation: Option<String>,
    #[serde(default, alias = "branch_name")]
    pub branch_name: Option<String>,
    #[serde(default, alias = "read_only")]
    pub read_only: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default, alias = "last_read_seq")]
    pub last_read_seq: u64,
    #[serde(default, alias = "last_post_seq")]
    pub last_post_seq: u64,
    #[serde(
        default = "default_coordinator",
        alias = "spawned_by",
        deserialize_with = "de_spawned_by"
    )]
    pub spawned_by: String,
    #[serde(default = "default_depth_one", deserialize_with = "de_depth")]
    pub depth: u32,
    #[serde(default, alias = "wake_count")]
    pub wake_count: u32,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, alias = "created_at", deserialize_with = "de_timestamp_ms")]
    pub created_at: i64,
    #[serde(default, alias = "updated_at", deserialize_with = "de_timestamp_ms")]
    pub updated_at: i64,
}

impl SwarmWorker {
    pub(super) fn status_kind(&self) -> WorkerStatus {
        match self.state.to_ascii_lowercase().as_str() {
            "working" | "running" => WorkerStatus::Working,
            "waiting" | "queued" | "idle" => WorkerStatus::Waiting,
            "done" | "completed" | "succeeded" => WorkerStatus::Done,
            "blocked" => WorkerStatus::Blocked,
            "failed" | "error" => WorkerStatus::Failed,
            "stopped" | "killed" | "cancelled" => WorkerStatus::Stopped,
            _ if self.error.as_deref().is_some_and(|e| !e.trim().is_empty()) => {
                WorkerStatus::Failed
            }
            _ => WorkerStatus::Waiting,
        }
    }

    pub(super) fn harness_summary(&self) -> Option<String> {
        let harness = self.runtime.as_deref().or(self.provider_instance.as_deref());
        let parts: Vec<&str> = [harness, self.model.as_deref(), self.effort.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub(super) fn isolation_label(&self) -> &'static str {
        match self
            .isolation
            .as_deref()
            .map(str::trim)
            .unwrap_or("shared")
            .to_ascii_lowercase()
            .as_str()
        {
            "worktree" | "branch" | "isolated" => "worktree",
            _ => "shared",
        }
    }

    pub(super) fn clean_files(&self, workspace_root: &str) -> Vec<String> {
        dedupe_workspace_files(self.files.iter().map(String::as_str), workspace_root, 12)
    }

    pub(super) fn normalized_spawned_by(&self) -> &str {
        let trimmed = self.spawned_by.trim().trim_start_matches('@');
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("coordinator") {
            "coordinator"
        } else {
            trimmed
        }
    }

    pub(super) fn peer_parent(&self) -> Option<&str> {
        let parent = self.normalized_spawned_by();
        (parent != "coordinator").then_some(parent)
    }
}

fn default_coordinator() -> String {
    "coordinator".to_owned()
}

fn default_depth_one() -> u32 {
    1
}

fn de_spawned_by<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    let trimmed = raw.as_deref().map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        Ok(default_coordinator())
    } else {
        Ok(trimmed.to_owned())
    }
}

fn de_depth<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<u32>::deserialize(deserializer)?;
    Ok(raw.filter(|&d| d > 0).unwrap_or(1))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwarmEvent {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub broadcast: bool,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, alias = "created_at", deserialize_with = "de_timestamp_ms")]
    pub created_at: i64,
}

impl SwarmEvent {
    pub(super) fn clean_text(&self) -> String {
        clean_harness_jargon(&self.text)
    }

    pub(super) fn effective_mentions(&self) -> (Vec<String>, bool) {
        let (parsed, parsed_all) = extract_mentions_from_text(&self.text);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in self.mentions.iter().chain(parsed.iter()) {
            let clean = raw.trim().trim_start_matches('@');
            if clean.is_empty() || clean.eq_ignore_ascii_case("all") {
                continue;
            }
            let key = clean.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(clean.to_owned());
            }
        }
        let is_broadcast = self.broadcast
            || parsed_all
            || self
                .mentions
                .iter()
                .any(|m| m.trim().trim_start_matches('@').eq_ignore_ascii_case("all"));
        (out, is_broadcast)
    }

    pub(super) fn clean_files(&self, workspace_root: &str) -> Vec<String> {
        dedupe_workspace_files(self.files.iter().map(String::as_str), workspace_root, 12)
    }

    pub(super) fn mentions_for_participants(&self, known: &HashSet<String>) -> (Vec<String>, bool) {
        let (raw, is_broadcast) = self.effective_mentions();
        let filtered = raw
            .into_iter()
            .filter(|name| known.contains(&name.to_ascii_lowercase()))
            .collect();
        (filtered, is_broadcast)
    }

    pub(super) fn status_tag(&self) -> Option<(&'static str, &'static str)> {
        let kind = self.kind.trim().to_ascii_lowercase();
        match kind.as_str() {
            "assign" | "brief" | "spawn" => return Some(("brief", "is-info")),
            "done" | "complete" => return Some(("done", "is-success")),
            "failed" | "error" => return Some(("failed", "is-danger")),
            "stopped" | "stop" => return Some(("stopped", "is-neutral")),
            _ => {}
        }
        let mut rest = self.text.trim_start();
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
        let lower = rest.to_ascii_lowercase();
        if lower.starts_with("[done]") {
            Some(("done", "is-success"))
        } else if lower.starts_with("[failed]") {
            Some(("failed", "is-danger"))
        } else if lower.starts_with("[stopped]") {
            Some(("stopped", "is-neutral"))
        } else {
            None
        }
    }
}

pub(super) fn extract_mentions_from_text(text: &str) -> (Vec<String>, bool) {
    let mut mentions = Vec::new();
    let mut seen = HashSet::new();
    let mut broadcast = false;
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'@' {
            let prev_ok = idx == 0
                || !bytes[idx - 1].is_ascii_alphanumeric()
                    && bytes[idx - 1] != b'_'
                    && bytes[idx - 1] != b'-';
            if prev_ok {
                let start = idx + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'-'
                        || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start {
                    let token = &text[start..end];
                    if token.eq_ignore_ascii_case("all") {
                        broadcast = true;
                    } else if seen.insert(token.to_ascii_lowercase()) {
                        mentions.push(token.to_owned());
                    }
                    idx = end;
                    continue;
                }
            }
        }
        idx += 1;
    }
    (mentions, broadcast)
}

#[cfg(test)]
mod tests {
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
    fn parses_peer_delegation_fields_and_infers_legacy_parent(
    ) -> Result<(), Box<dyn std::error::Error>> {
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
            detail.peer_parent_for(&detail.workers[2], &inferred).as_deref(),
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
}
