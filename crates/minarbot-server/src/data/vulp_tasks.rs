//! The work one Chief of Staff conversation handed off (`/api/vulp/tasks`).
//! Every handoff into the same section or thread is a step of one card, so a
//! review that follows an implementation stays with it. What waits for the
//! owner comes from the requests the sidebar lists, never a second rule.

use super::*;
use crate::mcp::{guide, vulp_report};
use axum::http::{header, HeaderValue};
use std::collections::HashMap;

/// Finished cards in a first read; "Show older" asks for more.
const PAGE: usize = 20;
const MAX_LIMIT: usize = 1000;
/// Enough of a reply to cut an excerpt from.
const MAX_RESULTS: usize = 100;

#[allow(clippy::too_many_arguments)]
pub(super) fn route(
    state: &AppState,
    db: &Connection,
    p: &[&str],
    get: bool,
    q: &[(String, String)],
    headers: &HeaderMap,
    forwarded: bool,
    v: &Value,
) -> Result<Response> {
    // These cards answer for this machine's owner, in this machine's chat.
    if forwarded || headers.contains_key("origin") && !origin(state, headers) {
        return Err(error(403, "Origin is not allowed."));
    }
    let value = match p {
        [] if get => list(db, q)?,
        [handoff, "report"] if get && q.is_empty() => report(db, handoff)?,
        ["seen"] if !get => seen(db, v)?,
        _ => return Err(error(405, "Method is not allowed.")),
    };
    let mut response = json_response(200, value);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// What a step is doing, from its turn. `remote` is the state a paired machine
/// last reported for work that still runs there.
fn step_status(
    turn: Option<&str>,
    paused: bool,
    delegated: bool,
    remote: Option<&str>,
    discussing: bool,
) -> &'static str {
    match (remote, turn) {
        (Some("running"), _) => "running",
        (Some("waiting"), _) => "waiting",
        (Some(_), _) => "queued",
        (None, None) => "removed",
        (None, Some("running")) => "running",
        (None, Some("queued")) if delegated => "running",
        (None, Some("queued")) if paused => "paused",
        (None, Some("queued")) => "queued",
        // Others in the section still answer after the first reply.
        (None, Some(_)) if discussing => "running",
        (None, Some("done")) => "done",
        (None, Some("cancelled")) => "cancelled",
        (None, Some("interrupted")) => "interrupted",
        (None, Some(_)) => "failed",
    }
}

fn active(status: &str) -> bool {
    matches!(status, "running" | "waiting" | "queued" | "paused")
}

/// The group a card is listed in. Only a card whose last step succeeded is
/// done; one that failed or was cancelled says so in a group of its own.
fn group(statuses: &[&str], needs_you: bool) -> &'static str {
    let any = |wanted: &[&str]| statuses.iter().any(|status| wanted.contains(status));
    if needs_you || any(&["waiting"]) {
        "needs_you"
    } else if any(&["running"]) {
        "working"
    } else if any(&["queued", "paused"]) {
        "queued"
    } else if statuses.last() == Some(&"done") {
        "done"
    } else {
        "stopped"
    }
}

/// Names one result of a step: a retry that ends again is a new result.
fn result_key(status: &str, finished: Option<i64>) -> Option<String> {
    matches!(status, "done" | "failed" | "interrupted")
        .then(|| format!("{status}:{}", finished.unwrap_or(0)))
}

struct Card {
    id: String,
    /// The latest handoff's row, which names the card.
    row: Value,
    steps: Vec<Value>,
    requests: Vec<Value>,
    group: &'static str,
    updated: i64,
}

fn card_id(row: &Value) -> String {
    match (row["section"].as_str(), row["thread"].as_str()) {
        (Some(section), _) if !section.is_empty() => format!("section:{section}"),
        (_, Some(thread)) if !thread.is_empty() => format!("thread:{thread}"),
        _ => format!("handoff:{}", string(row, "id")),
    }
}

fn discussing(db: &Connection, turn: &str) -> Result<bool> {
    exists(
        db,
        "WITH RECURSIVE tree(id) AS(SELECT turn FROM room_turns WHERE root=?1 UNION SELECT turn FROM room_dispatches WHERE root=?1 UNION SELECT t.id FROM turns t JOIN tree ON t.parent=tree.id) SELECT 1 FROM tree CROSS JOIN turns t ON t.id=tree.id WHERE t.status IN('queued','running')",
        [turn],
    )
}

