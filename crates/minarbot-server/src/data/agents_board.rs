//! Live expressive agent cards payload (`GET /api/agents/board`).

use super::*;
use crate::turns::step_summary::{clean_task_text, summarize};
use axum::http::{header, HeaderValue};
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;

const CLIP_CHARS: usize = 90;
const DONE_WINDOW_SECS: i64 = 300;
const SECRET_RE: &str = r#"(?i)\b(?:sk-[A-Za-z0-9_-]{16,}|Bearer\s+[A-Za-z0-9._~+/-]+=*|(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*["']?[^\s,"'}]+)"#;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    turn: String,
    place: String,
    href: String,
    started_at: Option<String>,
    step: String,
    prev_step: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskItem {
    turn: String,
    title: String,
    place: String,
    href: String,
    finished_at: String,
}

pub(super) fn response(
    s: &AppState,
    db: &Connection,
    q: &[(String, String)],
    h: &HeaderMap,
) -> Result<Response> {
    let mut res = json_response(200, read(s, db, q, h)?);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

pub fn read(
    state: &AppState,
    db: &Connection,
    q: &[(String, String)],
    h: &HeaderMap,
) -> Result<Value> {
    if !q.is_empty() {
        return Err(error(400, "Invalid agents board parameters."));
    }
    if h.contains_key("origin") && !origin(state, h) {
        return Err(error(403, "Origin is not allowed."));
    }
    let ctx = Ctx::new(state, db)?;
    let dir = agents::list(state, db)?;
    let guide = dir["guide"]
        .is_object()
        .then(|| json!({"id": dir["guide"]["id"], "runnable": dir["guide"]["runnable"] == true}));
    let mut cards = Vec::new();
    for agent in dir["agents"].as_array().into_iter().flatten() {
        let id = string(agent, "id");
        if !id.is_empty() && id != crate::mcp::guide::ID {
            cards.push(ctx.card(agent)?);
        }
    }
    Ok(json!({"agents": cards, "guide": guide}))
}

struct Ctx<'a> {
    db: &'a Connection,
    now_sec: i64,
    secrets: Vec<String>,
    pat: Regex,
}

fn non_empty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty())
}

fn href(agent: &str, ch: Option<&str>, th: Option<&str>) -> String {
    match (ch, th) {
        (Some(c), _) => format!("/rooms/{c}"),
        (None, Some(t)) => format!("/agents/{agent}/conversations/{t}"),
        (None, None) => format!("/agents/{agent}"),
    }
}

fn started(row: Option<&Value>) -> Option<String> {
    row.and_then(|r| non_empty(r, "started_at").or_else(|| non_empty(r, "created")))
        .map(str::to_owned)
}

fn mk_active(
    tid: &str,
    place: String,
    href: String,
    row: Option<&Value>,
    step: String,
    prev_step: Option<String>,
) -> Active {
    Active {
        turn: tid.into(),
        place,
        href,
        started_at: started(row),
        step,
        prev_step,
    }
}

impl<'a> Ctx<'a> {
    fn new(state: &AppState, db: &'a Connection) -> Result<Self> {
        let mut secrets: Vec<String> = providers::accounts_at(db)?
            .into_iter()
            .filter_map(|a| a.key)
            .collect();
        if table(db, "provider_instances")? {
            for r in all(db, "SELECT id FROM provider_instances WHERE enabled=1", [])? {
                if let Some((_, _, _, env)) =
                    provider_instances::launch_config_from_db(state, db, string(&r, "id"))?
                {
                    secrets.extend(env.into_values());
                }
            }
        }
        if let Some(tok) = &state.config.remaining_data.script_token {
            secrets.push(tok.clone());
        }
        secrets.retain(|s| !s.is_empty());
        let pat = Regex::new(SECRET_RE).map_err(|_| Failure::storage())?;
        Ok(Self {
            db,
            now_sec: state.config.now() / 1000,
            secrets,
            pat,
        })
    }

    fn has(&self, tbl: &str, sql: &str, arg: &str) -> Result<bool> {
        Ok(table(self.db, tbl)? && exists(self.db, sql, [arg])?)
    }

    fn clean(&self, raw: &str) -> String {
        let mut s = raw.to_owned();
        for key in &self.secrets {
            s = s.replace(key, "[redacted]");
        }
        let line = self
            .pat
            .replace_all(&s, "[redacted]")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if line.chars().count() <= CLIP_CHARS {
            line
        } else {
            format!("{}…", line.chars().take(CLIP_CHARS - 1).collect::<String>())
        }
    }

