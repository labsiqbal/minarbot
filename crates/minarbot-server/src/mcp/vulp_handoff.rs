pub(crate) mod followup;
mod remote;
mod section;
use super::{features, guide, vulp_report, Result};
use crate::{
    data::{self, all, error, one, string, transaction},
    web::Failure,
    AppState,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const MAX_SUMMARY_CHARS: usize = 220;

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS vulp_handoffs(
            id TEXT PRIMARY KEY,
            turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
            request TEXT NOT NULL,
            kind TEXT NOT NULL CHECK(kind IN ('project_section','project_thread','agent_thread')),
            project TEXT,
            project_name TEXT NOT NULL DEFAULT '',
            section TEXT,
            section_name TEXT NOT NULL DEFAULT '',
            thread TEXT,
            agent TEXT NOT NULL,
            agent_name TEXT NOT NULL DEFAULT '',
            target_turn TEXT NOT NULL,
            summary TEXT NOT NULL,
            url TEXT NOT NULL,
            created INTEGER NOT NULL,
            reported INTEGER NOT NULL DEFAULT 0,
            wake_on_complete INTEGER NOT NULL DEFAULT 0,
            seen TEXT NOT NULL DEFAULT '',
            UNIQUE(turn, request)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS vulp_followups(
            handoff TEXT PRIMARY KEY REFERENCES vulp_handoffs(id) ON DELETE CASCADE,
            members TEXT NOT NULL,
            wake TEXT UNIQUE REFERENCES turns(id) ON DELETE CASCADE
        ) STRICT;",
    )?;
    let cols = all(db, "PRAGMA table_info(vulp_handoffs)", [])?;
    if !cols.iter().any(|c| c["name"] == "reported") {
        db.execute(
            "ALTER TABLE vulp_handoffs ADD COLUMN reported INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !cols.iter().any(|c| c["name"] == "wake_on_complete") {
        db.execute(
            "ALTER TABLE vulp_handoffs ADD COLUMN wake_on_complete INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !cols.iter().any(|c| c["name"] == "seen") {
        db.execute(
            "ALTER TABLE vulp_handoffs ADD COLUMN seen TEXT NOT NULL DEFAULT ''",
            [],
        )?;
        // The result the owner opened, as the Tasks tab names it. Work that
        // ended before the tab existed is not news.
        db.execute(
            "UPDATE vulp_handoffs SET seen=coalesce((SELECT t.status||':'||coalesce(CASE WHEN t.status='interrupted' THEN NULL ELSE t.attention_finished_at END,unixepoch(t.stopped_at),0)
                FROM turns t WHERE t.id=vulp_handoffs.target_turn AND t.status IN('done','failed','interrupted')),'')",
            [],
        )?;
    }
    Ok(())
}