/// The error of a section discussion that ended without any reply.
fn unanswered(db: &Connection, turn: &str) -> Result<Option<String>> {
    Ok(one(
        db,
        "SELECT coalesce(t.error,'') AS error FROM room_turns r CROSS JOIN turns t ON t.id=r.turn WHERE r.root=?1 AND t.status='failed' AND NOT EXISTS(SELECT 1 FROM room_messages WHERE root=?1 AND kind='reply') LIMIT 1",
        [turn],
    )?
    .map(|row| string(&row, "error").to_owned()))
}

fn step(db: &Connection, row: &Value) -> Result<Value> {
    let target = string(row, "target_turn");
    let turn = row["status"].as_str();
    let remote = if string(row, "agent").contains('@') && matches!(turn, Some("queued" | "running"))
    {
        one(
            db,
            "SELECT status FROM remote_agent_calls WHERE delivery=? AND state IN('intent','sending','sent')",
            [target],
        )?
        .map(|call| string(&call, "status").to_owned())
    } else {
        None
    };
    let ended = turn.is_some_and(|status| !matches!(status, "queued" | "running"));
    let room = ended && !row["section"].is_null();
    let mut status = step_status(
        turn,
        row["paused"] == 1,
        !row["waiting_for"].is_null(),
        remote.as_deref(),
        room && discussing(db, target)?,
    );
    if room && status == "done" && row["silent"] == 1 && unanswered(db, target)?.is_some() {
        status = "failed";
    }
    let finished = row["finished"].as_i64().filter(|_| !active(status));
    let result = result_key(status, finished);
    let agent = [string(row, "agent_name"), string(row, "turn_agent")]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or("Agent");
    Ok(json!({
        "id": row["id"],
        "agent": agent,
        "summary": row["summary"],
        "status": status,
        "created": row["created"],
        "finished": finished.map(|seconds| seconds * 1000),
        "fresh": result.as_deref().is_some_and(|result| result != string(row, "seen")),
        "result": result,
    }))
}

/// The conversation's handoffs, oldest first, grouped into cards.
fn cards(db: &Connection, thread: Option<&str>) -> Result<Vec<Card>> {
    let rows = all(
        db,
        "SELECT h.id,h.project,coalesce(l.name,h.project_name) AS project_name,h.section,coalesce(s.name,h.section_name) AS section_name,
            h.thread,coalesce(th.name,'') AS thread_name,h.agent,h.agent_name,a.name AS turn_agent,h.target_turn,h.summary,h.url,h.created,h.seen,
            t.status,t.paused,t.waiting_for,trim(coalesce(t.reply,''))='' AS silent,
            CASE WHEN t.status IN('done','failed') THEN coalesce(t.attention_finished_at,unixepoch(t.stopped_at)) ELSE unixepoch(t.stopped_at) END AS finished,
            CASE WHEN h.section IS NOT NULL THEN s.channel IS NOT NULL AND coalesce(l.deleted,0)=0
                 WHEN instr(h.agent,'@')>0 THEN 1
                 ELSE th.id IS NOT NULL AND th.deleted=0 END AS reachable
         FROM vulp_handoffs h CROSS JOIN turns c ON c.id=h.turn
         LEFT JOIN turns t ON t.id=h.target_turn
         LEFT JOIN agents a ON a.id=t.agent
         LEFT JOIN threads th ON th.id=h.thread
         LEFT JOIN local_projects l ON l.id=h.project
         LEFT JOIN local_project_sections s ON s.project=h.project AND s.channel=h.section
         WHERE c.agent=? AND c.channel IS NULL AND c.thread IS ?
         ORDER BY h.rowid",
        rusqlite::params![guide::ID, thread],
    )?;
    let mut cards = Vec::<Card>::new();
    let mut by_id = HashMap::<String, usize>::new();
    let mut by_turn = HashMap::<String, (usize, usize)>::new();
    for row in rows {
        let id = card_id(&row);
        let index = *by_id.entry(id.clone()).or_insert(cards.len());
        if index == cards.len() {
            cards.push(Card {
                id,
                row: Value::Null,
                steps: Vec::new(),
                requests: Vec::new(),
                group: "queued",
                updated: 0,
            });
        }
        let place = (index, cards[index].steps.len());
        by_turn.insert(string(&row, "target_turn").to_owned(), place);
        cards[index].steps.push(step(db, &row)?);
        cards[index].row = row;
    }
    if cards.is_empty() {
        return Ok(cards);
    }
    let attention = sidebar::attention(db)?;
    for notice in attention["pending"].as_array().into_iter().flatten() {
        if let Some((index, step)) = asker(db, notice, &by_id, &by_turn)? {
            ask(&mut cards[index].requests, notice);
            if let Some(step) = step.and_then(|step| cards[index].steps.get_mut(step)) {
                if active(string(step, "status")) {
                    step["status"] = json!("waiting");
                }
            }
        }
    }
    for card in &mut cards {
        settle(card);
    }
    Ok(cards)
}