    fn card(&self, a: &Value) -> Result<Value> {
        let id = string(a, "id");
        let provider = self.provider_label(string(a, "providerInstance"))?;
        let (needs_you, att) = self.attention(id)?;
        let (mood, active) = if needs_you > 0 {
            ("needs_you", att)
        } else if let Some(w) = self.working(id)? {
            ("working", Some(w))
        } else if let Some(d) = self.recent_done(id)? {
            ("done", Some(d))
        } else {
            ("idle", None)
        };
        let prev = self.prev_tasks(id)?;
        let iso_mode = a["isolationMode"].as_str().unwrap_or("personal");
        let vis_rev = a["visibility_revision"].as_i64().unwrap_or(0);
        let av_rev = a["avatar_revision"].as_i64().unwrap_or(0);
        Ok(json!({
            "id": id, "name": string(a, "name"), "role": string(a, "role"), "model": string(a, "model"),
            "providerName": provider, "isolationMode": iso_mode, "hidden": a["hidden"] == true,
            "visibilityRevision": vis_rev, "avatarRevision": av_rev, "runnable": a["runnable"] == true,
            "mood": mood, "needsYou": needs_you, "active": active, "previousTasks": prev, "nextRoutine": Value::Null,
        }))
    }

    fn provider_label(&self, id: &str) -> Result<String> {
        if id.is_empty() || !table(self.db, "provider_instances")? {
            return Ok(String::new());
        }
        let Some(r) = one(
            self.db,
            "SELECT kind,display_name FROM provider_instances WHERE id=?",
            [id],
        )?
        else {
            return Ok(String::new());
        };
        let (kind, disp) = (string(&r, "kind").trim(), string(&r, "display_name").trim());
        if !disp.is_empty() && !disp.eq_ignore_ascii_case(kind) {
            return Ok(disp.to_owned());
        }
        let friendly = match kind {
            "claude" => "Claude Code",
            "codex" => "Codex",
            "antigravity" => "Antigravity",
            "pi" => "Pi",
            "opencode" => "OpenCode",
            "qwen" => "Qwen Code",
            "openai-compatible" => "OpenAI API",
            other => crate::harness::label(other),
        };
        Ok(friendly.to_owned())
    }

