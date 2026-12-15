//! Live workspace telemetry for Vulp's System Monitor panel (`GET /api/vulp/monitor`).

use super::*;
use crate::turns::decisions;
use axum::http::{header, HeaderValue};
use regex::Regex;
use std::collections::{HashMap, HashSet};

const CLIP_CHARS: usize = 120;
const ERROR_MOOD_WINDOW_MS: i64 = 30 * 60 * 1000;
const SWARM_RECENT_WINDOW_MS: i64 = 2 * 60 * 60 * 1000;
const FAILED_TURN_LIMIT: usize = 6;
const SWARM_LIMIT: usize = 8;
const SECRET_RE: &str = r#"(?i)\b(?:sk-[A-Za-z0-9_-]{16,}|Bearer\s+[A-Za-z0-9._~+/-]+=*|(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*["']?[^\s,"'}]+)"#;

type AgentProjectMap = HashMap<String, (String, String)>;

pub(super) fn response(
    state: &AppState,
    db: &Connection,
    q: &[(String, String)],
    headers: &HeaderMap,
) -> Result<Response> {
    let mut res = json_response(200, read(state, db, q, headers)?);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

pub fn read(
    state: &AppState,
    db: &Connection,
    q: &[(String, String)],
    headers: &HeaderMap,
) -> Result<Value> {
    if !q.is_empty() {
        return Err(error(400, "Invalid monitor parameters."));
    }
    if headers.contains_key("origin") && !origin(state, headers) {
        return Err(error(403, "Origin is not allowed."));
    }
    let now_ms = state.config.now();
    let redactor = Redactor::new(state, db)?;
    let board = agents_board::read(state, db, &[], &HeaderMap::new())?;
    let vulp = read_vulp_header(state, db)?;
    let (projects, agent_project) = read_projects(db)?;
    let swarms = read_swarms(db, now_ms, &redactor)?;
    let swarm_by_agent = index_swarms_by_agent(&swarms);
    let failed_turns = read_failed_turns(db, &redactor)?;
    let recent_error_by_agent = index_recent_errors(&failed_turns, db, now_ms)?;

    let max_desktops = state
        .config
        .computer
        .desktop
        .as_ref()
        .and_then(|d| d.max)
        .unwrap_or(2);
    let (agents_out, desktops_out, enabled_desktops) = enrich_agents(
        state,
        db,
        now_ms,
        &board,
        &agent_project,
        &swarm_by_agent,
        &recent_error_by_agent,
    )?;

    let (providers_out, provider_alerts) = read_providers(state, db)?;
    let (machines_out, machine_alerts) = read_machines(db)?;
    let computer_enabled = table(db, "agent_computers")?
        && exists(db, "SELECT 1 FROM agent_computers WHERE enabled=1", [])?;
    let (prerequisites_out, prerequisite_alerts) = crate::host_prerequisites::check_cached()
        .monitor_health(state.computer.enabled(), computer_enabled);

    let active_agents = agents_out
        .iter()
        .filter(|a| matches!(a["mood"].as_str(), Some("working" | "needs_you")))
        .count();
    let total_agents = agents_out.len();
    let active_swarm_workers: i64 = swarms
        .iter()
        .filter(|s| s["honestStatus"] == "running")
        .map(|s| s["running"].as_i64().unwrap_or(0))
        .sum();
    let total_swarm_workers: i64 = swarms
        .iter()
        .filter(|s| s["honestStatus"] == "running")
        .map(|s| s["total"].as_i64().unwrap_or(0))
        .sum();
    let failed_swarms = swarms
        .iter()
        .filter(|s| matches!(s["honestStatus"].as_str(), Some("failed" | "partial")))
        .count();
    let needs_you_agents = agents_out
        .iter()
        .filter(|a| a["needsYou"].as_i64().unwrap_or(0) > 0)
        .count();
    let alert_count = provider_alerts
        + machine_alerts
        + prerequisite_alerts
        + failed_turns.len()
        + failed_swarms
        + needs_you_agents;

    Ok(json!({
        "generatedAt": iso(db, now_ms)?,
        "vulp": vulp,
        "kpi": {
            "activeAgents": active_agents,
            "totalAgents": total_agents,
            "activeSwarmWorkers": active_swarm_workers,
            "totalSwarmWorkers": total_swarm_workers,
            "runningDesktops": desktops_out.len(),
            "maxDesktops": max_desktops,
            "alerts": alert_count,
        },
        "projects": projects,
        "agents": agents_out,
        "desktops": desktops_out,
        "enabledDesktopAgents": enabled_desktops,
        "swarms": swarms,
        "health": {
            "providers": providers_out,
            "machines": machines_out,
            "prerequisites": prerequisites_out,
            "failedTurns": failed_turns,
            "alertCount": alert_count,
        },
    }))
}

struct Redactor {
    secrets: Vec<String>,
    pat: Regex,
}

impl Redactor {
    fn new(state: &AppState, db: &Connection) -> Result<Self> {
        let mut secrets: Vec<String> = providers::accounts_at(db)?
            .into_iter()
            .filter_map(|a| a.key)
            .collect();
        secrets.extend(provider_instances::redaction_values(state, db)?);
        if let Some(tok) = &state.config.remaining_data.script_token {
            secrets.push(tok.clone());
        }
        secrets.retain(|s| !s.is_empty());
        let pat = Regex::new(SECRET_RE).map_err(|_| Failure::storage())?;
        Ok(Self { secrets, pat })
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
}

fn read_vulp_header(state: &AppState, db: &Connection) -> Result<Value> {
    let row = one(
        db,
        "SELECT id,name,role,model FROM agents WHERE id=?",
        [crate::mcp::guide::ID],
    )?;
    let name = row
        .as_ref()
        .map(|r| string(r, "name"))
        .filter(|s| !s.is_empty())
        .unwrap_or("Vulp");
    let role = row
        .as_ref()
        .map(|r| string(r, "role"))
        .filter(|s| !s.is_empty())
        .unwrap_or("Chief of Staff");
    let decision_routing = table(db, "decision_settings")?
        && decisions::decider(state, db, decisions::Use::Routing)?.is_some();
    let decision_provider = if table(db, "decision_settings")? {
        one(
            db,
            "SELECT provider,model FROM decision_settings WHERE id=1",
            [],
        )?
        .map(|r| {
            let model = string(&r, "model");
            if !model.is_empty() {
                model.to_owned()
            } else {
                match string(&r, "provider") {
                    "openrouter" => "OpenRouter Jev".into(),
                    _ => "TypeSafe Jev".into(),
                }
            }
        })
        .unwrap_or_else(|| "Jev".into())
    } else {
        "Jev".into()
    };
    Ok(json!({
        "id": crate::mcp::guide::ID,
        "name": name,
        "role": role,
        "decisionRouting": decision_routing,
        "decisionModel": decision_provider,
    }))
}

fn read_projects(db: &Connection) -> Result<(Vec<Value>, AgentProjectMap)> {
    let mut projects_out = Vec::new();
    let mut agent_project: AgentProjectMap = HashMap::new();
    if !table(db, "local_projects")? {
        return Ok((projects_out, agent_project));
    }
    let has_members = table(db, "local_project_members")?;
    let has_sections = table(db, "local_project_sections")?;
    let has_handoffs = table(db, "vulp_handoffs")?;

    for row in all(
        db,
        "SELECT id,name FROM local_projects WHERE deleted=0 AND archived=0 ORDER BY updated DESC, name ASC LIMIT 12",
        [],
    )? {
        let pid = string(&row, "id").to_owned();
        let pname = string(&row, "name").to_owned();
        let mut member_ids = Vec::new();
        if has_members {
            for m in all(
                db,
                "SELECT agent FROM local_project_members WHERE project=? ORDER BY rowid",
                [&pid],
            )? {
                let aid = string(&m, "agent").to_owned();
                if aid != crate::mcp::guide::ID {
                    agent_project
                        .entry(aid.clone())
                        .or_insert_with(|| (pid.clone(), pname.clone()));
                    member_ids.push(aid);
                }
            }
        }
        let mut href = format!("/projects/{pid}");
        let mut section_name = String::new();
        if has_sections {
            if let Some(sec) = one(
                db,
                "SELECT channel,name FROM local_project_sections WHERE project=? ORDER BY rowid LIMIT 1",
                [&pid],
            )? {
                let ch = string(&sec, "channel");
                if !ch.is_empty() {
                    href = format!("/rooms/{ch}");
                }
                section_name = string(&sec, "name").to_owned();
            }
        }
        let active_handoffs: i64 = if has_handoffs {
            db.query_row(
                "SELECT count(*) FROM vulp_handoffs h JOIN turns t ON t.id=h.target_turn \
                 WHERE h.project=? AND t.status IN('running','queued')",
                [&pid],
                |r| r.get(0),
            )
            .unwrap_or(0)
        } else {
            0
        };
        projects_out.push(json!({
            "id": pid,
            "name": pname,
            "activeHandoffs": active_handoffs,
            "memberIds": member_ids,
            "href": href,
            "sectionName": section_name,
        }));
    }
    Ok((projects_out, agent_project))
}

/// Computes an honest status for a swarm run from actual worker outcomes.
/// A swarm is never marked `completed` if any worker failed or if zero workers finished.
pub(crate) fn honest_swarm_status(
    run_state: &str,
    running: i64,
    done: i64,
    failed: i64,
    stopped: i64,
    total: i64,
) -> &'static str {
    if running > 0 {
        "running"
    } else if failed > 0 && done == 0 {
        "failed"
    } else if failed > 0 && done > 0 {
        "partial"
    } else if done > 0 && done == total && run_state != "failed" {
        "completed"
    } else if stopped > 0 || run_state == "stopped" {
        "stopped"
    } else if run_state == "failed" {
        "failed"
    } else {
        "stopped"
    }
}

fn read_swarms(db: &Connection, now_ms: i64, redactor: &Redactor) -> Result<Vec<Value>> {
    if !table(db, "swarm_runs")? || !table(db, "swarm_workers")? {
        return Ok(Vec::new());
    }
    let cutoff = now_ms - SWARM_RECENT_WINDOW_MS;
    let rows = all(
        db,
        "SELECT r.id,r.agent,coalesce(a.name,'Agent') AS agent_name,r.thread,r.channel,r.title,r.state,r.updated_at \
         FROM swarm_runs r LEFT JOIN agents a ON a.id=r.agent \
         WHERE r.state='running' OR r.updated_at>=? \
         ORDER BY CASE WHEN r.state='running' THEN 0 ELSE 1 END, r.updated_at DESC LIMIT ?",
        rusqlite::params![cutoff, SWARM_LIMIT as i64],
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let sid = string(&row, "id");
        let agent_id = string(&row, "agent");
        let run_state = string(&row, "state");
        let workers = all(
            db,
            "SELECT state,error FROM swarm_workers WHERE swarm_id=?",
            [sid],
        )?;
        let (mut running, mut done, mut failed, mut stopped) = (0_i64, 0_i64, 0_i64, 0_i64);
        let mut first_err = String::new();
        for w in &workers {
            match string(w, "state") {
                "working" | "queued" | "waiting" => running += 1,
                "done" => done += 1,
                "error" | "failed" => {
                    failed += 1;
                    if first_err.is_empty() {
                        first_err = redactor.clean(string(w, "error"));
                    }
                }
                _ => stopped += 1,
            }
        }
        let total = workers.len() as i64;
        let honest = honest_swarm_status(run_state, running, done, failed, stopped, total);
        let ch = row["channel"].as_str().filter(|s| !s.is_empty());
        let th = row["thread"].as_str().filter(|s| !s.is_empty());
        let href = match (ch, th) {
            (Some(c), _) => format!("/rooms/{c}"),
            (None, Some(t)) => format!("/agents/{agent_id}/conversations/{t}"),
            (None, None) => format!("/agents/{agent_id}"),
        };
        out.push(json!({
            "id": sid,
            "agentId": agent_id,
            "agentName": string(&row, "agent_name"),
            "title": redactor.clean(string(&row, "title")),
            "state": run_state,
            "honestStatus": honest,
            "running": running,
            "done": done,
            "failed": failed,
            "stopped": stopped,
            "total": total,
            "error": if first_err.is_empty() { Value::Null } else { json!(first_err) },
            "href": href,
        }));
    }
    Ok(out)
}

fn index_swarms_by_agent(swarms: &[Value]) -> HashMap<String, &Value> {
    let mut map = HashMap::new();
    for s in swarms {
        let aid = string(s, "agentId").to_owned();
        if !aid.is_empty() {
            map.entry(aid).or_insert(s);
        }
    }
    map
}

fn read_failed_turns(db: &Connection, redactor: &Redactor) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    if !table(db, "turns")? {
        return Ok(out);
    }
    let has_swarms = table(db, "swarm_workers")?;
    let rows = all(
        db,
        "SELECT t.id,t.agent,coalesce(a.name,'Agent') AS agent_name,t.thread,t.channel,t.error,t.created \
         FROM turns t LEFT JOIN agents a ON a.id=t.agent \
         WHERE t.status='failed' AND t.agent IS NOT NULL AND t.agent!='' \
         ORDER BY t.seq DESC LIMIT 20",
        [],
    )?;
    for row in rows {
        if out.len() >= FAILED_TURN_LIMIT {
            break;
        }
        let tid = string(&row, "id");
        if has_swarms && exists(db, "SELECT 1 FROM swarm_workers WHERE worker_turn=?", [tid])? {
            continue;
        }
        let aid = string(&row, "agent");
        let ch = row["channel"].as_str().filter(|s| !s.is_empty());
        let th = row["thread"].as_str().filter(|s| !s.is_empty());
        let href = match (ch, th) {
            (Some(c), _) => format!("/rooms/{c}"),
            (None, Some(t)) => format!("/agents/{aid}/conversations/{t}"),
            (None, None) => format!("/agents/{aid}"),
        };
        let err = redactor.clean(string(&row, "error"));
        out.push(json!({
            "turnId": tid,
            "agentId": aid,
            "agentName": string(&row, "agent_name"),
            "error": if err.is_empty() { "Task failed".to_owned() } else { err },
            "href": href,
            "created": string(&row, "created"),
        }));
    }
    Ok(out)
}

