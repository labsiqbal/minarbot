use std::collections::HashMap;

use super::swarm_files::{clean_task_brief, extract_files_from_exchange};
pub(super) use super::swarm_files::{compact_line, file_basename};
use crate::conversation::{protocol, routes, timeline::clean_harness_jargon, Turn};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(super) struct AgentDirectory {
    #[serde(default)]
    pub agents: Vec<AgentMeta>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(super) struct AgentMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

pub(super) const SWARM_ICON: &str = r#"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="5" r="2.5"/><circle cx="5.5" cy="18" r="2.5"/><circle cx="18.5" cy="18" r="2.5"/><path d="M10.7 7.2 6.8 15.8"/><path d="M13.3 7.2 17.2 15.8"/><path d="M8 18h8"/></svg>"#;

const HUE_CLASSES: &[&str] = &[
    "is-indigo",
    "is-teal",
    "is-amber",
    "is-rose",
    "is-emerald",
    "is-sky",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExchangeState {
    Working,
    NeedsApproval,
    Done,
    Failed,
    Stopped,
}

impl ExchangeState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::NeedsApproval => "Needs approval",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    pub(super) const fn badge_class(self) -> &'static str {
        match self {
            Self::Working => "is-info",
            Self::NeedsApproval => "is-warn",
            Self::Done => "is-success",
            Self::Failed => "is-danger",
            Self::Stopped => "is-neutral",
        }
    }

    pub(super) const fn is_working(self) -> bool {
        matches!(self, Self::Working)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ExchangeItem {
    pub id: String,
    pub name: String,
    pub agent_id: Option<String>,
    pub role: Option<String>,
    pub model: Option<String>,
    pub task: Option<String>,
    pub reply: Option<String>,
    pub error: Option<String>,
    pub state: ExchangeState,
    pub needs_you: bool,
    pub delivery_agent: Option<String>,
    pub delivery_thread: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub files: Vec<String>,
    pub swarm_id: Option<String>,
    pub swarm_worker_count: usize,
    pub swarm_active_count: usize,
    pub swarm_event_count: usize,
    pub swarm_state: Option<String>,
}

impl ExchangeItem {
    pub(super) fn href(&self, page: impl Fn(&str) -> String) -> Option<String> {
        let (agent, thread) = self
            .delivery_agent
            .as_deref()
            .zip(self.delivery_thread.as_deref())
            .filter(|(agent, thread)| protocol::id(agent) && protocol::id(thread))?;
        Some(page(&format!("/agents/{agent}/conversations/{thread}")))
    }

    pub(super) fn display_text(&self) -> Option<&str> {
        self.reply.as_deref().or(self.error.as_deref())
    }

    pub(super) fn has_internal_swarm(&self) -> bool {
        self.swarm_id.is_some() || self.swarm_worker_count > 0
    }

    pub(super) fn swarm_badge_label(&self) -> Option<String> {
        if !self.has_internal_swarm() {
            return None;
        }
        let running = self
            .swarm_state
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("running"));
        if self.swarm_active_count > 0 && running {
            Some(format!("Swarm · {} working", self.swarm_active_count))
        } else if self.swarm_worker_count > 0 {
            let noun = if self.swarm_worker_count == 1 {
                "subagent"
            } else {
                "subagents"
            };
            Some(format!("Swarm · {} {noun}", self.swarm_worker_count))
        } else {
            Some("Swarm".to_owned())
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SwarmSummary {
    pub total: usize,
    pub done: usize,
    pub working: usize,
    pub failed: usize,
    pub needs_approval: usize,
    pub stopped: usize,
}

impl SwarmSummary {
    pub(super) fn from_items(items: &[ExchangeItem]) -> Self {
        let mut out = Self {
            total: items.len(),
            ..Self::default()
        };
        for item in items {
            match item.state {
                ExchangeState::Done => out.done += 1,
                ExchangeState::Working => out.working += 1,
                ExchangeState::Failed => out.failed += 1,
                ExchangeState::NeedsApproval => out.needs_approval += 1,
                ExchangeState::Stopped => out.stopped += 1,
            }
        }
        out
    }

    pub(super) fn progress_text(&self, turn_active: bool) -> String {
        if self.total == 0 {
            return if turn_active {
                "Coordinating swarm…".into()
            } else {
                "Ready".into()
            };
        }
        if self.needs_approval > 0 {
            if self.done > 0 {
                format!(
                    "{} needs approval · {}/{} done",
                    self.needs_approval, self.done, self.total
                )
            } else {
                format!("{} needs approval", self.needs_approval)
            }
        } else if self.working > 0 {
            if self.done > 0 {
                format!("{} working · {} done", self.working, self.done)
            } else {
                format!("{} working", self.working)
            }
        } else if self.failed > 0 {
            format!(
                "{} / {} completed · {} failed",
                self.done, self.total, self.failed
            )
        } else if self.stopped > 0 {
            format!(
                "{} / {} completed · {} stopped",
                self.done, self.total, self.stopped
            )
        } else {
            format!("{} / {} completed", self.done, self.total)
        }
    }

    pub(super) fn overall_status(&self, lead_active: bool) -> (&'static str, &'static str) {
        if self.needs_approval > 0 {
            ("Needs approval", "is-warn")
        } else if self.working > 0 || lead_active {
            ("Working", "is-info")
        } else if self.failed > 0 {
            ("Attention", "is-danger")
        } else if self.total > 0 {
            ("Completed", "is-success")
        } else {
            ("Ready", "is-neutral")
        }
    }

    /// Returns one CSS class per task segment for CSP-safe flex progress bars
    /// (zero inline style attributes).
    pub(super) fn segment_classes(&self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(self.total);
        out.extend(std::iter::repeat_n("is-done", self.done));
        out.extend(std::iter::repeat_n("is-working", self.working));
        out.extend(std::iter::repeat_n("is-warn", self.needs_approval));
        out.extend(std::iter::repeat_n("is-danger", self.failed));
        out.extend(std::iter::repeat_n("is-pending", self.stopped));
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RosterEntry {
    pub key: String,
    pub name: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub is_lead: bool,
    pub state: ExchangeState,
    pub needs_you: bool,
    pub task_count: usize,
    pub done_count: usize,
    pub latest_task: Option<String>,
    pub delivery_agent: Option<String>,
    pub delivery_thread: Option<String>,
}

impl RosterEntry {
    pub(super) fn href(&self, page: impl Fn(&str) -> String) -> Option<String> {
        let (agent, thread) = self
            .delivery_agent
            .as_deref()
            .zip(self.delivery_thread.as_deref())
            .filter(|(agent, thread)| protocol::id(agent) && protocol::id(thread))?;
        Some(page(&format!("/agents/{agent}/conversations/{thread}")))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SwarmWave {
    pub turn_id: String,
    pub goal: String,
    pub is_swarm: bool,
    pub created: String,
    pub active: bool,
    pub items: Vec<ExchangeItem>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SwarmSnapshot {
    pub has_swarm: bool,
    pub goal: String,
    pub lead_active: bool,
    pub summary: SwarmSummary,
    pub roster: Vec<RosterEntry>,
    pub waves: Vec<SwarmWave>,
}

impl SwarmSnapshot {
    pub(super) fn build(
        turns: &[Turn],
        lead_agent: Option<&routes::Agent>,
        fallback_name: &str,
        directory: &[AgentMeta],
    ) -> Self {
        let by_id: HashMap<&str, &AgentMeta> = directory
            .iter()
            .map(|agent| (agent.id.as_str(), agent))
            .collect();
        let by_name: HashMap<String, &AgentMeta> = directory
            .iter()
            .map(|agent| (agent.name.to_ascii_lowercase(), agent))
            .collect();

        let mut waves = Vec::new();
        let mut all_items = Vec::new();
        let mut has_swarm = false;
        let mut lead_active = false;
        let mut latest_goal = String::new();

        for turn in turns {
            let prompt_is_swarm = is_swarm_prompt(&turn.text);
            let raw_exchanges = turn_exchanges(turn);
            if !prompt_is_swarm && raw_exchanges.is_empty() {
                continue;
            }
            has_swarm = true;
            if turn.active() {
                lead_active = true;
            }
            let goal = if prompt_is_swarm {
                let stripped = strip_swarm_prefix(&turn.text);
                if stripped.is_empty() {
                    "Swarm orchestration".into()
                } else {
                    stripped
                }
            } else {
                compact_line(&turn.text, 180)
            };
            if !goal.is_empty() {
                latest_goal = goal.clone();
            }
            let mut items = Vec::with_capacity(raw_exchanges.len());
            for value in &raw_exchanges {
                let mut item = parse_exchange(value, true);
                let matched = item
                    .agent_id
                    .as_deref()
                    .and_then(|id| by_id.get(id).copied())
                    .or_else(|| by_name.get(&item.name.to_ascii_lowercase()).copied());
                if let Some(agent) = matched {
                    if item.role.is_none() {
                        item.role = agent
                            .role
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                    }
                    if item.model.is_none() {
                        item.model = agent
                            .model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                    }
                }
                all_items.push(item.clone());
                items.push(item);
            }
            waves.push(SwarmWave {
                turn_id: turn.id.clone(),
                goal,
                is_swarm: prompt_is_swarm,
                created: turn.created.clone(),
                active: turn.active(),
                items,
            });
        }

        let summary = SwarmSummary::from_items(&all_items);
        let mut roster = Vec::new();
        if has_swarm {
            let lead_name = lead_agent
                .map(|agent| agent.name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(fallback_name);
            let lead_role = lead_agent
                .and_then(|agent| agent.role.as_deref())
                .map(str::trim)
                .filter(|role| !role.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| "Coordinator".into());
            let lead_model = lead_agent
                .and_then(|agent| agent.model.as_deref())
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_owned);
            let lead_state = if summary.needs_approval > 0 {
                ExchangeState::NeedsApproval
            } else if lead_active || summary.working > 0 {
                ExchangeState::Working
            } else if summary.failed > 0 && summary.done == 0 {
                ExchangeState::Failed
            } else {
                ExchangeState::Done
            };
            roster.push(RosterEntry {
                key: format!(
                    "lead:{}",
                    lead_agent.map_or("coordinator", |agent| agent.id.as_str())
                ),
                name: lead_name.to_owned(),
                role: Some(lead_role),
                model: lead_model,
                is_lead: true,
                state: lead_state,
                needs_you: false,
                task_count: summary.total,
                done_count: summary.done,
                latest_task: (!latest_goal.is_empty()).then(|| compact_line(&latest_goal, 120)),
                delivery_agent: None,
                delivery_thread: None,
            });
        }

        let mut specialist_index: HashMap<String, usize> = HashMap::new();
        for item in &all_items {
            let key = item
                .agent_id
                .clone()
                .unwrap_or_else(|| item.name.to_ascii_lowercase());
            if let Some(&idx) = specialist_index.get(&key) {
                let entry = &mut roster[idx];
                entry.task_count += 1;
                if item.state == ExchangeState::Done {
                    entry.done_count += 1;
                }
                if item.needs_you {
                    entry.needs_you = true;
                }
                entry.state = match (entry.state, item.state) {
                    (ExchangeState::NeedsApproval, _) | (_, ExchangeState::NeedsApproval) => {
                        ExchangeState::NeedsApproval
                    }
                    (ExchangeState::Working, _) | (_, ExchangeState::Working) => {
                        ExchangeState::Working
                    }
                    // When no active task is running or awaiting approval, use
                    // the agent's latest task outcome (so a retried agent that
                    // later succeeded shows Done rather than stale Failed).
                    (_, latest) => latest,
                };
                if item.role.is_some() && entry.role.is_none() {
                    entry.role = item.role.clone();
                }
                if item.model.is_some() && entry.model.is_none() {
                    entry.model = item.model.clone();
                }
                if item.task.is_some() {
                    entry.latest_task = item.task.clone();
                }
                if item.delivery_agent.is_some() && item.delivery_thread.is_some() {
                    entry.delivery_agent = item.delivery_agent.clone();
                    entry.delivery_thread = item.delivery_thread.clone();
                }
            } else {
                specialist_index.insert(key.clone(), roster.len());
                roster.push(RosterEntry {
                    key,
                    name: item.name.clone(),
                    role: item.role.clone(),
                    model: item.model.clone(),
                    is_lead: false,
                    state: item.state,
                    needs_you: item.needs_you,
                    task_count: 1,
                    done_count: usize::from(item.state == ExchangeState::Done),
                    latest_task: item.task.clone(),
                    delivery_agent: item.delivery_agent.clone(),
                    delivery_thread: item.delivery_thread.clone(),
                });
            }
        }

        Self {
            has_swarm,
            goal: latest_goal,
            lead_active,
            summary,
            roster,
            waves,
        }
    }

    pub(super) fn tab_badge(&self) -> Option<(usize, &'static str)> {
        if self.summary.needs_approval > 0 {
            Some((self.summary.needs_approval, "is-warn"))
        } else if self.summary.working > 0 {
            Some((self.summary.working, "is-info"))
        } else if !self.roster.is_empty() {
            Some((self.roster.len(), "is-neutral"))
        } else {
            None
        }
    }
}

/// The prompt after a leading `/swarm` command, or `None` when it does not start with one.
fn swarm_rest(text: &str) -> Option<&str> {
    crate::text::strip_prefix_ignore_ascii_case(text.trim_start(), "/swarm")
        .filter(|rest| rest.chars().next().is_none_or(char::is_whitespace))
}

pub(super) fn is_swarm_prompt(text: &str) -> bool {
    swarm_rest(text).is_some()
}

pub(super) fn strip_swarm_prefix(text: &str) -> String {
    swarm_rest(text).unwrap_or(text).trim().to_owned()
}

pub(super) fn turn_exchanges(turn: &Turn) -> Vec<Value> {
    let mut values = turn.exchanges.clone();
    for reply in &turn.received {
        if !values.iter().any(|value| value["id"] == reply["id"]) {
            values.push(reply.clone());
        }
    }
    values
}

pub(super) fn parse_exchange(value: &Value, include_text_mentions: bool) -> ExchangeItem {
    let id = value["id"].as_str().unwrap_or_default().to_owned();
    let name = value["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Agent")
        .to_owned();
    let delivery_agent = value["deliveryAgent"]
        .as_str()
        .or_else(|| value["agent"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let agent_id = value["agent"]
        .as_str()
        .or_else(|| value["deliveryAgent"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let delivery_thread = value["deliveryThread"]
        .as_str()
        .or_else(|| value["thread"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let role = value["role"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let model = value["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let task = value["task"]
        .as_str()
        .or_else(|| value["prompt"].as_str())
        .map(clean_task_brief)
        .map(|s| clean_harness_jargon(&s))
        .filter(|s| !s.is_empty());
    let error = value["error"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(clean_harness_jargon);
    let reply = value["reply"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(clean_harness_jargon);
    let needs_you = value["needsYou"].as_bool().unwrap_or(false)
        || value["needs_you"].as_bool().unwrap_or(false)
        || value["needs_you"].as_u64().is_some_and(|n| n > 0);
    let status = value["status"].as_str().unwrap_or_default();
    let state = if needs_you {
        ExchangeState::NeedsApproval
    } else {
        match status {
            "done" | "completed" | "succeeded" => ExchangeState::Done,
            "blocked" => ExchangeState::NeedsApproval,
            "failed" | "error" => ExchangeState::Failed,
            "running" | "queued" | "waiting" => ExchangeState::Working,
            "cancelled" | "interrupted" | "uncertain" => ExchangeState::Stopped,
            _ if error.is_some() => ExchangeState::Failed,
            _ if reply.is_some() => ExchangeState::Done,
            _ => ExchangeState::Working,
        }
    };
    let started_at = value["startedAt"]
        .as_str()
        .or_else(|| value["created"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let updated_at = value["updatedAt"]
        .as_str()
        .or_else(|| value["finished"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let files = extract_files_from_exchange(value, include_text_mentions);
    let swarm_id = value["swarmId"]
        .as_str()
        .or_else(|| value["swarm_id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let swarm_worker_count = value["swarmWorkerCount"]
        .as_u64()
        .or_else(|| value["swarm_worker_count"].as_u64())
        .unwrap_or(0) as usize;
    let swarm_active_count = value["swarmActiveCount"]
        .as_u64()
        .or_else(|| value["swarm_active_count"].as_u64())
        .unwrap_or(0) as usize;
    let swarm_event_count = value["swarmEventCount"]
        .as_u64()
        .or_else(|| value["swarm_event_count"].as_u64())
        .unwrap_or(0) as usize;
    let swarm_state = value["swarmState"]
        .as_str()
        .or_else(|| value["swarm_state"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    ExchangeItem {
        id,
        name,
        agent_id,
        role,
        model,
        task,
        reply,
        error,
        state,
        needs_you,
        delivery_agent,
        delivery_thread,
        started_at,
        updated_at,
        files,
        swarm_id,
        swarm_worker_count,
        swarm_active_count,
        swarm_event_count,
        swarm_state,
    }
}

pub(super) fn avatar_initial(name: &str) -> String {
    name.trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".into())
}

pub(super) fn avatar_hue_class(seed: &str) -> &'static str {
    let hash = seed.bytes().fold(0_usize, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as usize)
    });
    HUE_CLASSES[hash % HUE_CLASSES.len()]
}

#[cfg(test)]
mod tests {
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
}