    fn visible(&self, turn: &str, th: Option<&str>, ch: Option<&str>) -> Result<bool> {
        if self.has(
            "swarm_workers",
            "SELECT 1 FROM swarm_workers WHERE worker_turn=?",
            turn,
        )? {
            return Ok(false);
        }
        let proj = table(self.db, "local_projects")?;
        if let Some(tid) = th {
            if crate::swarm::is_worker_thread(self.db, tid)?
                || !exists(self.db, "SELECT 1 FROM threads WHERE id=? AND deleted=0", [tid])?
                || (proj && self.has("local_project_threads", "SELECT 1 FROM local_project_threads t JOIN local_projects p ON p.id=t.project WHERE t.thread=? AND p.deleted=1", tid)?)
            {
                return Ok(false);
            }
        }
        if let Some(cid) = ch {
            if proj && exists(self.db, "SELECT 1 FROM channels c JOIN local_projects p ON p.id=c.project WHERE c.id=? AND p.deleted=1", [cid])? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn silent_room(&self, turn: &str, ch: Option<&str>, reply: &str) -> Result<bool> {
        let db_silent = self.has(
            "room_turns",
            "SELECT 1 FROM room_turns WHERE turn=? AND silent IS NOT NULL",
            turn,
        )?;
        Ok(db_silent || (ch.is_some() && reply.trim().eq_ignore_ascii_case("[SILENT]")))
    }

    fn channel_name(&self, cid: &str) -> Result<String> {
        let sql = if table(self.db, "local_project_sections")? {
            "SELECT coalesce(nullif(s.name,''),c.name) AS name FROM channels c LEFT JOIN local_project_sections s ON s.channel=c.id WHERE c.id=?"
        } else {
            "SELECT name FROM channels WHERE id=?"
        };
        let found = one(self.db, sql, [cid])?.map(|r| string(&r, "name").trim().to_owned());
        Ok(found
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "general".into()))
    }

    fn place(&self, pfx: &str, direct: &str, ch: Option<&str>, th: Option<&str>) -> Result<String> {
        if let Some(cid) = ch {
            return Ok(format!("{pfx} #{}", self.channel_name(cid)?));
        }
        if let Some(tid) = th {
            let found = one(self.db, "SELECT name FROM threads WHERE id=?", [tid])?
                .map(|r| string(&r, "name").trim().to_owned());
            if let Some(n) = found.filter(|s| !s.is_empty()) {
                return Ok(format!("{pfx} {n}"));
            }
        }
        Ok(direct.into())
    }

    fn attention(&self, agent: &str) -> Result<(i64, Option<Active>)> {
        if !exists(
            self.db,
            "SELECT 1 FROM sqlite_schema WHERE type='view' AND name='conversation_attention'",
            [],
        )? {
            return Ok((0, None));
        }
        let (mut seen, mut primary) = (HashSet::new(), None);
        for row in all(self.db, "SELECT turn,thread,channel,kind,request FROM conversation_attention WHERE agent=? ORDER BY seq DESC,kind,request", [agent])? {
            let (tid, th, ch) = (string(&row, "turn"), non_empty(&row, "thread"), non_empty(&row, "channel"));
            if self.visible(tid, th, ch)? {
                seen.insert(ch.map_or_else(|| (String::new(), th.unwrap_or("").to_owned()), |c| (c.to_owned(), String::new())));
                if primary.is_none() {
                    primary = Some(row);
                }
            }
        }
        let Some(att) = primary else {
            return Ok((0, None));
        };
        let (tid, th, ch) = (
            string(&att, "turn"),
            non_empty(&att, "thread"),
            non_empty(&att, "channel"),
        );
        let trow = one(
            self.db,
            "SELECT text,created,started_at FROM turns WHERE id=?",
            [tid],
        )?;
        let place = match ch {
            Some(cid) => format!("Waiting in #{}", self.channel_name(cid)?),
            None => "Waiting in chat".into(),
        };
        let txt = trow.as_ref().map_or("", |r| string(r, "text"));
        let step = self.att_step(tid, string(&att, "kind"), string(&att, "request"), txt)?;
        let prev = self.tools(tid)?.into_iter().next();
        Ok((
            seen.len() as i64,
            Some(mk_active(
                tid,
                place,
                href(agent, ch, th),
                trow.as_ref(),
                step,
                prev,
            )),
        ))
    }

    fn att_step(&self, tid: &str, kind: &str, req: &str, text: &str) -> Result<String> {
        let raw = match kind {
            "question" if table(self.db, "questions")? => one(self.db, "SELECT prompt AS s FROM questions WHERE id=?", [req])?.map(|r| string(&r, "s").to_owned()),
            "harness" if table(self.db, "harness_approvals")? => one(self.db, "SELECT coalesce(nullif(trim(description),''),command) AS s FROM harness_approvals WHERE id=?", [req])?.map(|r| string(&r, "s").to_owned()),
            "app" if table(self.db, "composio_calls")? => one(self.db, "SELECT tool FROM composio_calls WHERE turn=? AND call_id=?", [tid, req])?
                .and_then(|r| serde_json::from_str::<Value>(string(&r, "tool")).ok())
                .and_then(|t| t["name"].as_str().or_else(|| t["slug"].as_str()).filter(|s| !s.is_empty()).map(|n| format!("Approve {n}"))),
            "computer" if table(self.db, "computer_waits")? => one(self.db, "SELECT coalesce(nullif(trim(reason),''),'Waiting for computer control') AS s FROM computer_waits WHERE turn=? AND call_id=?", [tid, req])?.map(|r| string(&r, "s").to_owned()),
            _ => None,
        };
        let fallback = raw
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| clean_task_text(text));
        let c = self.clean(&fallback);
        Ok(if c.is_empty() {
            "Waiting for your reply".into()
        } else {
            c
        })
    }

    fn working(&self, agent: &str) -> Result<Option<Active>> {
        for row in all(self.db, "SELECT id,thread,channel,substr(text,1,4096) AS text,created,started_at FROM turns WHERE agent=? AND status IN('running','queued') AND paused=0 ORDER BY CASE WHEN status='running' THEN 0 ELSE 1 END, seq DESC LIMIT 25", [agent])? {
            let (tid, th, ch) = (string(&row, "id"), non_empty(&row, "thread"), non_empty(&row, "channel"));
            if !self.visible(tid, th, ch)? {
                continue;
            }
            let tools = self.tools(tid)?;
            let step = tools.first().cloned().unwrap_or_else(|| {
                let p = clean_task_text(string(&row, "text"));
                let c = self.clean(if p.is_empty() { string(&row, "text") } else { &p });
                if c.is_empty() { "Working…".into() } else { c }
            });
            let place = self.place("In", "In direct chat", ch, th)?;
            return Ok(Some(mk_active(
                tid,
                place,
                href(agent, ch, th),
                Some(&row),
                step,
                tools.get(1).cloned(),
            )));
        }
        Ok(None)
    }