/// The card a request belongs to and the step that asks: the step whose turn
/// asks or led to the turn that does, else only the card of its conversation.
fn asker(
    db: &Connection,
    notice: &Value,
    by_id: &HashMap<String, usize>,
    by_turn: &HashMap<String, (usize, usize)>,
) -> Result<Option<(usize, Option<usize>)>> {
    let ancestors = all(
        db,
        "WITH RECURSIVE up(id) AS(SELECT ?1 UNION SELECT ?2 UNION SELECT t.parent FROM up CROSS JOIN turns t ON t.id=up.id) SELECT id FROM up WHERE id IS NOT NULL",
        [string(notice, "turn"), string(notice, "focus")],
    )?;
    let step = ancestors
        .iter()
        .find_map(|row| by_turn.get(string(row, "id")).copied());
    if let Some((card, step)) = step {
        return Ok(Some((card, Some(step))));
    }
    let conversation = match (notice["channel"].as_str(), notice["thread"].as_str()) {
        (Some(channel), _) => format!("section:{channel}"),
        (None, Some(thread)) => format!("thread:{thread}"),
        (None, None) => String::new(),
    };
    Ok(by_id.get(&conversation).map(|card| (*card, None)))
}

/// Adds a request to its turn's entry; one turn can ask for several things.
fn ask(requests: &mut Vec<Value>, notice: &Value) {
    let asked = format!("{}:{}", string(notice, "kind"), string(notice, "request"));
    let index = requests
        .iter()
        .position(|request| request["turn"] == notice["turn"])
        .unwrap_or_else(|| {
            requests.push(request(notice));
            requests.len() - 1
        });
    if let Some(asks) = requests[index]["asks"].as_array_mut() {
        asks.push(json!(asked));
    }
}

/// What the panel needs to show a turn's requests and answer them there.
fn request(notice: &Value) -> Value {
    let agent = string(notice, "agent");
    let (base, scope, page) = match (notice["channel"].as_str(), notice["thread"].as_str()) {
        (Some(channel), _) => (
            format!("/api/channels/{channel}"),
            format!("channel:{channel}"),
            format!("/rooms/{channel}"),
        ),
        (None, Some(thread)) => (
            format!("/api/threads/{thread}"),
            format!("thread:{thread}"),
            format!("/agents/{agent}/conversations/{thread}"),
        ),
        (None, None) => (
            format!("/api/agents/{agent}"),
            agent.to_owned(),
            format!("/agents/{agent}"),
        ),
    };
    json!({
        "turn": notice["turn"],
        "focus": notice["focus"],
        "asks": [],
        "base": base,
        "scope": scope,
        "url": format!("{page}?focus={}", string(notice, "focus")),
    })
}

/// Decides a card's group and time once its steps and requests are known.
fn settle(card: &mut Card) {
    let statuses = card
        .steps
        .iter()
        .map(|step| string(step, "status"))
        .collect::<Vec<_>>();
    card.group = group(&statuses, !card.requests.is_empty());
    card.updated = card
        .steps
        .iter()
        .filter_map(|step| step["finished"].as_i64().or(step["created"].as_i64()))
        .max()
        .unwrap_or(0);
}

/// The one state a card shows: that of its working step, else of its last.
fn card_status(card: &Card) -> &str {
    if card.group == "needs_you" {
        return "waiting";
    }
    let statuses = || card.steps.iter().rev().map(|step| string(step, "status"));
    statuses()
        .find(|status| *status == "running")
        .or_else(|| statuses().find(|status| active(status)))
        .or_else(|| statuses().next())
        .unwrap_or("queued")
}

fn finished(card: &Card) -> bool {
    matches!(card.group, "done" | "stopped")
}