pub(crate) fn declarations() -> Vec<Value> {
    let uuid = json!({"type":"string","pattern":"^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$"});
    let task = json!({"type":"string","minLength":1,"maxLength":8000});
    let swarm = json!({"type":"boolean"});
    let wake = json!({"type":"boolean","description":"Set true only when you must take a follow-up step after this specialist finishes (e.g., routing to QA or compiling a final report). Leave false for single-step handoffs so the zero-token status card notifies the owner."});
    vec![
        json!({
            "name": "handoff_to_project_section",
            "description": "Default handoff for Project work so brief, progress, and files live visibly inside a Project Section. By default (when `section` is omitted), automatically creates a fresh named Section using `sectionTitle` (or a title derived from `task`). Pass an existing `section` ID only when continuing work in an existing Section, or set `newSection: false` to reuse the first active Section. Set swarm=true when parallel subagent workers should run `/swarm` (requires agent swarmEnabled=true). Set wakeOnComplete=true when you need to continue a multi-step workflow after this handoff finishes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "project": uuid,
                    "section": uuid,
                    "followUpAgent": {"description":"When wakeOnComplete is true, lock the next step to the existing section member the owner chose.", "type":"string", "pattern":uuid["pattern"]},
                    "sectionTitle": {"type":"string","minLength":1,"maxLength":80},
                    "newSection": {"type":"boolean"},
                    "agent": uuid,
                    "swarm": swarm,
                    "wakeOnComplete": wake,
                    "task": task
                },
                "required": ["requestId", "project", "task"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "handoff_to_project_thread",
            "description": "Create a visible 1-on-1 Project thread when an isolated thread is specifically requested or when the Project has no active sections. Set swarm=true when parallel subagent workers should run `/swarm` (requires agent swarmEnabled=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "project": uuid,
                    "agent": uuid,
                    "title": {"type":"string","minLength":1,"maxLength":80},
                    "swarm": swarm,
                    "wakeOnComplete": wake,
                    "task": task
                },
                "required": ["requestId", "project", "agent", "task"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "handoff_to_agent_thread",
            "description": "Dispatch non-project specialist work into a visible direct thread owned by a local specialist agent on this machine or a specialist agent on an online paired machine (never hidden in backend). Set swarm=true when parallel subagent workers should run `/swarm` (requires agent swarmEnabled=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "agent": {"type":"string","minLength":1,"maxLength":320,"description":"Local specialist agent ID/name, or remote paired specialist '<agent>@<machine>' (for example 'Cyrus@LINC' or '<agentId>@<environmentId>')."},
                    "machine": {"type":"string","minLength":1,"maxLength":160,"description":"Optional paired machine environmentId or name (from list_guide_machines) when dispatching to a specialist on another paired machine."},
                    "title": {"type":"string","minLength":1,"maxLength":80},
                    "swarm": swarm,
                    "wakeOnComplete": wake,
                    "task": task
                },
                "required": ["requestId", "agent", "task"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_workspace_activity",
            "description": "Read live workspace overview: active agent turns, recent completed/failed handoffs (recentCompleted), active projects with sections and members, active swarms, running desktop count, and recent failed turns.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }),
    ]
}

pub(crate) fn append_interactive_tools(
    state: &AppState,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    specs.push(json!({
        "type": "function",
        "function": {
            "name": "ask_user",
            "description": "Pause this task and ask the user for necessary input. Supply a question and up to eight distinct choices, or an empty choices array for free text. User answer resumes this task; do not ask for passwords or credentials. Previously completed effects remain saved. Maximum eight questions per task.",
            "parameters": {
                "type": "object",
                "properties": {
                    "question": {"type": "string", "maxLength": 2000},
                    "choices": {
                        "type": "array",
                        "maxItems": 8,
                        "items": {"type": "string", "maxLength": 200}
                    }
                },
                "required": ["question", "choices"],
                "additionalProperties": false
            }
        }
    }));
    if crate::files::rich_html::available(state, turn) {
        specs.extend(crate::files::components::specs());
        if guide::eligible(turn) {
            specs.push(crate::computer::vault::requests::guide_spec());
        }
    }
    Ok(())
}

pub(crate) fn append_mcp_interactive_tools(
    state: &AppState,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    let mut native = Vec::new();
    append_interactive_tools(state, turn, &mut native)?;
    for spec in native {
        let f = &spec["function"];
        specs.push(json!({
            "name": f["name"],
            "description": f["description"],
            "inputSchema": f["parameters"],
            "scope": "orchestration",
            "native": true,
        }));
    }
    Ok(())
}

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "handoff_to_project_section"
            | "handoff_to_project_thread"
            | "handoff_to_agent_thread"
            | "list_workspace_activity"
    )
}

pub(crate) async fn call(
    state: &AppState,
    turn: &Value,
    name: &str,
    args: &Value,
) -> Result<Value> {
    if name == "list_workspace_activity" {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let data = vulp_report::workspace_activity(state, &lock.connection)?;
        return features::clean(state, &lock.connection, &data);
    }
    let turn_id = string(turn, "id");
    let request = string(args, "requestId");
    if let Some(existing) = existing_handoff(state, turn_id, request)? {
        return Ok(json!({"status": "dispatched", "handoff": existing}));
    }
    match name {
        "handoff_to_project_section" => section::dispatch(state, turn, request, args).await,
        "handoff_to_project_thread" => dispatch_project_thread(state, turn_id, request, args).await,
        "handoff_to_agent_thread" => dispatch_agent_thread(state, turn_id, request, args).await,
        _ => Err(error(403, "Vulp handoff tool is unavailable.")),
    }
}

