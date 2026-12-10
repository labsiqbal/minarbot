use super::{features, guide, Result};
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
            UNIQUE(turn, request)
        ) STRICT;",
    )?;
    Ok(())
}

pub(crate) fn declarations() -> Vec<Value> {
    let uuid = json!({"type":"string","pattern":"^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$"});
    let task = json!({"type":"string","minLength":1,"maxLength":8000});
    let swarm = json!({"type":"boolean"});
    vec![
        json!({
            "name": "handoff_to_project_section",
            "description": "Default handoff for Project work whenever the Project has an active section (channel), so the brief, progress, and files live visibly inside the Project room. Set swarm=true when parallel subagent workers should run `/swarm` (requires agent swarmEnabled=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "project": uuid,
                    "section": uuid,
                    "agent": uuid,
                    "swarm": swarm,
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
                    "task": task
                },
                "required": ["requestId", "project", "agent", "task"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "handoff_to_agent_thread",
            "description": "Dispatch non-project specialist work into a visible direct thread owned by that agent (never hidden in backend). Set swarm=true when parallel subagent workers should run `/swarm` (requires agent swarmEnabled=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "agent": uuid,
                    "title": {"type":"string","minLength":1,"maxLength":80},
                    "swarm": swarm,
                    "task": task
                },
                "required": ["requestId", "agent", "task"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_workspace_activity",
            "description": "Read live workspace overview: active agent turns, active projects with sections and members, active swarms, running desktop count, and recent failed turns.",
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
        let data = workspace_activity(state, &lock.connection)?;
        return features::clean(state, &lock.connection, &data);
    }
    let turn_id = string(turn, "id");
    let request = string(args, "requestId");
    if let Some(existing) = existing_handoff(state, turn_id, request)? {
        return Ok(json!({"status": "dispatched", "handoff": existing}));
    }
    match name {
        "handoff_to_project_section" => dispatch_section(state, turn_id, request, args).await,
        "handoff_to_project_thread" => dispatch_project_thread(state, turn_id, request, args).await,
        "handoff_to_agent_thread" => dispatch_agent_thread(state, turn_id, request, args).await,
        _ => Err(error(403, "Guide tool is unavailable.")),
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
    rows.into_iter()
        .map(|mut row| {
            let status = one(
                db,
                "SELECT status,paused FROM turns WHERE id=?",
                [string(&row, "targetTurn")],
            )?
            .map(|t| {
                if t["paused"] == 1 {
                    "waiting".to_owned()
                } else {
                    string(&t, "status").to_owned()
                }
            })
            .unwrap_or_else(|| "queued".to_owned());
            row["targetStatus"] = json!(status);
            Ok(row)
        })
        .collect()
}

fn existing_handoff(state: &AppState, turn_id: &str, request: &str) -> Result<Option<Value>> {
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    let row = one(
        &lock.connection,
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
        return Err(error(400, "Choose a specialist agent, not Vulp."));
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

async fn dispatch_section(
    state: &AppState,
    turn_id: &str,
    request: &str,
    args: &Value,
) -> Result<Value> {
    let project_id = string(args, "project");
    let task = string(args, "task").trim();
    let swarm = wants_swarm(args, task);
    let clean_task = strip_swarm_prefix(task);
    let requested_section = args["section"].as_str().filter(|s| !s.is_empty());
    let requested_agent = args["agent"].as_str().filter(|s| !s.is_empty());

    let (project_name, section_id, section_name, agent_id, agent_name) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let project = active_project(db, project_id)?;
        let section = if let Some(sec) = requested_section {
            one(
                db,
                "SELECT channel AS id,name,archived FROM local_project_sections WHERE project=? AND channel=?",
                [project_id, sec],
            )?
            .ok_or_else(|| error(404, "Project section not found."))?
        } else {
            one(
                db,
                "SELECT channel AS id,name,archived FROM local_project_sections WHERE project=? AND archived=0 ORDER BY position,channel LIMIT 1",
                [project_id],
            )?
            .ok_or_else(|| error(404, "Project has no active sections."))?
        };
        if section["archived"] == 1 {
            return Err(error(409, "Project section is archived."));
        }
        let (agent_id, agent_name) = if let Some(agent) = requested_agent {
            let row = require_project_member(db, project_id, agent)?;
            let name = string(&row, "name").to_owned();
            if swarm {
                require_swarm_enabled(db, agent, &name)?;
            }
            (string(&row, "id").to_owned(), name)
        } else if swarm {
            return Err(error(
                400,
                "Specify a target agent when dispatching a swarm handoff.",
            ));
        } else {
            (String::new(), String::new())
        };
        (
            string(&project, "name").to_owned(),
            string(&section, "id").to_owned(),
            string(&section, "name").to_owned(),
            agent_id,
            agent_name,
        )
    };

    let target_turn = ::uuid::Uuid::new_v4().to_string();
    let prefix = if swarm { "/swarm " } else { "" };
    let message_text = if agent_name.is_empty() {
        format!("{prefix}[Handoff from Vulp]\n{clean_task}")
    } else {
        format!("{prefix}[Handoff from Vulp → @{agent_name}]\n{clean_task}")
    };
    let mut body = json!({"id": target_turn, "text": message_text});
    if agent_id.is_empty() {
        body["automatic"] = json!(true);
    } else {
        body["recipient"] = json!(agent_id);
    }
    features::api(
        state,
        &format!("/api/channels/{section_id}/turns"),
        Some(&body),
    )
    .await?;

    let url = format!("/rooms/{section_id}");
    save_handoff(
        state,
        HandoffRecord {
            turn_id,
            request,
            kind: "project_section",
            project: Some(project_id),
            project_name: &project_name,
            section: Some(&section_id),
            section_name: &section_name,
            thread: None,
            agent: &agent_id,
            agent_name: &agent_name,
            target_turn: &target_turn,
            summary: &summarize(clean_task),
            url: &url,
        },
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

    let (project_name, agent_name, thread_id) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let project = active_project(db, project_id)?;
        let agent = require_project_member(db, project_id, agent_id)?;
        let agent_name = string(&agent, "name").to_owned();
        if swarm {
            require_swarm_enabled(db, agent_id, &agent_name)?;
        }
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
        (string(&project, "name").to_owned(), agent_name, thread_id)
    };

    let target_turn = ::uuid::Uuid::new_v4().to_string();
    let prefix = if swarm { "/swarm " } else { "" };
    let body = json!({
        "id": target_turn,
        "text": format!("{prefix}[Handoff from Vulp]\n{clean_task}"),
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
        },
    )
}

async fn dispatch_agent_thread(
    state: &AppState,
    turn_id: &str,
    request: &str,
    args: &Value,
) -> Result<Value> {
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

    let agent_name = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let agent = target_agent(db, agent_id)?;
        let name = string(&agent, "name").to_owned();
        if swarm {
            require_swarm_enabled(db, agent_id, &name)?;
        }
        name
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
        "text": format!("{prefix}[Handoff from Vulp]\n{clean_task}"),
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
            agent: agent_id,
            agent_name: &agent_name,
            target_turn: &target_turn,
            summary: &summarize(clean_task),
            url: &url,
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
}

fn save_handoff(state: &AppState, rec: HandoffRecord<'_>) -> Result<Value> {
    let id = ::uuid::Uuid::new_v4().to_string();
    let created = state.config.now();
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    lock.connection.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,thread,agent,agent_name,target_turn,summary,url,created)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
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
        }
    }))
}

fn workspace_activity(state: &AppState, db: &Connection) -> Result<Value> {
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
    Ok(json!({
        "activeTurns": active_turns,
        "projects": projects,
        "activeSwarms": active_swarms,
        "runningComputersCount": running_computers,
        "recentErrors": recent_errors,
    }))
}