fn list(db: &Connection, q: &[(String, String)]) -> Result<Value> {
    if q.iter()
        .any(|(key, _)| !matches!(key.as_str(), "thread" | "limit"))
    {
        return Err(error(400, "Invalid task parameters."));
    }
    let thread = param(q, "thread");
    if thread.is_some_and(|id| !uuid(id)) {
        return Err(error(400, "Invalid conversation."));
    }
    let limit = match param(q, "limit") {
        None => PAGE,
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|limit| (1..=MAX_LIMIT).contains(limit))
            .ok_or_else(|| error(400, "Invalid task limit."))?,
    };
    if !table(db, "vulp_handoffs")? {
        return Ok(json!({"cards": [], "needsYou": 0, "older": false}));
    }
    let (mut ended, mut open): (Vec<_>, Vec<_>) =
        cards(db, thread)?.into_iter().partition(finished);
    open.sort_by_key(|card| std::cmp::Reverse(card.updated));
    ended.sort_by_key(|card| std::cmp::Reverse(card.updated));
    let older = ended.len() > limit;
    ended.truncate(limit);
    let needs_you = open.iter().filter(|card| card.group == "needs_you").count();
    let cards = open
        .iter()
        .chain(&ended)
        .map(|card| public(db, card))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"cards": cards, "needsYou": needs_you, "older": older}))
}

fn public(db: &Connection, card: &Card) -> Result<Value> {
    let row = &card.row;
    let title = [
        string(row, "section_name"),
        string(row, "thread_name"),
        string(row, "summary"),
    ]
    .into_iter()
    .find(|name| !name.trim().is_empty())
    .unwrap_or("Task");
    let excerpt = if finished(card) {
        let outcome = outcome(db, string(row, "target_turn"))?;
        let text = if card.group == "done" {
            string(&outcome, "reply")
        } else {
            string(&outcome, "error")
        };
        vulp_report::excerpt(text)
    } else {
        String::new()
    };
    Ok(json!({
        "id": card.id,
        "title": title,
        "project": row["project_name"],
        "group": card.group,
        "status": card_status(card),
        "updated": card.updated,
        "url": (row["reachable"] == 1).then(|| row["url"].clone()),
        "steps": card.steps,
        "requests": card.requests,
        "excerpt": excerpt,
    }))
}

/// A step's reply and error. A section discussion answers through its members.
fn outcome(db: &Connection, turn: &str) -> Result<Value> {
    let mut outcome = one(
        db,
        "SELECT coalesce(reply,'') AS reply,coalesce(error,'') AS error FROM turns WHERE id=?",
        [turn],
    )?
    .unwrap_or_else(|| json!({"reply": "", "error": ""}));
    if string(&outcome, "reply").trim().is_empty() {
        let replies = all(
            db,
            "SELECT coalesce(a.name,'Agent') AS name,m.text FROM room_messages m LEFT JOIN agents a ON a.id=m.agent WHERE m.root=? AND m.kind='reply' ORDER BY m.seq",
            [turn],
        )?;
        outcome["reply"] = json!(replies
            .iter()
            .map(|row| format!("**{}**\n\n{}", string(row, "name"), string(row, "text")))
            .collect::<Vec<_>>()
            .join("\n\n"));
    }
    if string(&outcome, "reply").is_empty() && string(&outcome, "error").is_empty() {
        if let Some(reason) = unanswered(db, turn)? {
            outcome["error"] = json!(reason);
        }
    }
    Ok(outcome)
}

fn report(db: &Connection, handoff: &str) -> Result<Value> {
    let row = if table(db, "vulp_handoffs")? {
        one(
            db,
            "SELECT section,thread,agent,target_turn FROM vulp_handoffs WHERE id=?",
            [handoff],
        )?
    } else {
        None
    }
    .ok_or_else(|| error(404, "Task not found."))?;
    let turn = string(&row, "target_turn");
    let mut report = outcome(db, turn)?;
    report["files"] = history::generated(db, turn)?;
    // Where the report's file links lead. A paired machine keeps its own.
    report["base"] = json!(match (row["section"].as_str(), row["thread"].as_str()) {
        (Some(section), _) => format!("/api/channels/{section}"),
        (None, Some(thread)) if !string(&row, "agent").contains('@') =>
            format!("/api/threads/{thread}"),
        _ => String::new(),
    });
    Ok(report)
}

/// Records which results the owner opened. A result that arrived meanwhile has
/// another key and stays new.
fn seen(db: &Connection, v: &Value) -> Result<Value> {
    let results = v["results"]
        .as_array()
        .filter(|results| (1..=MAX_RESULTS).contains(&results.len()))
        .ok_or_else(|| error(400, "Name the results that were opened."))?;
    for item in results {
        let (handoff, result) = (string(item, "handoff"), string(item, "result"));
        if !uuid(handoff) || result.is_empty() || result.len() > 40 {
            return Err(error(400, "Invalid result."));
        }
        db.execute(
            "UPDATE vulp_handoffs SET seen=?1 WHERE id=?2 AND seen<>?1",
            [result, handoff],
        )?;
    }
    Ok(json!({"ok": true}))
}

#[cfg(test)]
#[path = "vulp_tasks_tests.rs"]
mod tests;