pub(crate) fn for_turn(db: &Connection, turn_id: &str) -> Result<Vec<Value>> {
    if !data::table(db, "vulp_handoffs")? {
        return Ok(Vec::new());
    }
    let rows = all(
        db,
        "SELECT id,kind,project,project_name AS projectName,section,section_name AS sectionName,thread,agent,agent_name AS agentName,target_turn AS targetTurn,summary,url,created
         FROM vulp_handoffs WHERE turn=? ORDER BY rowid",
        [turn_id],
    )?;
    let has_remote_calls = data::table(db, "remote_agent_calls")?;
    rows.into_iter()
        .map(|mut row| {
            let target_turn = string(&row, "targetTurn");
            let status = if has_remote_calls {
                one(
                    db,
                    "SELECT state,status FROM remote_agent_calls WHERE delivery=?",
                    [target_turn],
                )?
                .filter(|rc| matches!(string(rc, "state"), "intent" | "sending" | "sent"))
                .map(|rc| {
                    let s = string(&rc, "status");
                    if s.is_empty() {
                        "queued".to_owned()
                    } else {
                        s.to_owned()
                    }
                })
            } else {
                None
            };
            let status = match status {
                Some(status) => status,
                None => one(
                    db,
                    "SELECT status,paused FROM turns WHERE id=?",
                    [target_turn],
                )?
                .map(|t| {
                    if t["paused"] == 1 {
                        "waiting".to_owned()
                    } else {
                        string(&t, "status").to_owned()
                    }
                })
                .unwrap_or_else(|| "queued".to_owned()),
            };
            row["targetStatus"] = json!(status);
            Ok(row)
        })
        .collect()
}

fn existing_handoff(state: &AppState, turn_id: &str, request: &str) -> Result<Option<Value>> {
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    existing_handoff_in_db(&lock.connection, turn_id, request)
}

fn existing_handoff_in_db(db: &Connection, turn_id: &str, request: &str) -> Result<Option<Value>> {
    let row = one(
        db,
        "SELECT id,kind,project,project_name AS projectName,section,section_name AS sectionName,thread,agent,agent_name AS agentName,target_turn AS targetTurn,summary,url,created
         FROM vulp_handoffs WHERE turn=? AND request=?",
        [turn_id, request],
    )?;
    Ok(row)
}

fn active_project(db: &Connection, project_id: &str) -> Result<Value> {
    let project = one(
        db,
        "SELECT id,name,archived FROM local_projects WHERE id=? AND deleted=0",
        [project_id],
    )?
    .ok_or_else(|| error(404, "Project not found."))?;
    if project["archived"] == 1 {
        return Err(error(409, "Project is archived."));
    }
    Ok(project)
}

fn target_agent(db: &Connection, agent_id: &str) -> Result<Value> {
    if agent_id == guide::ID {
        let chief_name = guide::display_name(db);
        return Err(error(
            400,
            format!("Choose a specialist agent, not {chief_name}."),
        ));
    }
    let agent = one(db, "SELECT id,name FROM agents WHERE id=?", [agent_id])?
        .ok_or_else(|| error(404, "Agent not found."))?;
    if data::agents::hidden(db, agent_id)? {
        return Err(error(
            409,
            "Restore the target agent before handing off work.",
        ));
    }
    Ok(agent)
}

fn require_project_member(db: &Connection, project_id: &str, agent_id: &str) -> Result<Value> {
    let agent = target_agent(db, agent_id)?;
    let is_member = data::exists(
        db,
        "SELECT 1 FROM local_project_members WHERE project=? AND agent=?",
        [project_id, agent_id],
    )?;
    if !is_member {
        return Err(error(
            400,
            "Agent is not a member of this project. Propose add_project_member first.",
        ));
    }
    Ok(agent)
}

fn wants_swarm(args: &Value, task: &str) -> bool {
    if args["swarm"] == true {
        return true;
    }
    let trimmed = task.trim_start();
    matches!(
        trimmed.strip_prefix("/swarm"),
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace)
    )
}

fn strip_swarm_prefix(task: &str) -> &str {
    let trimmed = task.trim_start();
    match trimmed.strip_prefix("/swarm") {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => task,
    }
}

fn require_swarm_enabled(db: &Connection, agent_id: &str, agent_name: &str) -> Result<()> {
    if !data::agents::swarm::is_enabled(db, agent_id)? {
        return Err(error(
            409,
            format!(
                "Agent {agent_name} does not have Subagent Swarm enabled. Propose update_agent with swarmEnabled=true first before dispatching a swarm handoff."
            ),
        ));
    }
    Ok(())
}

fn summarize(text: &str) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = trimmed.chars().take(MAX_SUMMARY_CHARS).collect();
    if trimmed.chars().count() > MAX_SUMMARY_CHARS {
        out.push('…');
    }
    out
}

fn section_title_for(args: &Value, clean_task: &str) -> String {
    let raw = args["sectionTitle"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let line = clean_task
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("New task");
            let words = line
                .split_whitespace()
                .take(6)
                .collect::<Vec<_>>()
                .join(" ");
            let mut title: String = words.chars().take(56).collect();
            while title.ends_with(['.', ',', ':', ';', '-', ' ']) {
                title.pop();
            }
            if title.is_empty() {
                "New task".into()
            } else {
                title
            }
        });
    raw.chars().take(72).collect()
}