fn index_recent_errors(
    failed_turns: &[Value],
    db: &Connection,
    now_ms: i64,
) -> Result<HashMap<String, (String, String)>> {
    let mut map = HashMap::new();
    let cutoff = iso(db, now_ms - ERROR_MOOD_WINDOW_MS)?;
    for item in failed_turns {
        let aid = string(item, "agentId").to_owned();
        let created = string(item, "created");
        if !aid.is_empty() && (created.is_empty() || created >= cutoff.as_str()) {
            map.entry(aid).or_insert_with(|| {
                (
                    string(item, "error").to_owned(),
                    string(item, "href").to_owned(),
                )
            });
        }
    }
    Ok(map)
}

fn enrich_agents(
    state: &AppState,
    db: &Connection,
    now_ms: i64,
    board: &Value,
    agent_project: &AgentProjectMap,
    swarm_by_agent: &HashMap<String, &Value>,
    recent_errors: &AgentProjectMap,
) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>)> {
    let has_comp = table(db, "agent_computers")?;
    let has_ctrl = table(db, "computer_control")?;
    let has_always = table(db, "computer_always_on")?;
    let has_waits = table(db, "computer_waits")?;
    let mut agents_out = Vec::new();
    let mut desktops_out = Vec::new();
    let mut enabled_desktops = Vec::new();

    for card in board["agents"].as_array().into_iter().flatten() {
        if card["hidden"] == true {
            continue;
        }
        let id = string(card, "id");
        let name = string(card, "name");
        let base_mood = string(card, "mood");
        let err_info = recent_errors.get(id);
        let mood = if base_mood == "idle" && err_info.is_some() {
            "error"
        } else {
            base_mood
        };

        let comp = state.computer.status(id, now_ms)?;
        let comp_state = string(&comp, "state");
        let comp_avail = comp["available"] == true;
        let comp_enabled = has_comp
            && one(
                db,
                "SELECT enabled FROM agent_computers WHERE agent=?",
                [id],
            )?
            .is_some_and(|r| r["enabled"] == 1);
        let ctrl_mode = if has_ctrl {
            one(db, "SELECT mode FROM computer_control WHERE agent=?", [id])?
                .map(|r| string(&r, "mode").to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "agent".into())
        } else {
            "agent".into()
        };
        let always_on =
            has_always && exists(db, "SELECT 1 FROM computer_always_on WHERE agent=?", [id])?;
        let waits_count: i64 = if has_waits {
            db.query_row(
                "SELECT count(*) FROM computer_waits w JOIN turns t ON t.id=w.turn \
                 WHERE w.agent=? AND w.state='waiting' AND t.status NOT IN('done','cancelled')",
                [id],
                |r| r.get(0),
            )
            .unwrap_or(0)
        } else {
            0
        };

        let swarm = swarm_by_agent.get(id).copied();
        let project = agent_project.get(id);
        let active = card.get("active").filter(|v| v.is_object());
        let place = active.and_then(|a| a["place"].as_str()).unwrap_or("Idle");
        let step = active
            .and_then(|a| a["step"].as_str())
            .or_else(|| err_info.map(|(e, _)| e.as_str()))
            .unwrap_or("");
        let href = active
            .and_then(|a| a["href"].as_str())
            .or_else(|| err_info.map(|(_, h)| h.as_str()))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("/agents/{id}"));

        if matches!(comp_state, "running" | "idle" | "starting") {
            desktops_out.push(json!({
                "agentId": id,
                "agentName": name,
                "state": comp_state,
                "controlMode": ctrl_mode,
                "stopsInMs": if always_on { Value::Null } else { comp["stopsInMs"].clone() },
                "alwaysOn": always_on,
                "width": comp["width"],
                "height": comp["height"],
                "place": place,
                "step": step,
                "screenshotUrl": format!("/api/agents/{id}/computer/screenshot"),
                "href": href,
            }));
        } else if comp_enabled && comp_avail {
            enabled_desktops.push(json!({
                "agentId": id,
                "agentName": name,
                "href": href,
            }));
        }

        agents_out.push(json!({
            "id": id,
            "name": name,
            "role": string(card, "role"),
            "model": string(card, "model"),
            "providerName": string(card, "providerName"),
            "mood": mood,
            "needsYou": card["needsYou"],
            "projectId": project.map(|(pid, _)| json!(pid)).unwrap_or(Value::Null),
            "projectName": project.map(|(_, pn)| json!(pn)).unwrap_or(Value::Null),
            "place": place,
            "step": step,
            "href": href,
            "computerState": comp_state,
            "computerEnabled": comp_enabled,
            "computerAvailable": comp_avail,
            "computerControlMode": ctrl_mode,
            "computerStopsInMs": if always_on { Value::Null } else { comp["stopsInMs"].clone() },
            "computerWaits": waits_count,
            "swarmActive": swarm.map(|s| s["running"].as_i64().unwrap_or(0)).unwrap_or(0),
            "swarmTotal": swarm.map(|s| s["total"].as_i64().unwrap_or(0)).unwrap_or(0),
            "swarmFailed": swarm.map(|s| s["failed"].as_i64().unwrap_or(0)).unwrap_or(0),
            "swarmStatus": swarm.map(|s| s["honestStatus"].clone()).unwrap_or(Value::Null),
            "lastError": err_info.map(|(e, _)| json!(e)).unwrap_or(Value::Null),
        }));
    }

    Ok((agents_out, desktops_out, enabled_desktops))
}

