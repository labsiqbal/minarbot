//! Builds an interleaved turn timeline: collapsible work groups alternating
//! with inline commentary blocks and the final reply.

use super::{Activity, Turn};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TimelineStep {
    pub id: String,
    pub title: String,
    pub summary: Option<String>,
    pub state: Option<&'static str>,
    pub started: Option<String>,
    pub finished: Option<String>,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct WorkGroup {
    pub id: String,
    pub steps: Vec<TimelineStep>,
    pub started: Option<String>,
    pub finished: Option<String>,
    pub live: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CommentaryBlock {
    pub id: String,
    pub text: String,
    pub streaming: bool,
    pub is_final: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum TimelineBlock {
    Work(WorkGroup),
    Commentary(CommentaryBlock),
}

impl TimelineBlock {
    pub(super) fn key(&self) -> String {
        match self {
            Self::Work(group) => format!("work:{}", group.id),
            Self::Commentary(commentary) => format!("text:{}", commentary.id),
        }
    }
}

#[derive(Clone)]
struct StepMeta<'a> {
    id: &'a str,
    bare_name: &'a str,
    title: String,
    summary: Option<String>,
    state: Option<&'a str>,
    started: Option<String>,
    finished: Option<String>,
    failed: bool,
    used: bool,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn non_empty_str(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

fn hidden(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let joined = |first: &str, second: &str| {
        lower.strip_prefix(first).is_some_and(|rest| {
            let rest = rest.strip_prefix([' ', '_', '-']).unwrap_or(rest);
            rest == second
        })
    };
    matches!(lower.as_str(), "reasoning" | "plan")
        || ["user", "agent", "assistant"]
            .iter()
            .any(|first| joined(first, "message"))
        || joined("context", "compaction")
        || joined("verification", "reminder")
}

fn bare_name(name: &str) -> &str {
    name.strip_prefix("mcp__minarbot__").unwrap_or(name)
}

pub(super) fn step_title(name: &str) -> String {
    if name.starts_with('/') || ["commandExecution", "exec_command", "Bash", "bash"].contains(&name)
    {
        return "Run shell".into();
    }
    if ["fileChange", "apply_patch", "Edit", "MultiEdit"].contains(&name) {
        return "Edit files".into();
    }
    let known = match name {
        "WebSearch" | "webSearch" => Some("Search web"),
        "imageView" => Some("View image"),
        "imageGeneration" => Some("Generate image"),
        "collabAgentToolCall" => Some("Coordinate with agent"),
        "dynamicToolCall" | "mcpToolCall" => Some("Call tool"),
        _ => None,
    };
    if let Some(title) = known {
        return title.into();
    }
    let mut words = String::with_capacity(name.len() + 4);
    let mut previous = None::<char>;
    for ch in name.chars() {
        if previous.is_some_and(|last| last.is_ascii_lowercase()) && ch.is_ascii_uppercase() {
            words.push(' ');
        }
        words.push(ch);
        previous = Some(ch);
    }
    super::work_log::tool_title(&words)
}

fn step_state(state: Option<&str>, turn_status: &str) -> &'static str {
    match state.unwrap_or_default() {
        "completed" | "done" | "received" | "succeeded" => "Completed",
        "failed" | "error" | "uncertain" => "Failed",
        "declined" | "denied" | "rejected" => "Declined",
        "waiting" | "waiting_for_user" | "approval" | "paused" => "Waiting",
        "interrupted" | "aborted" => "Interrupted",
        "cancelled" | "canceled" | "closed" => "Stopped",
        state => match turn_status {
            "failed" => "Failed",
            "interrupted" => "Interrupted",
            "cancelled" => "Stopped",
            _ if matches!(state, "running" | "in_progress" | "inProgress") => "Running",
            _ => "Pending",
        },
    }
}

fn collect_meta<'a>(values: &'a [Value], use_custom_title: bool) -> Vec<StepMeta<'a>> {
    let mut list: Vec<StepMeta<'a>> = Vec::new();
    for value in values {
        let Some(id) = value["id"].as_str() else {
            continue;
        };
        let Some(name) = value["name"].as_str() else {
            continue;
        };
        if hidden(name) || id == "verification-reminder" {
            continue;
        }
        let title = if use_custom_title {
            non_empty_str(&value["title"])
                .map(str::to_owned)
                .unwrap_or_else(|| step_title(name))
        } else {
            step_title(name)
        };
        let entry = StepMeta {
            id,
            bare_name: bare_name(name),
            title,
            summary: non_empty_str(&value["summary"]).map(str::to_owned),
            state: non_empty_str(&value["state"]),
            started: non_empty_str(&value["started"]).map(str::to_owned),
            finished: non_empty_str(&value["finished"]).map(str::to_owned),
            failed: truthy(&value["failed"]),
            used: false,
        };
        if let Some(existing) = list.iter_mut().find(|item| item.id == id) {
            *existing = entry;
        } else {
            list.push(entry);
        }
    }
    list
}

fn take_meta<'a>(
    harness: &mut [StepMeta<'a>],
    tools: &mut [StepMeta<'a>],
    step_id: &str,
    raw_name: &str,
) -> (Option<StepMeta<'a>>, Option<StepMeta<'a>>) {
    let h = harness
        .iter_mut()
        .find(|item| !item.used && item.id == step_id)
        .map(|item| {
            item.used = true;
            item.clone()
        });
    let bare = bare_name(raw_name);
    let t_idx = tools
        .iter()
        .position(|item| !item.used && item.id == step_id)
        .or_else(|| {
            tools
                .iter()
                .position(|item| !item.used && item.bare_name == bare)
        });
    let t = t_idx.map(|idx| {
        tools[idx].used = true;
        tools[idx].clone()
    });
    (h, t)
}

fn parse_ms(ts: Option<&str>) -> Option<f64> {
    let ts = ts.filter(|s| !s.is_empty())?;
    #[cfg(target_arch = "wasm32")]
    {
        let ms = js_sys::Date::parse(ts);
        return ms.is_finite().then_some(ms);
    }
    #[cfg(not(target_arch = "wasm32"))]
    parse_iso_utc_ms(ts)
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_iso_utc_ms(ts: &str) -> Option<f64> {
    let ts = ts.trim();
    let (date, rest) = ts.split_once('T')?;
    let mut dp = date.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: i64 = dp.next()?.parse().ok()?;
    let day: i64 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_part = rest.strip_suffix('Z').or_else(|| rest.strip_suffix("+00:00"))?;
    let (hms, frac) = match time_part.split_once('.') {
        Some((h, f)) => (h, f),
        None => (time_part, ""),
    };
    let mut tp = hms.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp.next()?.parse().ok()?;
    if tp.next().is_some() || !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        let mut padded = frac.chars().take(3).collect::<String>();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded.parse().ok()?
    };
    // Howard Hinnant's civil-from-days inverse for UTC epoch seconds.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total_ms = ((days * 86_400 + hour * 3_600 + min * 60 + sec) * 1000) + ms;
    Some(total_ms as f64)
}

fn earlier_ts(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ms(Some(&a)), parse_ms(Some(&b))) {
            (Some(am), Some(bm)) if bm < am => Some(b),
            _ => Some(a),
        },
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn later_ts(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ms(Some(&a)), parse_ms(Some(&b))) {
            (Some(am), Some(bm)) if bm > am => Some(b),
            _ => Some(a),
        },
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn first_turn_start(activity: &Activity) -> Option<String> {
    activity
        .started_at
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| activity.calls.first().map(|call| call.created.clone()))
}

fn push_step(group: &mut WorkGroup, step: TimelineStep) {
    group.started = earlier_ts(group.started.take(), step.started.clone());
    if let Some(existing) = group.steps.iter_mut().find(|item| item.id == step.id) {
        *existing = step;
    } else {
        group.steps.push(step);
    }
}

fn finish_group(
    group: &mut WorkGroup,
    fallback_finished: Option<String>,
    turn_live: bool,
    has_trailing_content: bool,
) {
    let step_finished = group
        .steps
        .iter()
        .filter_map(|step| step.finished.clone())
        .fold(None, |acc, ts| later_ts(acc, Some(ts)));
    if !has_trailing_content && turn_live {
        group.live = true;
        group.finished = None;
    } else {
        group.live = false;
        group.finished = step_finished.or(fallback_finished);
    }
}

fn append_note_step(
    blocks: &mut [TimelineBlock],
    current_work: &mut Option<WorkGroup>,
    id: &str,
    title: String,
    turn: &Turn,
    prev_text_finished: &Option<String>,
) {
    let step = TimelineStep {
        id: id.to_owned(),
        title,
        summary: None,
        state: None,
        started: None,
        finished: None,
        failed: false,
    };
    if let Some(group) = current_work.as_mut() {
        push_step(group, step);
        return;
    }
    if let Some(TimelineBlock::Work(group)) = blocks.last_mut() {
        push_step(group, step);
        return;
    }
    let started = if blocks.is_empty() {
        first_turn_start(&turn.activity).or_else(|| Some(turn.created.clone()))
    } else {
        prev_text_finished.clone()
    };
    *current_work = Some(WorkGroup {
        id: format!("work-{id}"),
        steps: vec![step],
        started,
        finished: None,
        live: false,
    });
}

/// Builds the ordered timeline of work groups and inline commentary for `turn`.
pub(super) fn build(turn: &Turn) -> Vec<TimelineBlock> {
    if turn
        .room
        .as_ref()
        .is_some_and(|room| room["root"] == turn.id)
    {
        return Vec::new();
    }

    let mut harness_meta = collect_meta(&turn.activity.harness, false);
    let mut tool_meta = collect_meta(&turn.activity.tools, true);

    let mut blocks: Vec<TimelineBlock> = Vec::new();
    let mut current_work: Option<WorkGroup> = None;
    let mut prev_text_finished: Option<String> = None;
    let mut partial_consumed = false;

    let partial = turn.partial.as_ref().filter(|p| {
        (turn.streaming() || turn.status == "cancelled") && !p.text.is_empty()
    });

    for segment in &turn.activity.stream {
        if segment.finished != 0 {
            continue;
        }
        if segment.kind == "tool" {
            let step_id = segment.id.strip_prefix("tool-").unwrap_or(&segment.id);
            if hidden(&segment.text) || step_id == "verification-reminder" {
                continue;
            }
            let (h, t) = take_meta(&mut harness_meta, &mut tool_meta, step_id, &segment.text);
            let failed = h.as_ref().is_some_and(|m| m.failed)
                || t.as_ref().is_some_and(|m| m.failed);
            let raw_state = if failed {
                Some("failed")
            } else {
                h.as_ref()
                    .and_then(|m| m.state)
                    .or_else(|| segment.state.as_deref().filter(|s| !s.is_empty()))
                    .or_else(|| t.as_ref().and_then(|m| m.state))
                    .or(Some("completed"))
            };
            let title = t
                .as_ref()
                .map(|m| m.title.clone())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| step_title(&segment.text));
            let summary = h
                .as_ref()
                .and_then(|m| m.summary.clone())
                .or_else(|| t.as_ref().and_then(|m| m.summary.clone()));
            let started = h
                .as_ref()
                .and_then(|m| m.started.clone())
                .or_else(|| t.as_ref().and_then(|m| m.started.clone()))
                .or_else(|| segment.started.clone());
            let finished = h
                .as_ref()
                .and_then(|m| m.finished.clone())
                .or_else(|| t.as_ref().and_then(|m| m.finished.clone()))
                .or_else(|| {
                    let st = step_state(raw_state, &turn.status);
                    (!matches!(st, "Running" | "Pending" | "Waiting"))
                        .then(|| segment.finished_at.clone())
                        .flatten()
                });
            let step = TimelineStep {
                id: step_id.to_owned(),
                title,
                summary,
                state: Some(step_state(raw_state, &turn.status)),
                started: started.clone(),
                finished,
                failed,
            };

            if current_work.is_none() {
                let group_start = if blocks.is_empty() {
                    earlier_ts(
                        first_turn_start(&turn.activity),
                        started.or_else(|| segment.started.clone()),
                    )
                } else {
                    earlier_ts(prev_text_finished.clone(), started)
                };
                current_work = Some(WorkGroup {
                    id: format!("work-{step_id}"),
                    steps: Vec::new(),
                    started: group_start,
                    finished: None,
                    live: false,
                });
            }
            if let Some(group) = current_work.as_mut() {
                push_step(group, step);
            }
        } else if segment.kind == "text" {
            let is_live_partial = partial.is_some_and(|p| {
                p.seq == segment.seq && p.segment.as_deref() == Some(segment.id.as_str())
            });
            let text = if is_live_partial {
                partial_consumed = true;
                partial.map(|p| p.text.clone()).unwrap_or_default()
            } else {
                segment.text.clone()
            };
            if text.is_empty() {
                continue;
            }
            if let Some(mut group) = current_work.take() {
                finish_group(&mut group, segment.started.clone(), false, true);
                blocks.push(TimelineBlock::Work(group));
            }
            let block_id = format!("seg-{}-{}", segment.seq, segment.id);
            let streaming = is_live_partial && turn.streaming() && turn.reply.is_none();
            if let Some(TimelineBlock::Commentary(last)) = blocks
                .last_mut()
                .filter(|b| matches!(b, TimelineBlock::Commentary(c) if c.id == block_id))
            {
                last.text = text;
                last.streaming = streaming;
            } else {
                blocks.push(TimelineBlock::Commentary(CommentaryBlock {
                    id: block_id,
                    text,
                    streaming,
                    is_final: false,
                }));
            }
            prev_text_finished = segment
                .finished_at
                .clone()
                .or_else(|| segment.started.clone());
        }
    }

    // Append any unconsumed harness/tool steps that were recorded outside stream segments.
    for meta in harness_meta.into_iter().chain(tool_meta).filter(|m| !m.used) {
        let state = if meta.failed {
            Some("failed")
        } else {
            meta.state.or(Some("completed"))
        };
        let step = TimelineStep {
            id: meta.id.to_owned(),
            title: meta.title,
            summary: meta.summary,
            state: Some(step_state(state, &turn.status)),
            started: meta.started.clone(),
            finished: meta.finished.clone(),
            failed: meta.failed,
        };
        if let Some(group) = current_work.as_mut() {
            push_step(group, step);
        } else if let Some(TimelineBlock::Work(group)) = blocks.last_mut() {
            push_step(group, step);
        } else {
            let group_start = if blocks.is_empty() {
                earlier_ts(first_turn_start(&turn.activity), meta.started)
            } else {
                earlier_ts(prev_text_finished.clone(), meta.started)
            };
            let mut group = WorkGroup {
                id: format!("work-{}", meta.id),
                steps: Vec::new(),
                started: group_start,
                finished: None,
                live: false,
            };
            push_step(&mut group, step);
            current_work = Some(group);
        }
    }

    // Include routing, fallback model, and coordination metadata when present.
    if turn.room.is_none() {
        if let Some(routing) = turn.routing.as_deref() {
            let label = match routing {
                "pending" => "Selecting recipient".into(),
                "clarify" => "Requested routing clarification".into(),
                "none" => "No task needed".into(),
                "released" => "Waiting for an available recipient".into(),
                _ => format!(
                    "Recipient selected: {}",
                    turn.agent_name.as_deref().unwrap_or("Agent")
                ),
            };
            append_note_step(
                &mut blocks,
                &mut current_work,
                "routing",
                label,
                turn,
                &prev_text_finished,
            );
        } else if turn.recipient.is_some() {
            append_note_step(
                &mut blocks,
                &mut current_work,
                "recipient",
                format!(
                    "Recipient selected: {}",
                    turn.agent_name.as_deref().unwrap_or("Agent")
                ),
                turn,
                &prev_text_finished,
            );
        }
    }
    if let Some(model) = turn
        .activity
        .fallback_model
        .as_deref()
        .filter(|m| !m.is_empty())
    {
        append_note_step(
            &mut blocks,
            &mut current_work,
            "fallback-model",
            format!("Fallback model used: {model}"),
            turn,
            &prev_text_finished,
        );
    }
    for (idx, action) in turn.coordination.iter().enumerate() {
        let owner = action["owner_name"].as_str().unwrap_or("Agent");
        let target = action["target_name"].as_str().unwrap_or("Agent");
        let verb = if action["kind"] == "delegate_task" {
            "delegated to"
        } else {
            "transferred to"
        };
        append_note_step(
            &mut blocks,
            &mut current_work,
            &format!("coord-{idx}"),
            format!("{owner} {verb} {target}"),
            turn,
            &prev_text_finished,
        );
    }

    if let Some(mut group) = current_work.take() {
        let has_partial = partial.is_some() && !partial_consumed;
        let has_reply = turn.reply.is_some();
        let fallback_end = if turn.status == "cancelled" {
            turn.activity.stopped_at.clone()
        } else {
            turn.activity
                .calls
                .last()
                .and_then(|call| call.finished.clone())
        };
        finish_group(
            &mut group,
            fallback_end,
            turn.live_activity(),
            has_partial || has_reply,
        );
        blocks.push(TimelineBlock::Work(group));
    } else if let Some(TimelineBlock::Work(group)) = blocks.last_mut() {
        let has_partial = partial.is_some() && !partial_consumed;
        let has_reply = turn.reply.is_some();
        let fallback_end = if turn.status == "cancelled" {
            turn.activity.stopped_at.clone()
        } else {
            turn.activity
                .calls
                .last()
                .and_then(|call| call.finished.clone())
        };
        finish_group(
            group,
            fallback_end,
            turn.live_activity(),
            has_partial || has_reply,
        );
    }

    if let Some(partial) = partial.filter(|_| !partial_consumed) {
        let seg_id = partial.segment.as_deref().unwrap_or("partial");
        blocks.push(TimelineBlock::Commentary(CommentaryBlock {
            id: format!("seg-{}-{seg_id}", partial.seq),
            text: partial.text.clone(),
            streaming: turn.streaming() && turn.reply.is_none(),
            is_final: false,
        }));
    }

    if let Some(reply) = turn.reply.as_ref() {
        let matched = matches!(
            blocks.last(),
            Some(TimelineBlock::Commentary(last)) if last.text.trim() == reply.trim()
        );
        if matched {
            if let Some(TimelineBlock::Commentary(last)) = blocks.last_mut() {
                last.text = reply.clone();
                last.streaming = false;
                last.is_final = true;
            }
        } else if !reply.is_empty() {
            blocks.push(TimelineBlock::Commentary(CommentaryBlock {
                id: "reply-final".into(),
                text: reply.clone(),
                streaming: false,
                is_final: true,
            }));
        }
    } else if let Some(TimelineBlock::Commentary(last)) = blocks.last_mut() {
        last.is_final = true;
    }

    blocks
}

