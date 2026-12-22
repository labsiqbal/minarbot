use super::*;

const ROUTE_AT_LEAST: f64 = 0.55;
const ENTITY_AT_LEAST: f64 = 0.5;

const INTENTS: [(&str, &str, &str); 5] = [
    (
        "project_handoff",
        "Work that belongs to an active Project (creating pages/features, coding, audits, research, or deliverables inside a project).",
        "Route via `handoff_to_project_section` by default whenever the matched Project has an active section (use `handoff_to_project_thread` only for isolated 1-on-1 tasks or when no section exists). Propose `add_project_member` first if the agent is not yet a member, and if parallel subagent swarm execution is requested, verify `swarmEnabled` via `list_guide_agents` (proposing `update_agent` with `swarmEnabled: true` if false) and pass `swarm: true` on the handoff.",
    ),
    (
        "general_handoff",
        "Specialist task that should be delegated to a named agent in a visible direct thread outside any Project.",
        "Delegate via `handoff_to_agent_thread` to the right specialist agent rather than executing specialist work directly.",
    ),
    (
        "workspace_setup",
        "Creating or modifying agents, projects, routines, connected apps, machines, or Minarbot settings.",
        "Use `show_surface` (interactive inline form/picker) or `ask_user` when choices or details need owner input before proposing changes with feature tools (each write returns an Apply/Cancel card).",
    ),
    (
        "diagnose",
        "Investigating failed turns, errors, provider/computer/machine health, or status across the workspace.",
        "Inspect live workspace state with `list_workspace_activity` and read tools before reporting findings or proposing fixes.",
    ),
    (
        "direct_chat",
        "Questions, explanations, guidance, or casual conversation handled directly by Vulp.",
        "Answer clearly and concisely, linking relevant screens with `open_guide_screen` when helpful.",
    ),
];

struct RouteCandidate {
    decider: Decider,
    turn: Value,
    chief_name: String,
    chief_role: String,
    projects: Vec<Value>,
    agents: Vec<Value>,
}

fn route_candidate(
    state: &AppState,
    db: &Connection,
    turn_id: &str,
) -> Result<Option<RouteCandidate>> {
    let Some(turn) = one(db, "SELECT * FROM turns WHERE id=?", [turn_id])? else {
        return Ok(None);
    };
    if turn["agent"] != crate::mcp::guide::ID
        || !crate::mcp::guide::eligible(&turn)
        || string(&turn, "text").trim().is_empty()
    {
        return Ok(None);
    }
    let Some(decider) = decider(state, db, Use::Routing)? else {
        return Ok(None);
    };
    if !data::table(db, "vulp_routes")? {
        return Ok(None);
    }
    if db
        .execute(
            "INSERT OR IGNORE INTO vulp_routes(turn,intent) VALUES(?,'')",
            [turn_id],
        )
        .ok()
        != Some(1)
    {
        return Ok(None);
    }
    let projects = all(
        db,
        "SELECT id,name,description FROM local_projects WHERE deleted=0 AND archived=0 ORDER BY updated DESC,rowid DESC LIMIT 15",
        [],
    )?
    .into_iter()
    .map(|mut p| {
        let pid = string(&p, "id").to_owned();
        p["sections"] = json!(all(
            db,
            "SELECT channel AS id,name FROM local_project_sections WHERE project=? AND archived=0 ORDER BY position,channel LIMIT 8",
            [&pid],
        )?);
        Ok(p)
    })
    .collect::<Result<Vec<_>>>()?;
    let mut agents = all(
        db,
        "SELECT a.id,a.name,a.role FROM agents a LEFT JOIN agent_visibility v ON v.agent=a.id WHERE a.id<>? AND coalesce(v.hidden,0)=0 ORDER BY a.rowid LIMIT 20",
        [crate::mcp::guide::ID],
    )?;
    for remote in crate::computer::remote::roster(db, true)
        .unwrap_or_default()
        .into_iter()
        .take(10)
    {
        agents.push(json!({
            "id": remote["id"],
            "name": remote["name"],
            "role": remote["role"],
        }));
    }
    let (chief_name, chief_role) = crate::mcp::guide::identity(db);
    Ok(Some(RouteCandidate {
        decider,
        turn,
        chief_name,
        chief_role,
        projects,
        agents,
    }))
}

