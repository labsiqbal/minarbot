use super::{guide, Result};
use crate::{
    data::{self, all, iso, one, string, transaction},
    AppState,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const MAX_EXCERPT_CHARS: usize = 640;
const MIN_LINE_STOP_CHARS: usize = 180;
const MAX_WAKE_CHAIN: i64 = 6;
pub(super) const WAKE_ORIGIN: &str = "vulp-handoff";

/// Demotes ATX markdown headings (`# ...` through `###### ...`) to bold lines so
/// handoff reports keep visual hierarchy without giant headings or literal `###`.
fn normalize_line(line: &str) -> String {
    let trimmed = line.trim_end();
    let indent_len = trimmed.len() - trimmed.trim_start().len();
    let rest = &trimmed[indent_len..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let after = &rest[hashes..];
        if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
            let heading = after.trim().trim_end_matches('#').trim();
            if heading.is_empty() {
                return String::new();
            }
            if heading.starts_with("**") && heading.ends_with("**") && heading.len() > 4 {
                return heading.to_owned();
            }
            return format!("**{heading}**");
        }
    }
    trimmed.to_owned()
}

/// Splits a single line into atomic inline chunks so truncation never slices
/// through a markdown link `[label](url)` or inline code `` `code` ``.
fn inline_chunks(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut chunks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            chunks.push(&line[start..i]);
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            if bytes[i] == b'[' {
                if let Some(end_link) = scan_markdown_link(line, i) {
                    i = end_link;
                    continue;
                }
            } else if bytes[i] == b'`' {
                if let Some(end_code) = scan_inline_code(line, i) {
                    i = end_code;
                    continue;
                }
            }
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
        chunks.push(&line[start..i]);
    }
    chunks
}

