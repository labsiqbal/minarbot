use std::collections::HashSet;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::swarm_files::dedupe_workspace_files;
use crate::conversation::timeline::clean_harness_jargon;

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

    pub(super) fn segment_classes(&self) -> Vec<&'static str> {
        if self.workers.is_empty() {
            return if self.swarm.is_running() {
                vec!["is-working"]
            } else {
                Vec::new()
            };
        }
        let mut done = 0_usize;
        let mut working = 0_usize;
        let mut failed = 0_usize;
        let mut stopped = 0_usize;
        for worker in &self.workers {
            match worker.status_kind() {
                WorkerStatus::Done => done += 1,
                WorkerStatus::Working | WorkerStatus::Waiting => working += 1,
                WorkerStatus::Failed => failed += 1,
                WorkerStatus::Stopped => stopped += 1,
            }
        }
        let mut out = Vec::with_capacity(self.workers.len());
        out.extend(std::iter::repeat_n("is-done", done));
        out.extend(std::iter::repeat_n("is-working", working));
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
        let mut done = 0_usize;
        let mut working = 0_usize;
        let mut failed = 0_usize;
        let mut stopped = 0_usize;
        for w in &self.workers {
            match w.status_kind() {
                WorkerStatus::Done => done += 1,
                WorkerStatus::Working | WorkerStatus::Waiting => working += 1,
                WorkerStatus::Failed => failed += 1,
                WorkerStatus::Stopped => stopped += 1,
            }
        }
        if working > 0 {
            if done > 0 {
                format!("{working} active · {done}/{total} done")
            } else {
                format!("{working} active of {total}")
            }
        } else if failed > 0 {
            format!("{done}/{total} completed · {failed} failed")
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkerStatus {
    Working,
    Waiting,
    Done,
    Failed,
    Stopped,
}

impl WorkerStatus {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    pub(super) const fn badge_class(self) -> &'static str {
        match self {
            Self::Working => "is-info",
            Self::Waiting => "is-warn",
            Self::Done => "is-success",
            Self::Failed => "is-danger",
            Self::Stopped => "is-neutral",
        }
    }

    pub(super) const fn dot_class(self) -> &'static str {
        match self {
            Self::Working => "swarm-status-dot is-working",
            Self::Waiting => "swarm-status-dot is-warn",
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
            "failed" | "error" => WorkerStatus::Failed,
            "stopped" | "killed" | "cancelled" => WorkerStatus::Stopped,
            _ if self.error.as_deref().is_some_and(|e| !e.trim().is_empty()) => {
                WorkerStatus::Failed
            }
            _ => WorkerStatus::Waiting,
        }
    }

    pub(super) fn harness_summary(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        let harness = self
            .runtime
            .as_deref()
            .or(self.provider_instance.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(h) = harness {
            parts.push(h.to_owned());
        }
        if let Some(model) = self.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(model.to_owned());
        }
        if let Some(effort) = self
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(effort.to_owned());
        }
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

pub(super) fn normalize_timestamp_ms(raw: i64) -> i64 {
    if raw == 0 {
        0
    } else if raw.abs() > 1_000_000_000_000 {
        raw
    } else {
        raw.saturating_mul(1000)
    }
}

fn de_timestamp_ms<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = opt else {
        return Ok(0);
    };
    if let Some(n) = value.as_i64() {
        return Ok(normalize_timestamp_ms(n));
    }
    if let Some(n) = value.as_u64() {
        return Ok(normalize_timestamp_ms(n.min(i64::MAX as u64) as i64));
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() {
            return Ok(normalize_timestamp_ms(f as i64));
        }
    }
    if let Some(raw) = value.as_str() {
        let trimmed = raw.trim();
        if let Ok(parsed) = trimmed.parse::<i64>() {
            return Ok(normalize_timestamp_ms(parsed));
        }
        return Ok(parse_iso_ms(trimmed).unwrap_or(0));
    }
    Ok(0)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn parse_iso_ms(raw: &str) -> Option<i64> {
    let parsed = js_sys::Date::parse(raw);
    parsed.is_finite().then_some(parsed as i64)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn parse_iso_ms(raw: &str) -> Option<i64> {
    // Minimal RFC3339 parser for native unit tests (YYYY-MM-DDTHH:MM:SSZ).
    let (date, rest) = raw.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time = rest.trim_end_matches('Z').split('.').next()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    let days = (year - 1970) * 365 + (month - 1) * 30 + (day - 1);
    Some(((days * 86_400) + hour * 3600 + min * 60 + sec) * 1000)
}

pub(super) fn format_clock_ms(ms: i64) -> String {
    let norm = normalize_timestamp_ms(ms);
    if norm <= 0 {
        return "--:--".into();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(norm as f64));
        let h24 = date.get_hours();
        let mins = date.get_minutes();
        let (h12, suffix) = match h24 {
            0 => (12, "AM"),
            1..=11 => (h24, "AM"),
            12 => (12, "PM"),
            _ => (h24 - 12, "PM"),
        };
        format!("{h12}:{mins:02} {suffix}")
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let total_secs = (norm / 1000).rem_euclid(86_400);
        let h24 = (total_secs / 3600) as u32;
        let mins = ((total_secs % 3600) / 60) as u32;
        let (h12, suffix) = match h24 {
            0 => (12, "AM"),
            1..=11 => (h24, "AM"),
            12 => (12, "PM"),
            _ => (h24 - 12, "PM"),
        };
        format!("{h12}:{mins:02} {suffix}")
    }
}

pub(super) fn format_elapsed_ms(delta_ms: i64) -> String {
    let secs = (delta_ms.max(0)) / 1000;
    if secs < 60 {
        format!("+{secs}s")
    } else if secs < 3600 {
        format!("+{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("+{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_seconds_and_milliseconds_and_formats_elapsed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_timestamp_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(normalize_timestamp_ms(1_700_000_000_123), 1_700_000_000_123);
        assert_eq!(format_elapsed_ms(0), "+0s");
        assert_eq!(format_elapsed_ms(14_500), "+14s");
        assert_eq!(format_elapsed_ms(78_000), "+1m 18s");
        assert_eq!(format_elapsed_ms(3_840_000), "+1h 04m");
        Ok(())
    }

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
        let (mentions, broadcast) = detail.events[0].effective_mentions();
        assert_eq!(mentions, vec!["design-tokens"]);
        assert!(broadcast);
        assert_eq!(detail.events[0].status_tag(), Some(("brief", "is-info")));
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
}