fn read_providers(state: &AppState, db: &Connection) -> Result<(Vec<Value>, usize)> {
    let mut out = Vec::new();
    let mut alerts = 0;
    if !table(db, "provider_instances")? {
        return Ok((out, alerts));
    }
    let list = provider_instances::list_from_db(state, db)?;
    let mut seen = HashSet::new();
    for p in list["providers"].as_array().into_iter().flatten() {
        let id = string(p, "id");
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let enabled = p["enabled"] == true;
        let name = string(p, "displayName");
        let kind = string(p, "kind");
        let label = if name.is_empty() { kind } else { name };
        let status_raw = string(p, "status");
        let auth_raw = p["auth"]["status"].as_str().unwrap_or("unknown");
        let (status, detail) = if !enabled {
            ("disabled", "Disabled")
        } else if status_raw == "not_installed" {
            alerts += 1;
            ("error", "Not installed")
        } else if auth_raw == "unauthenticated" {
            alerts += 1;
            ("error", "Sign-in needed")
        } else {
            ("ready", "Ready")
        };
        out.push(json!({
            "id": id,
            "name": label,
            "kind": kind,
            "enabled": enabled,
            "status": status,
            "detail": detail,
        }));
    }
    Ok((out, alerts))
}

fn read_machines(db: &Connection) -> Result<(Vec<Value>, usize)> {
    let mut out = Vec::new();
    let mut alerts = 0;
    if !table(db, "paired_machines")? {
        return Ok((out, alerts));
    }
    for row in all(
        db,
        "SELECT environment_id,name,state,status,version FROM paired_machines ORDER BY name,environment_id",
        [],
    )? {
        let state = string(&row, "state");
        let raw_status = string(&row, "status");
        let version = string(&row, "version");
        let (status, detail) = if state != "paired" {
            ("warn", state.to_owned())
        } else if raw_status.eq_ignore_ascii_case("online") {
            let d = if version.is_empty() {
                "Online".into()
            } else {
                format!("Online · v{version}")
            };
            ("ready", d)
        } else {
            alerts += 1;
            let d = if version.is_empty() {
                "Offline".into()
            } else {
                format!("Offline · v{version}")
            };
            ("error", d)
        };
        out.push(json!({
            "id": string(&row, "environment_id"),
            "name": string(&row, "name"),
            "status": status,
            "detail": detail,
        }));
    }
    Ok((out, alerts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn honest_swarm_status_never_marks_failed_or_empty_runs_completed() {
        assert_eq!(honest_swarm_status("running", 2, 1, 0, 0, 3), "running");
        assert_eq!(honest_swarm_status("done", 0, 4, 0, 0, 4), "completed");
        assert_eq!(honest_swarm_status("done", 0, 0, 4, 0, 4), "failed");
        assert_eq!(honest_swarm_status("done", 0, 3, 1, 0, 4), "partial");
        assert_eq!(honest_swarm_status("done", 0, 0, 0, 4, 4), "stopped");
        assert_eq!(honest_swarm_status("failed", 0, 2, 0, 0, 2), "failed");
    }

    #[test]
    fn monitor_aggregates_kpis_swarms_health_and_enforces_origin() -> crate::db::Result<()> {
        let env = super::super::tests::setup_seeded_board()?;
        let (state, now_ms) = (&env.1, env.1.config.now());
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        let db = &guard.connection;
        crate::swarm::store::ensure_schema(db)?;
        db.execute(
            "INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,state,created_at,updated_at) \
             VALUES ('mon-sw-1','t-direct','kira','SEO Audit','Audit SEO','done',?,?)",
            rusqlite::params![now_ms - 1000, now_ms - 500],
        )?;
        db.execute(
            "INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,state,error,created_at,updated_at) \
             VALUES ('mon-w1','mon-sw-1','w-1','Check','p1','m1','done','',?,?), \
                    ('mon-w2','mon-sw-1','w-2','Check','p1','m1','error','Bearer secret_tok_123 failed',?,?)",
            rusqlite::params![now_ms - 900, now_ms - 500, now_ms - 900, now_ms - 500],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,error,created,paused) \
             VALUES ('t-err','sora','Deploy','' ,'failed','sk-1234567890abcdef1234567890 failed','2026-12-09T15:04Z',0)",
            [],
        )?;

        let res = response(state, db, &[], &HeaderMap::new()).map_err(|e| e.message)?;
        assert_eq!(
            res.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let mon = read(state, db, &[], &HeaderMap::new()).map_err(|e| e.message)?;
        assert_eq!(mon["vulp"]["id"], crate::mcp::guide::ID);
        assert_eq!(mon["kpi"]["totalAgents"], 3);
        assert_eq!(mon["kpi"]["activeAgents"], 2);
        assert_eq!(mon["kpi"]["maxDesktops"], 2);
        assert!(mon["kpi"]["alerts"].as_u64().unwrap_or(0) >= 2);
        let swarms = mon["swarms"].as_array().ok_or("swarms")?;
        let sw = swarms
            .iter()
            .find(|s| s["id"] == "mon-sw-1")
            .ok_or("mon-sw-1")?;
        assert_eq!(sw["honestStatus"], "partial");
        assert!(sw["error"].as_str().unwrap_or("").contains("[redacted]"));
        let failed = mon["health"]["failedTurns"]
            .as_array()
            .ok_or("failedTurns")?;
        assert_eq!(failed.len(), 1);
        assert!(!failed[0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("sk-1234567890"));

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

    #[test]
    fn completed_handoffs_are_not_counted_as_active() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE local_projects(id TEXT PRIMARY KEY, name TEXT, deleted INTEGER DEFAULT 0, archived INTEGER DEFAULT 0, updated INTEGER DEFAULT 0);
             CREATE TABLE turns(id TEXT PRIMARY KEY, status TEXT);
             CREATE TABLE vulp_handoffs(id TEXT PRIMARY KEY, project TEXT, target_turn TEXT, created INTEGER);
             INSERT INTO local_projects VALUES('p1', 'Landing Page', 0, 0, 100);
             INSERT INTO turns VALUES('t-done', 'done'), ('t-run', 'running');
             INSERT INTO vulp_handoffs VALUES('h1', 'p1', 't-done', 9999999999999), ('h2', 'p1', 't-run', 1);",
        )?;
        let (projects, _) = read_projects(&db)?;
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["activeHandoffs"], 1);
        Ok(())
    }
}