    fn tools(&self, tid: &str) -> Result<Vec<String>> {
        let mut raw: Vec<(String, Option<String>)> = Vec::new();
        if table(self.db, "harness_steps")? {
            let sql = if table(self.db, "turn_step_diagnostics")? {
                "SELECT h.name,s.arguments FROM harness_steps h LEFT JOIN turn_step_diagnostics s USING(turn,id) WHERE h.turn=? ORDER BY h.rowid DESC LIMIT 2"
            } else {
                "SELECT name,NULL AS arguments FROM harness_steps WHERE turn=? ORDER BY rowid DESC LIMIT 2"
            };
            for r in all(self.db, sql, [tid])? {
                raw.push((
                    string(&r, "name").to_owned(),
                    r["arguments"].as_str().map(str::to_owned),
                ));
            }
        }
        if raw.len() < 2 && table(self.db, "flow_tool_calls")? {
            for r in all(self.db, "SELECT json_extract(call,'$.function.name') AS name,json_extract(call,'$.function.arguments') AS arguments FROM flow_tool_calls WHERE turn=? ORDER BY seq DESC LIMIT 2", [tid])? {
                if raw.len() < 2 {
                    raw.push((string(&r, "name").to_owned(), r["arguments"].as_str().map(str::to_owned)));
                }
            }
        }
        let mut out = Vec::with_capacity(raw.len());
        for (name, args) in raw {
            let label = summarize(&name, args.as_deref()).unwrap_or_else(|| {
                let bare = name.rsplit("__").next().unwrap_or(&name).replace('_', " ");
                let mut c = bare.trim().chars();
                c.next()
                    .map(|f| format!("{}{}", f.to_uppercase(), c.as_str()))
                    .unwrap_or_default()
            });
            let cleaned = self.clean(&label);
            if !cleaned.is_empty() {
                out.push(cleaned);
            }
        }
        Ok(out)
    }

    fn recent_done(&self, agent: &str) -> Result<Option<Active>> {
        for row in all(self.db, "SELECT id,thread,channel,substr(text,1,4096) AS text,substr(reply,1,4096) AS reply,created,started_at FROM turns WHERE agent=? AND status='done' AND attention_finished_at>=? ORDER BY attention_finished_at DESC, seq DESC LIMIT 15", rusqlite::params![agent, self.now_sec - DONE_WINDOW_SECS])? {
            let (tid, th, ch, rep) = (string(&row, "id"), non_empty(&row, "thread"), non_empty(&row, "channel"), string(&row, "reply"));
            if !self.visible(tid, th, ch)? || self.silent_room(tid, ch, rep)? {
                continue;
            }
            let fallback = clean_task_text(string(&row, "text"));
            let s = self.clean(if rep.trim().is_empty() { &fallback } else { rep });
            let step = if s.is_empty() { "Completed task".into() } else { s };
            let place = self.place("Finished in", "Finished in direct chat", ch, th)?;
            return Ok(Some(mk_active(
                tid,
                place,
                href(agent, ch, th),
                Some(&row),
                step,
                None,
            )));
        }
        Ok(None)
    }