fn unique_section_name(existing: &[String], base: &str) -> String {
    let taken = |candidate: &str| {
        existing
            .iter()
            .any(|name| name.eq_ignore_ascii_case(candidate))
    };
    if !taken(base) {
        return base.to_owned();
    }
    for n in 2..=99 {
        let suffix = format!(" {n}");
        let trimmed: String = base.chars().take(80 - suffix.len()).collect();
        let candidate = format!("{trimmed}{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!(
        "{} {}",
        base.chars().take(68).collect::<String>(),
        &::uuid::Uuid::new_v4().to_string()[..8]
    )
}

async fn dispatch_project_thread(
    state: &AppState,
    turn_id: &str,
    request: &str,
    args: &Value,
) -> Result<Value> {
    let project_id = string(args, "project");
    let agent_id = string(args, "agent");
    let task = string(args, "task").trim();
    let swarm = wants_swarm(args, task);
    let clean_task = strip_swarm_prefix(task);
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| summarize(clean_task).chars().take(64).collect());
    let now = state.config.now();

    let (project_name, agent_name, chief_name, thread_id) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let project = active_project(db, project_id)?;
        let agent = require_project_member(db, project_id, agent_id)?;
        let agent_name = string(&agent, "name").to_owned();
        if swarm {
            require_swarm_enabled(db, agent_id, &agent_name)?;
        }
        let chief_name = guide::display_name(db);
        let folder = one(
            db,
            "SELECT directory FROM local_project_folders WHERE project=? ORDER BY rowid LIMIT 1",
            [project_id],
        )?
        .map(|row| string(&row, "directory").to_owned())
        .unwrap_or_default();
        let thread_id = ::uuid::Uuid::new_v4().to_string();
        transaction(db, || {
            db.execute(
                "INSERT INTO threads(id,agent,name) VALUES(?,?,?)",
                params![thread_id, agent_id, title],
            )?;
            db.execute(
                "INSERT INTO local_project_threads(thread,project,folder) VALUES(?,?,?)",
                params![thread_id, project_id, folder],
            )?;
            db.execute(
                "UPDATE local_projects SET updated=? WHERE id=?",
                params![now, project_id],
            )?;
            Ok(())
        })?;
        (
            string(&project, "name").to_owned(),
            agent_name,
            chief_name,
            thread_id,
        )
    };

    let target_turn = ::uuid::Uuid::new_v4().to_string();
    let prefix = if swarm { "/swarm " } else { "" };
    let body = json!({
        "id": target_turn,
        "text": format!("{prefix}[Handoff from {chief_name}]\n{clean_task}"),
    });
    features::api(
        state,
        &format!("/api/threads/{thread_id}/turns"),
        Some(&body),
    )
    .await?;

    let url = format!("/agents/{agent_id}/conversations/{thread_id}");
    save_handoff(
        state,
        HandoffRecord {
            turn_id,
            request,
            kind: "project_thread",
            project: Some(project_id),
            project_name: &project_name,
            section: None,
            section_name: "",
            thread: Some(&thread_id),
            agent: agent_id,
            agent_name: &agent_name,
            target_turn: &target_turn,
            summary: &summarize(clean_task),
            url: &url,
            wake_on_complete: args["wakeOnComplete"] == true,
        },
    )
}