fn scan_markdown_link(s: &str, start: usize) -> Option<usize> {
    let rest = &s[start + 1..];
    let close_bracket = rest.find(']')?;
    let after_bracket = start + 1 + close_bracket + 1;
    if s.as_bytes().get(after_bracket) != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    for (offset, ch) in s[after_bracket..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(after_bracket + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn scan_inline_code(s: &str, start: usize) -> Option<usize> {
    let ticks = s[start..].bytes().take_while(|&b| b == b'`').count();
    let body_start = start + ticks;
    let marker = &s[start..body_start];
    let pos = s[body_start..].find(marker)?;
    Some(body_start + pos + ticks)
}

fn link_label_only(chunk: &str) -> Option<&str> {
    if !chunk.starts_with('[') || !chunk.ends_with(')') {
        return None;
    }
    let end = scan_markdown_link(chunk, 0)?;
    if end != chunk.len() {
        return None;
    }
    let close_bracket = chunk[1..].find(']')?;
    let label = chunk[1..1 + close_bracket].trim();
    (!label.is_empty()).then_some(label)
}

fn close_unbalanced_bold(text: &mut String) {
    if text.matches("**").count() % 2 == 1 {
        if let Some(trimmed) = text.strip_suffix("**") {
            *text = trimmed.trim_end().to_owned();
        } else {
            text.push_str("**");
        }
    }
}

fn truncate_line_markdown(line: &str, budget: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let limit = budget.saturating_sub(1);
    for chunk in inline_chunks(line) {
        let chunk_chars = chunk.chars().count();
        if count + chunk_chars <= limit {
            out.push_str(chunk);
            count += chunk_chars;
            continue;
        }
        if let Some(label) = link_label_only(chunk) {
            if count + label.chars().count() <= limit {
                out.push_str(label);
            }
        }
        break;
    }
    let mut trimmed = out.trim_end().to_owned();
    if trimmed.is_empty() && limit > 0 {
        // Single indivisible non-link token longer than budget: trim cleanly by char.
        let fallback = link_label_only(line.trim()).unwrap_or_else(|| line.trim());
        trimmed = fallback.chars().take(limit).collect();
    }
    close_unbalanced_bold(&mut trimmed);
    trimmed.push('…');
    trimmed
}

fn excerpt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for raw_line in normalized.lines() {
        if raw_line.trim().is_empty() {
            if !lines.is_empty() && blank_run == 0 {
                lines.push(String::new());
            }
            blank_run += 1;
        } else {
            blank_run = 0;
            lines.push(normalize_line(raw_line));
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    let mut chars_used = 0usize;
    let mut truncated = false;
    let mut in_fence = false;

    for (idx, line) in lines.iter().enumerate() {
        let is_fence = line.trim_start().starts_with("```");
        let sep = if idx == 0 { 0 } else { 1 };
        let line_chars = line.chars().count();
        if chars_used + sep + line_chars <= MAX_EXCERPT_CHARS {
            if idx > 0 {
                out.push('\n');
                chars_used += 1;
            }
            out.push_str(line);
            chars_used += line_chars;
            if is_fence {
                in_fence = !in_fence;
            }
            continue;
        }

        truncated = true;
        if is_fence {
            break;
        }
        let remaining = MAX_EXCERPT_CHARS.saturating_sub(chars_used + sep);
        if chars_used < MIN_LINE_STOP_CHARS && remaining >= 24 && !line.is_empty() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&truncate_line_markdown(line, remaining));
            if in_fence {
                out.push_str("\n```");
            }
            return out;
        }
        break;
    }

    while out.ends_with('\n') {
        out.pop();
    }
    if in_fence {
        out.push_str("\n```");
    }
    if truncated {
        if out.is_empty() {
            out = truncate_line_markdown(&lines[0], MAX_EXCERPT_CHARS);
        } else if !out.ends_with('…') {
            out.push_str("\n\n…");
        }
    }
    out
}

pub(crate) fn workspace_activity(state: &AppState, db: &Connection) -> Result<Value> {
    let active_turns = all(
        db,
        "SELECT t.id,t.agent,a.name AS agentName,t.status,t.paused,t.channel,t.thread,t.created
         FROM turns t JOIN agents a ON a.id=t.agent
         WHERE t.agent<>? AND (t.status IN ('queued','running') OR t.paused=1)
         ORDER BY t.rowid DESC LIMIT 30",
        [guide::ID],
    )?;
    let projects = all(
        db,
        "SELECT id,name,description FROM local_projects WHERE deleted=0 AND archived=0 ORDER BY updated DESC,rowid DESC LIMIT 20",
        [],
    )?
    .into_iter()
    .map(|mut p| {
        let pid = string(&p, "id").to_owned();
        p["sections"] = json!(all(
            db,
            "SELECT channel AS id,name FROM local_project_sections WHERE project=? AND archived=0 ORDER BY position,channel",
            [&pid],
        )?);
        p["members"] = json!(all(
            db,
            "SELECT m.agent,a.name,m.write FROM local_project_members m JOIN agents a ON a.id=m.agent WHERE m.project=? ORDER BY m.rowid",
            [&pid],
        )?);
        Ok(p)
    })
    .collect::<Result<Vec<_>>>()?;

    let active_swarms = if data::table(db, "swarm_runs")? {
        all(
            db,
            "SELECT id,agent,title,goal,state FROM swarm_runs ORDER BY updated_at DESC LIMIT 10",
            [],
        )?
    } else {
        Vec::new()
    };
    let recent_errors = all(
        db,
        "SELECT t.id,t.agent,a.name AS agentName,t.error,t.created
         FROM turns t JOIN agents a ON a.id=t.agent
         WHERE t.status='failed' ORDER BY t.rowid DESC LIMIT 10",
        [],
    )?;
    let visible_agents = all(
        db,
        "SELECT a.id FROM agents a LEFT JOIN agent_visibility v ON v.agent=a.id WHERE a.id<>? AND coalesce(v.hidden,0)=0",
        [guide::ID],
    )?;
    let running_computers = visible_agents
        .iter()
        .filter(|a| state.computer.get(string(a, "id")).ok().flatten().is_some())
        .count();
    let recent_completed = recent_completed(db)?;
    Ok(json!({
        "activeTurns": active_turns,
        "recentCompleted": recent_completed,
        "projects": projects,
        "activeSwarms": active_swarms,
        "runningComputersCount": running_computers,
        "recentErrors": recent_errors,
    }))
}

/// Recent completed or failed Vulp handoffs so Vulp never has to guess specialist status.
pub(crate) fn recent_completed(db: &Connection) -> Result<Vec<Value>> {
    if !data::table(db, "vulp_handoffs")? {
        return Ok(Vec::new());
    }
    let rows = all(
        db,
        "SELECT h.id,h.kind,h.project,h.project_name AS projectName,h.section,h.section_name AS sectionName,
                h.thread,h.agent,h.agent_name AS agentName,h.target_turn AS targetTurn,h.summary,h.url,
                t.status,t.error,t.reply,t.stopped_at AS stoppedAt
         FROM vulp_handoffs h
         JOIN turns t ON t.id=h.target_turn
         WHERE t.status IN ('done','failed','cancelled')
         ORDER BY coalesce(t.stopped_at, t.created) DESC, h.rowid DESC
         LIMIT 10",
        [],
    )?;
    Ok(rows
        .into_iter()
        .map(|mut row| {
            let reply_text = row["reply"].as_str().unwrap_or("");
            row["replyExcerpt"] = json!(excerpt(reply_text));
            if let Some(obj) = row.as_object_mut() {
                obj.remove("reply");
            }
            row
        })
        .collect())
}

/// Post a zero-token status report back into Vulp's main chat when a dispatched
/// handoff finishes (`done`) or fails (`failed`), or queue a wake follow-up turn
/// when the handoff opted into `wake_on_complete=1` and the parent turn already ended.
/// Idempotent via `reported=0 -> 1` and bounded by `MAX_WAKE_CHAIN`.
pub(crate) fn notify_outcome(state: &AppState, target_turn_id: &str) {
    let Ok(guard) = state.database.lock() else {
        return;
    };
    let db = &guard.connection;
    let now = state.config.now();
    let _ = notify_outcome_in_db(db, now, target_turn_id);
    // A fast specialist may have returned before the dispatching turn finished.
    if let Ok(pending) = all(
        db,
        "SELECT target_turn FROM vulp_handoffs WHERE turn=? AND wake_on_complete=1 AND reported=0",
        [target_turn_id],
    ) {
        for row in pending {
            let _ = notify_outcome_in_db(db, now, string(&row, "target_turn"));
        }
    }
}

fn should_wake_vulp(db: &Connection, parent_turn: &str, wake_on_complete: bool) -> Result<bool> {
    if !wake_on_complete || parent_turn.is_empty() {
        return Ok(false);
    }
    let Some(parent) = one(
        db,
        "SELECT status,paused FROM turns WHERE id=?",
        [parent_turn],
    )?
    else {
        return Ok(false);
    };
    if parent["paused"] == 1
        || !matches!(string(&parent, "status"), "done" | "failed" | "cancelled")
    {
        return Ok(false);
    }
    let wake_depth: i64 = db.query_row(
        "WITH RECURSIVE chain(id,parent,origin) AS (
             SELECT id,parent,origin FROM turns WHERE id=?
             UNION ALL
             SELECT t.id,t.parent,t.origin FROM turns t JOIN chain c ON t.id=c.parent
         )
         SELECT count(*) FROM chain WHERE origin=?",
        params![parent_turn, WAKE_ORIGIN],
        |r| r.get(0),
    )?;
    Ok(wake_depth < MAX_WAKE_CHAIN)
}

pub(crate) fn notify_outcome_in_db(
    db: &Connection,
    now: i64,
    target_turn_id: &str,
) -> Result<bool> {
    if target_turn_id.is_empty() || !data::table(db, "vulp_handoffs")? {
        return Ok(false);
    }
    let mut lookup_turn = target_turn_id.to_owned();
    let handoff = match one(
        db,
        "SELECT id,turn,kind,project_name,section_name,agent_name,summary,url,wake_on_complete
         FROM vulp_handoffs WHERE target_turn=? AND reported=0",
        [&lookup_turn],
    )? {
        Some(row) => row,
        None => {
            if data::table(db, "room_turns")? {
                if let Some(root) = one(
                    db,
                    "SELECT root FROM room_turns WHERE turn=?",
                    [target_turn_id],
                )?
                .and_then(|r| r["root"].as_str().map(str::to_owned))
                {
                    lookup_turn = root;
                }
            }
            let Some(row) = one(
                db,
                "SELECT id,turn,kind,project_name,section_name,agent_name,summary,url,wake_on_complete
                 FROM vulp_handoffs WHERE target_turn=? AND reported=0",
                [&lookup_turn],
            )?
            else {
                return Ok(false);
            };
            row
        }
    };
    let Some(target) = one(
        db,
        "SELECT agent,status,paused,reply,error FROM turns WHERE id=?",
        [&lookup_turn],
    )?
    else {
        return Ok(false);
    };
    if target["agent"] == guide::ID || target["paused"] == 1 {
        return Ok(false);
    }
    let status = string(&target, "status");
    if !matches!(status, "done" | "failed") {
        return Ok(false);
    }
    let handoff_id = string(&handoff, "id").to_owned();
    let parent_turn = string(&handoff, "turn").to_owned();
    let wake_requested = handoff["wake_on_complete"] == 1;
    if wake_requested && data::exists(db,
        "SELECT 1 FROM vulp_followups f JOIN turns p ON p.id=? WHERE f.handoff=? AND p.status='running'",
        [&parent_turn, &handoff_id])? {
        return Ok(false);
    }
    let project_name = string(&handoff, "project_name");
    let section_name = string(&handoff, "section_name");
    let agent_name = string(&handoff, "agent_name");
    let summary = string(&handoff, "summary");
    let url = string(&handoff, "url");

    let destination = match (
        project_name.is_empty(),
        section_name.is_empty(),
        agent_name.is_empty(),
    ) {
        (false, false, false) => format!("{project_name} / #{section_name} ({agent_name})"),
        (false, false, true) => format!("{project_name} / #{section_name}"),
        (false, true, false) => format!("{project_name} · {agent_name}"),
        (_, _, false) => agent_name.to_owned(),
        _ => "Handoff".to_owned(),
    };
    let headline = if status == "done" {
        format!("**Handoff completed** — {destination}")
    } else {
        format!("**Handoff failed** — {destination}")
    };
    let detail = if status == "done" {
        let reply = excerpt(target["reply"].as_str().unwrap_or(""));
        if reply.is_empty() {
            format!("Task finished: {summary}")
        } else {
            reply
        }
    } else {
        let err = excerpt(target["error"].as_str().unwrap_or(""));
        if err.is_empty() {
            format!("Task failed: {summary}")
        } else {
            format!("Error: {err}")
        }
    };
    let link_label = if project_name.is_empty() {
        "Open thread"
    } else {
        "Open section in Project"
    };
    let report = if url.is_empty() {
        format!("{headline}\n\n{detail}")
    } else {
        format!("{headline}\n\n{detail}\n\n[{link_label}]({url})")
    };

    let timestamp = iso(db, now)?;
    let report_id = ::uuid::Uuid::new_v4().to_string();
    let inserted = transaction(db, || {
        let claimed = db.execute(
            "UPDATE vulp_handoffs SET reported=1 WHERE id=? AND reported=0",
            [handoff_id.as_str()],
        )?;
        if claimed != 1 {
            return Ok(false);
        }
        if !data::exists(db, "SELECT 1 FROM agents WHERE id=?", [guide::ID])? {
            return Ok(false);
        }
        if should_wake_vulp(db, &parent_turn, wake_requested)? {
            let wake_text = format!(
                "{report}\n\nContinue any remaining follow-up steps you promised the owner (such as handing off to QA), or give the owner a concise final summary if no further handoffs are needed."
            );
            db.execute(
                "INSERT INTO turns(id,agent,parent,origin,text,status,created)
                 VALUES(?,?,?,?,?,'queued',?)",
                params![
                    report_id,
                    guide::ID,
                    parent_turn,
                    WAKE_ORIGIN,
                    wake_text,
                    timestamp
                ],
            )?;
            db.execute(
                "UPDATE vulp_followups SET wake=? WHERE handoff=?",
                [&report_id, &handoff_id],
            )?;
        } else {
            db.execute(
                "INSERT INTO turns(id,agent,text,reply,status,created,stopped_at)
                 VALUES(?,?,'',?,'done',?,?)",
                params![report_id, guide::ID, report, timestamp, timestamp],
            )?;
        }
        Ok(true)
    })?;
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::vulp_handoff;

    fn fixture_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '', instructions TEXT NOT NULL DEFAULT '', provider_instance TEXT NOT NULL DEFAULT '', model_options TEXT NOT NULL DEFAULT '{}', web_access INTEGER NOT NULL DEFAULT 1) STRICT;
             CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, agent TEXT NOT NULL, parent TEXT, origin TEXT, text TEXT NOT NULL, reply TEXT, status TEXT NOT NULL, error TEXT, created TEXT NOT NULL, stopped_at TEXT, paused INTEGER NOT NULL DEFAULT 0) STRICT;
             INSERT INTO agents(id,name) VALUES ('00000000-0000-4000-8000-000000000005','Vulp'),('agent-1','Arka');
             INSERT INTO turns(id,agent,text,status,created) VALUES ('vulp-turn','00000000-0000-4000-8000-000000000005','Build hero','done','2026-12-11T00:00:00Z');
             INSERT INTO turns(id,agent,text,reply,status,created,stopped_at) VALUES ('child-done','agent-1','Build hero','Created index.html with Three.js scene.','done','2026-12-11T00:00:01Z','2026-12-11T00:00:05Z');
             INSERT INTO turns(id,agent,text,error,status,created,stopped_at) VALUES ('child-fail','agent-1','Deploy','Provider rate limit reached.','failed','2026-12-11T00:00:02Z','2026-12-11T00:00:06Z');",
        )?;
        vulp_handoff::initialize(&db)?;
        db.execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created)
             VALUES ('h-done','vulp-turn','req-1','project_section','p1','Kopi Senja','s1','Hero Section','agent-1','Arka','child-done','Build hero','/rooms/s1',1000)",
            [],
        )?;
        db.execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created)
             VALUES ('h-fail','vulp-turn','req-2','project_section','p1','Kopi Senja','s2','Deploy','agent-1','Arka','child-fail','Deploy site','/rooms/s2',1001)",
            [],
        )?;
        Ok(db)
    }

    #[test]
    fn notify_outcome_reports_done_and_failed_once_with_zero_loop() -> Result<()> {
        let db = fixture_db()?;
        assert!(notify_outcome_in_db(&db, 1_700_000_000_000, "child-done")?);
        assert!(!notify_outcome_in_db(&db, 1_700_000_000_000, "child-done")?);
        assert!(notify_outcome_in_db(&db, 1_700_000_000_001, "child-fail")?);
        assert!(!notify_outcome_in_db(&db, 1_700_000_000_001, "child-fail")?);

        let reports = all(
            &db,
            "SELECT text,reply,status FROM turns WHERE agent=? AND id<>'vulp-turn' ORDER BY seq",
            [guide::ID],
        )?;
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0]["status"], "done");
        assert_eq!(reports[0]["text"], "");
        assert!(string(&reports[0], "reply").contains("Handoff completed"));
        assert!(string(&reports[0], "reply").contains("Kopi Senja / #Hero Section (Arka)"));
        assert!(string(&reports[0], "reply").contains("/rooms/s1"));
        assert!(string(&reports[1], "reply").contains("Handoff failed"));
        assert!(string(&reports[1], "reply").contains("Provider rate limit reached."));

        let completed = recent_completed(&db)?;
        assert_eq!(completed.len(), 2);
        assert!(completed
            .iter()
            .any(|r| r["targetTurn"] == "child-done" && r["status"] == "done"));
        assert!(completed
            .iter()
            .any(|r| r["targetTurn"] == "child-fail" && r["status"] == "failed"));
        Ok(())
    }

    #[test]
    fn wake_on_complete_queues_vulp_followup_and_enforces_chain_limit() -> Result<()> {
        let db = fixture_db()?;
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,created,stopped_at)
             VALUES ('child-wake','agent-1','Build hero','Hero ready for QA.','done','2026-12-11T00:00:03Z','2026-12-11T00:00:09Z')",
            [],
        )?;
        db.execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created,wake_on_complete)
             VALUES ('h-wake','vulp-turn','req-3','project_section','p1','Landing Page','s1','Hero','agent-1','Frontend','child-wake','Build hero','/rooms/s1',1002,1)",
            [],
        )?;
        assert!(notify_outcome_in_db(&db, 1_700_000_000_002, "child-wake")?);
        assert!(!notify_outcome_in_db(&db, 1_700_000_000_002, "child-wake")?);

        let woke = one(
            &db,
            "SELECT parent,origin,status,text,reply FROM turns WHERE agent=? AND origin=?",
            [guide::ID, WAKE_ORIGIN],
        )?
        .ok_or_else(crate::web::Failure::storage)?;
        assert_eq!(woke["status"], "queued");
        assert_eq!(woke["parent"], "vulp-turn");
        assert!(woke["reply"].is_null());
        assert!(string(&woke, "text").contains("Hero ready for QA."));

        // If the parent turn is still running, fall back to the 0-token done report.
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES ('vulp-running',?,'Build','running','2026-12-11T00:01:00Z')",
            [guide::ID],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,created,stopped_at) VALUES ('child-running-parent','agent-1','Build','Done.','done','2026-12-11T00:01:01Z','2026-12-11T00:01:05Z')",
            [],
        )?;
        db.execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created,wake_on_complete)
             VALUES ('h-running','vulp-running','req-4','project_section','p1','Landing Page','s1','Hero','agent-1','Frontend','child-running-parent','Build','/rooms/s1',1003,1)",
            [],
        )?;
        assert!(notify_outcome_in_db(
            &db,
            1_700_000_000_003,
            "child-running-parent"
        )?);
        let static_rows = all(
            &db,
            "SELECT status,reply FROM turns WHERE agent=? AND origin IS NULL AND text=''",
            [guide::ID],
        )?;
        assert_eq!(static_rows.len(), 1);
        assert_eq!(static_rows[0]["status"], "done");

        // Chain limit: after MAX_WAKE_CHAIN wake turns, fall back to a 0-token done report.
        let mut prev = "vulp-turn".to_owned();
        for idx in 0..MAX_WAKE_CHAIN {
            let next = format!("wake-chain-{idx}");
            db.execute(
                "INSERT INTO turns(id,agent,parent,origin,text,status,created) VALUES (?,?,?,?,?,'done','2026-12-11T00:02:00Z')",
                params![next, guide::ID, prev, WAKE_ORIGIN, "continue"],
            )?;
            prev = next;
        }
        assert!(!should_wake_vulp(&db, &prev, true)?);
        Ok(())
    }

    #[test]
    fn excerpt_preserves_markdown_structure_demotes_headings_and_never_cuts_links() {
        let sample = "\
### Hero Summary\n\n\
Implemented the hero section. Preview: [http://localhost:3000](http://localhost:3000).\n\n\
- **Responsive:** Passed checks at 320, 390, 768 and 1440px.\n\
- **Accessibility:** Keyboard focus and labels verified.\n\
- **Artifacts:** See [Handoff QA and complete file listing](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc) for details.\n";

        let rendered = excerpt(sample);
        assert!(rendered.starts_with("**Hero Summary**\n\n"), "{rendered}");
        assert!(!rendered.contains("###"), "leaked raw heading: {rendered}");
        assert!(
            rendered.contains("\n- **Responsive:**"),
            "bullets flattened: {rendered}"
        );
        assert!(
            rendered.contains("\n- **Accessibility:**"),
            "bullets flattened: {rendered}"
        );
        assert!(
            rendered.contains("[Handoff QA and complete file listing](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc)"),
            "link lost: {rendered}"
        );

        // Very long single paragraph ending with a long markdown link must not slice mid-URL.
        let long_intro =
            "Verified every breakpoint and control state across the hero section. ".repeat(9);
        let long_with_link = format!(
            "{long_intro}[Full QA report](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc)"
        );
        let truncated = excerpt(&long_with_link);
        assert!(truncated.ends_with('…'), "{truncated}");
        assert!(
            !truncated.contains("](/api/channels/")
                || truncated.contains("022bff4a-45da-47fa-889a-b31e6d8474fc)"),
            "sliced inside markdown link URL: {truncated}"
        );
        assert_eq!(
            truncated.matches('[').count(),
            truncated.matches(']').count(),
            "unbalanced brackets: {truncated}"
        );
    }
}