pub(super) fn format_duration_ms(elapsed_ms: f64) -> Option<String> {
    if !elapsed_ms.is_finite() {
        return None;
    }
    let seconds = (elapsed_ms / 1000.0).max(0.0).floor() as u64;
    Some(match seconds {
        0 => "<1s".to_owned(),
        1..=59 => format!("{seconds}s"),
        60..=3599 => {
            let mins = seconds / 60;
            let rem = seconds % 60;
            if rem == 0 {
                format!("{mins}m")
            } else {
                format!("{mins}m {rem}s")
            }
        }
        _ => format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60),
    })
}

/// Human-readable summary label for a collapsible work group.
pub(super) fn group_label(turn: &Turn, group: &WorkGroup, is_last: bool, now: f64) -> String {
    if is_last && turn.active() && turn.waiting_for_answer() {
        return "Waiting for your answer".into();
    }
    if is_last && turn.active() && turn.paused != 0 {
        return "Paused".into();
    }
    if group.live && turn.live_activity() {
        if let Some(summary) = group
            .steps
            .last()
            .and_then(|step| step.summary.as_deref())
        {
            return format!("{summary}…");
        }
        let elapsed = parse_ms(group.started.as_deref()).and_then(|s| format_duration_ms(now - s));
        return elapsed.map_or_else(|| "Working…".into(), |d| format!("Working… {d}"));
    }

    let failed_or_stopped = is_last
        && matches!(
            turn.status.as_str(),
            "cancelled" | "failed" | "interrupted"
        );
    if !failed_or_stopped && group.steps.len() == 1 {
        if let Some(summary) = group.steps[0].summary.as_deref() {
            let verb = match group.steps[0].state {
                Some("Failed") => "failed",
                Some("Declined") => "declined",
                Some("Stopped") => "stopped",
                Some("Interrupted") => "interrupted",
                _ => "finished",
            };
            return format!("{summary} {verb}");
        }
    }

    let duration = parse_ms(group.started.as_deref())
        .zip(parse_ms(group.finished.as_deref()))
        .and_then(|(start, end)| format_duration_ms(end - start));

    let (short, long) = if failed_or_stopped {
        match turn.status.as_str() {
            "cancelled" => ("Stopped", "Stopped after"),
            "failed" => ("Failed", "Failed after"),
            "interrupted" => ("Interrupted", "Interrupted after"),
            _ => ("Worked", "Worked for"),
        }
    } else {
        ("Worked", "Worked for")
    };

    duration.map_or_else(|| short.into(), |time| format!("{long} {time}"))
}

#[cfg(test)]
mod tests;