async fn dispatch_agent_thread(
    state: &AppState,
    turn_id: &str,
    request: &str,
    args: &Value,
) -> Result<Value> {
    let agent_arg = string(args, "agent").trim();
    let raw_machine = args["machine"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let task = string(args, "task").trim();
    let swarm = wants_swarm(args, task);
    let clean_task = strip_swarm_prefix(task);
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| summarize(clean_task).chars().take(64).collect());

    let local_resolution = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let machine_arg = raw_machine.filter(|m| {
            let is_local = m.eq_ignore_ascii_case("this device")
                || (data::table(db, "environment_identity").ok() == Some(true)
                    && one(
                        db,
                        "SELECT environment_id AS id,name FROM environment_identity WHERE singleton=1",
                        [],
                    )
                    .ok()
                    .flatten()
                    .is_some_and(|env| {
                        string(&env, "id").eq_ignore_ascii_case(m)
                            || string(&env, "name").eq_ignore_ascii_case(m)
                    }));
            !is_local
        });
        if machine_arg.is_none() && !agent_arg.contains('@') {
            if agent_arg == guide::ID {
                let chief_name = guide::display_name(db);
                return Err(error(
                    400,
                    format!("Choose a specialist agent, not {chief_name}."),
                ));
            }
            let local_matches = all(
                db,
                "SELECT id FROM agents WHERE id<>? AND (id=? OR lower(name)=lower(?)) ORDER BY (id=?) DESC LIMIT 2",
                [guide::ID, agent_arg, agent_arg, agent_arg],
            )?;
            if local_matches.len() == 1
                || local_matches.first().is_some_and(|r| r["id"] == agent_arg)
            {
                let id = string(&local_matches[0], "id").to_owned();
                let agent = target_agent(db, &id)?;
                let name = string(&agent, "name").to_owned();
                if swarm {
                    require_swarm_enabled(db, &id, &name)?;
                }
                Ok(Some((id, name, guide::display_name(db))))
            } else if local_matches.len() > 1 {
                return Err(error(
                    409,
                    format!("Multiple local agents match '{agent_arg}'. Use the exact agent ID."),
                ));
            } else {
                Ok(None)
            }
        } else {
            Err(machine_arg.map(str::to_owned))
        }
    };

    let (agent_id, agent_name, chief_name) = match local_resolution {
        Ok(Some(local)) => local,
        Ok(None) => return remote::dispatch(state, turn_id, request, args, None).await,
        Err(machine_arg) => {
            return remote::dispatch(state, turn_id, request, args, machine_arg.as_deref()).await;
        }
    };

    let thread_res = features::api(
        state,
        &format!("/api/agents/{agent_id}/threads"),
        Some(&json!({"id": ::uuid::Uuid::new_v4().to_string(), "name": title})),
    )
    .await?;
    let thread_id = string(&thread_res, "id").to_owned();
    if thread_id.is_empty() {
        return Err(Failure::storage());
    }

    let target_turn = ::uuid::Uuid::new_v4().to_string();
    let prefix = if swarm { "/swarm " } else { "" };
    let body = json!({
        "id": target_turn,
        "text": format!("{prefix}[Handoff from {chief_name}]\n{clean_task}"),
    });
    features::api(
        state,
        &format!("/api/threads/{thread_id}/turns"),
        Some(&body),
    )
    .await?;

    let url = format!("/agents/{agent_id}/conversations/{thread_id}");
    save_handoff(
        state,
        HandoffRecord {
            turn_id,
            request,
            kind: "agent_thread",
            project: None,
            project_name: "",
            section: None,
            section_name: "",
            thread: Some(&thread_id),
            agent: &agent_id,
            agent_name: &agent_name,
            target_turn: &target_turn,
            summary: &summarize(clean_task),
            url: &url,
            wake_on_complete: args["wakeOnComplete"] == true,
        },
    )
}

struct HandoffRecord<'a> {
    turn_id: &'a str,
    request: &'a str,
    kind: &'a str,
    project: Option<&'a str>,
    project_name: &'a str,
    section: Option<&'a str>,
    section_name: &'a str,
    thread: Option<&'a str>,
    agent: &'a str,
    agent_name: &'a str,
    target_turn: &'a str,
    summary: &'a str,
    url: &'a str,
    wake_on_complete: bool,
}

fn save_handoff(state: &AppState, rec: HandoffRecord<'_>) -> Result<Value> {
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    save_in_db(&lock.connection, state.config.now(), rec)
}

fn save_in_db(db: &Connection, created: i64, rec: HandoffRecord<'_>) -> Result<Value> {
    let id = ::uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,thread,agent,agent_name,target_turn,summary,url,created,wake_on_complete)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            id,
            rec.turn_id,
            rec.request,
            rec.kind,
            rec.project,
            rec.project_name,
            rec.section,
            rec.section_name,
            rec.thread,
            rec.agent,
            rec.agent_name,
            rec.target_turn,
            rec.summary,
            rec.url,
            created,
            i64::from(rec.wake_on_complete),
        ],
    )?;
    Ok(json!({
        "status": "dispatched",
        "handoff": {
            "id": id,
            "kind": rec.kind,
            "project": rec.project,
            "projectName": rec.project_name,
            "section": rec.section,
            "sectionName": rec.section_name,
            "thread": rec.thread,
            "agent": rec.agent,
            "agentName": rec.agent_name,
            "targetTurn": rec.target_turn,
            "targetStatus": "queued",
            "summary": rec.summary,
            "url": rec.url,
            "created": created,
            "wakeOnComplete": rec.wake_on_complete,
        }
    }))
}