pub(crate) async fn route_vulp(state: &AppState, turn_id: &str) {
    let RouteCandidate {
        decider,
        turn,
        chief_name,
        chief_role,
        projects,
        agents,
    } = {
        let Ok(guard) = state.database.lock() else {
            return;
        };
        let Ok(Some(cand)) = route_candidate(state, &guard.connection, turn_id) else {
            return;
        };
        cand
    };

    let intent_criteria: serde_json::Map<String, Value> = INTENTS
        .iter()
        .map(|(k, desc, _)| ((*k).to_owned(), json!(desc)))
        .collect();
    let mut questions = json!({
        "intent": {
            "type": "choice",
            "instructions": format!("Classify what the owner is asking {chief_name} ({chief_role}) to do."),
            "criteria": intent_criteria,
        }
    });

    if !projects.is_empty() {
        let mut proj_criteria = serde_json::Map::new();
        for (idx, p) in projects.iter().enumerate() {
            let desc = format!(
                "{} — {}",
                string(p, "name"),
                clip(string(p, "description"), 240)
            );
            proj_criteria.insert(format!("project_{idx}"), json!(desc));
        }
        proj_criteria.insert(
            "none".into(),
            json!("Not tied to any active project listed above."),
        );
        questions["project"] = json!({
            "type": "choice",
            "instructions": "Which active Project (if any) does this request target?",
            "criteria": proj_criteria,
        });
    }

    if !agents.is_empty() {
        let mut agent_criteria = serde_json::Map::new();
        for (idx, a) in agents.iter().enumerate() {
            let desc = format!("{} ({})", string(a, "name"), string(a, "role"));
            agent_criteria.insert(format!("agent_{idx}"), json!(desc));
        }
        agent_criteria.insert(
            "none".into(),
            json!("No single specialist agent specified or best suited yet."),
        );
        questions["agent"] = json!({
            "type": "choice",
            "instructions": "Which specialist agent (if any) should handle this request?",
            "criteria": agent_criteria,
        });
    }

    let situation = json!({
        "chiefOfStaff": {"name": chief_name, "role": chief_role},
        "prompt": clip(string(&turn, "text"), 6000),
        "projects": projects.iter().map(|p| json!({"name": p["name"], "sections": p["sections"]})).collect::<Vec<_>>(),
        "agents": agents.iter().map(|a| json!({"name": a["name"], "role": a["role"]})).collect::<Vec<_>>(),
    });
    let call = Call {
        turn: turn_id,
        agent: crate::mcp::guide::ID,
        phase: "decision_vulp_route",
        purpose: "routing",
    };
    let Some(answers) = decider.decide(state, call, &situation, &questions).await else {
        return;
    };
    let Some((intent, confidence)) = chosen(&answers["intent"]) else {
        return;
    };
    if confidence < ROUTE_AT_LEAST || !INTENTS.iter().any(|(k, ..)| *k == intent) {
        return;
    }

    let picked_project = chosen(&answers["project"])
        .filter(|(c, p)| *p >= ENTITY_AT_LEAST && *c != "none")
        .and_then(|(c, _)| c.strip_prefix("project_")?.parse::<usize>().ok())
        .and_then(|i| projects.get(i));
    let (project_id, project_name, section_id) = match picked_project {
        Some(p) => (
            string(p, "id"),
            string(p, "name"),
            p["sections"]
                .as_array()
                .and_then(|s| s.first())
                .map(|s| string(s, "id"))
                .unwrap_or(""),
        ),
        None => ("", "", ""),
    };

    let picked_agent = chosen(&answers["agent"])
        .filter(|(c, p)| *p >= ENTITY_AT_LEAST && *c != "none")
        .and_then(|(c, _)| c.strip_prefix("agent_")?.parse::<usize>().ok())
        .and_then(|i| agents.get(i));
    let (agent_id, agent_name) = match picked_agent {
        Some(a) => (string(a, "id"), string(a, "name")),
        None => ("", ""),
    };

    let summary = build_summary(intent, project_name, agent_name);
    if let Ok(guard) = state.database.lock() {
        let _ = guard.connection.execute(
            "UPDATE vulp_routes SET intent=?,project=?,project_name=?,section=?,agent=?,agent_name=?,confidence=?,summary=? WHERE turn=?",
            params![
                intent,
                project_id,
                project_name,
                section_id,
                agent_id,
                agent_name,
                confidence,
                summary,
                turn_id,
            ],
        );
    }
}

fn build_summary(intent: &str, project_name: &str, agent_name: &str) -> String {
    let base = match intent {
        "project_handoff" => "Project Handoff",
        "general_handoff" => "Agent Handoff",
        "workspace_setup" => "Workspace Setup",
        "diagnose" => "Workspace Diagnostics",
        _ => "Direct Answer",
    };
    let mut parts = vec![base.to_owned()];
    if !project_name.is_empty() {
        parts.push(project_name.to_owned());
    }
    if !agent_name.is_empty() {
        parts.push(agent_name.to_owned());
    }
    parts.join(" → ")
}

pub(crate) fn vulp_route_hint(db: &Connection, turn_id: &str) -> Result<String> {
    if !data::table(db, "vulp_routes")? {
        return Ok(String::new());
    }
    let Some(row) = one(
        db,
        "SELECT intent,project,project_name,section,agent,agent_name,confidence,summary FROM vulp_routes WHERE turn=?",
        [turn_id],
    )?
    else {
        return Ok(String::new());
    };
    let intent = string(&row, "intent");
    let Some((_, _, hint)) = INTENTS.iter().find(|(k, ..)| *k == intent) else {
        return Ok(String::new());
    };
    let mut target_bits = Vec::new();
    let project_name = string(&row, "project_name");
    let project_id = string(&row, "project");
    let agent_name = string(&row, "agent_name");
    let agent_id = string(&row, "agent");
    if !project_name.is_empty() {
        target_bits.push(format!("project `{project_name}` (id: `{project_id}`)"));
    }
    if !agent_name.is_empty() {
        target_bits.push(format!("agent `{agent_name}` (id: `{agent_id}`)"));
    }
    let target = if target_bits.is_empty() {
        String::new()
    } else {
        format!(" Matched target: {}.", target_bits.join(", "))
    };
    Ok(format!(
        "\n\nDecision Model intake route (`{intent}`, summary: `{}`). {hint}{target}",
        string(&row, "summary")
    ))
}

pub(crate) fn vulp_route_for_turn(db: &Connection, turn_id: &str) -> Result<Value> {
    if !data::table(db, "vulp_routes")? {
        return Ok(Value::Null);
    }
    let Some(row) = one(
        db,
        "SELECT intent,project,project_name,section,agent,agent_name,confidence,summary FROM vulp_routes WHERE turn=? AND intent<>''",
        [turn_id],
    )?
    else {
        return Ok(Value::Null);
    };
    Ok(json!({
        "intent": row["intent"],
        "project": row["project"],
        "projectName": row["project_name"],
        "section": row["section"],
        "agent": row["agent"],
        "agentName": row["agent_name"],
        "confidence": row["confidence"],
        "summary": row["summary"],
    }))
}