    fn prev_tasks(&self, agent: &str) -> Result<Vec<TaskItem>> {
        let mut tasks = Vec::with_capacity(3);
        for row in all(self.db, "SELECT id,thread,channel,substr(text,1,4096) AS text,substr(reply,1,256) AS reply,created,stopped_at,attention_finished_at FROM turns WHERE agent=? AND status='done' ORDER BY seq DESC LIMIT 30", [agent])? {
            if tasks.len() >= 3 {
                break;
            }
            let (tid, th, ch) = (string(&row, "id"), non_empty(&row, "thread"), non_empty(&row, "channel"));
            if !self.visible(tid, th, ch)? || self.silent_room(tid, ch, string(&row, "reply"))? {
                continue;
            }
            let p = clean_task_text(string(&row, "text"));
            let t = self.clean(if p.is_empty() { string(&row, "text") } else { &p });
            let is_r = self.has("routine_runs", "SELECT 1 FROM routine_runs WHERE turn=?", tid)?
                || self.has("flow_steps", "SELECT 1 FROM flow_steps WHERE turn=?", tid)?;
            let place = match ch {
                Some(cid) => format!("#{}", self.channel_name(cid)?),
                None if is_r => "Routine".into(),
                None => "Direct".into(),
            };
            let finished_at = match (non_empty(&row, "stopped_at"), row["attention_finished_at"].as_i64()) {
                (Some(s), _) => s.to_owned(),
                (None, Some(sec)) => iso(self.db, sec.saturating_mul(1000))?,
                (None, None) => string(&row, "created").to_owned(),
            };
            let title = if t.is_empty() { "Completed task".into() } else { t };
            tasks.push(TaskItem { turn: tid.into(), title, place, href: href(agent, ch, th), finished_at });
        }
        Ok(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_reports_moods_previous_tasks_swarm_exclusion_and_redaction() -> crate::db::Result<()> {
        let env = super::super::tests::setup_seeded_board()?;
        let (state, now_sec) = (&env.1, env.1.config.now() / 1000);
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        let db = &guard.connection;
        let res = response(state, db, &[], &HeaderMap::new()).map_err(|e| e.message)?;
        assert_eq!(
            res.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let board = read(state, db, &[], &HeaderMap::new()).map_err(|e| e.message)?;
        assert_eq!(board["guide"]["id"], crate::mcp::guide::ID);
        let cards = board["agents"].as_array().ok_or("agents array")?;
        assert_eq!(cards.len(), 3);
        let kira = cards.iter().find(|c| c["id"] == "kira").ok_or("kira")?;
        assert_eq!(kira["providerName"], "Claude Code");
        assert_eq!(kira["isolationMode"], "personal");
        assert_eq!(kira["mood"], "working");
        assert_eq!(kira["active"]["place"], "In #general");
        assert_eq!(kira["active"]["href"], "/rooms/ch-gen");
        assert_eq!(kira["active"]["step"], "Edit layout.css");
        assert_eq!(kira["active"]["prevStep"], "Read index.html");
        let prev = kira["previousTasks"].as_array().ok_or("previousTasks")?;
        assert_eq!(prev.len(), 3);
        assert_eq!(prev[0]["turn"], "t-direct");
        assert_eq!(prev[0]["place"], "Direct");
        assert_eq!(prev[0]["title"], "Use [redacted] safely");
        assert_eq!(prev[1]["turn"], "t-room");
        assert_eq!(prev[1]["place"], "#general");
        assert_eq!(prev[1]["href"], "/rooms/ch-gen");
        assert_eq!(prev[2]["turn"], "t-rout");
        assert_eq!(prev[2]["place"], "Routine");
        assert_eq!(prev[2]["title"], "Audit [redacted] token");
        let nadia = cards.iter().find(|c| c["id"] == "nadia").ok_or("nadia")?;
        assert_eq!(nadia["mood"], "needs_you");
        assert_eq!(nadia["needsYou"], 1);
        assert_eq!(nadia["active"]["place"], "Waiting in chat");
        assert_eq!(
            nadia["active"]["href"],
            "/agents/nadia/conversations/th-ask"
        );
        assert_eq!(nadia["active"]["step"], "Approve [redacted]?");
        let sora = cards.iter().find(|c| c["id"] == "sora").ok_or("sora")?;
        assert_eq!(sora["isolationMode"], "sandboxed");
        assert_eq!(sora["mood"], "idle");
        assert!(sora["active"].is_null());
        db.execute("INSERT INTO turns(id,agent,text,reply,status,created,attention_finished_at,paused) VALUES ('t-sora-done','sora','Run smoke','All 12 checks passed','done','2026-12-09T15:04Z',?,0)", [now_sec - 30])?;
        let b2 = read(state, db, &[], &HeaderMap::new()).map_err(|e| e.message)?;
        let sora2 = b2["agents"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["id"] == "sora"))
            .ok_or("sora2")?;
        assert_eq!(sora2["mood"], "done");
        assert_eq!(sora2["active"]["place"], "Finished in direct chat");
        assert_eq!(sora2["active"]["step"], "All 12 checks passed");
        let mut bad = HeaderMap::new();
        bad.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert_eq!(
            read(state, db, &[], &bad)
                .err()
                .ok_or("expected 403")?
                .status,
            403
        );
        Ok(())
    }
}
