use super::*;

pub(super) async fn dispatch(
    state: &AppState,
    turn: &Value,
    request: &str,
    args: &Value,
) -> Result<Value> {
    let turn_id = string(turn, "id");
    let follow_up = args["followUpAgent"].as_str();
    if follow_up.is_some() && args["wakeOnComplete"] != true {
        return Err(error(400, "Set wakeOnComplete to schedule a follow-up."));
    }
    let project_id = string(args, "project");
    let task = string(args, "task").trim();
    let swarm = wants_swarm(args, task);
    let clean_task = strip_swarm_prefix(task);
    if clean_task.is_empty() {
        return Err(error(400, "Enter a task for the specialist."));
    }
    let requested_section = args["section"].as_str().filter(|s| !s.is_empty());
    let create_new_section = requested_section.is_none() && args["newSection"] != false;
    let requested_agent = args["agent"].as_str().filter(|s| !s.is_empty());

    let (
        project_name,
        project_revision,
        existing_section,
        existing_names,
        agent_id,
        agent_name,
        chief_name,
    ) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let project = active_project(db, project_id)?;
        if let Some(recipient) = follow_up {
            require_project_member(db, project_id, recipient)?;
        }
        let chief_name = guide::display_name(db);
        let project_revision = one(
            db,
            "SELECT revision FROM local_projects WHERE id=?",
            [project_id],
        )?
        .and_then(|r| r["revision"].as_i64())
        .unwrap_or(1);
        let existing_names = all(
            db,
            "SELECT name FROM local_project_sections WHERE project=?",
            [project_id],
        )?
        .into_iter()
        .map(|row| string(&row, "name").to_owned())
        .collect::<Vec<_>>();
        let existing_section = if let Some(sec) = requested_section {
            let row = one(
                db,
                "SELECT channel AS id,name,archived FROM local_project_sections WHERE project=? AND channel=?",
                [project_id, sec],
            )?
            .ok_or_else(|| error(404, "Project section not found."))?;
            if row["archived"] == 1 {
                return Err(error(409, "Project section is archived."));
            }
            Some((
                string(&row, "id").to_owned(),
                string(&row, "name").to_owned(),
            ))
        } else if !create_new_section {
            let row = one(
                db,
                "SELECT channel AS id,name,archived FROM local_project_sections WHERE project=? AND archived=0 ORDER BY position,channel LIMIT 1",
                [project_id],
            )?
            .ok_or_else(|| error(404, "Project has no active sections."))?;
            Some((
                string(&row, "id").to_owned(),
                string(&row, "name").to_owned(),
            ))
        } else {
            None
        };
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
            project_revision,
            existing_section,
            existing_names,
            agent_id,
            agent_name,
            chief_name,
        )
    };

    let (section_id, section_name) = if let Some(found) = existing_section {
        found
    } else {
        let base_title = section_title_for(args, clean_task);
        let title = unique_section_name(&existing_names, &base_title);
        let created = features::api(
            state,
            &format!("/api/projects/{project_id}/sections"),
            Some(&json!({
                "id": ::uuid::Uuid::new_v4().to_string(),
                "revision": project_revision,
                "name": title,
            })),
        )
        .await?;
        let created_section = created["sections"]
            .as_array()
            .and_then(|sections| {
                sections
                    .iter()
                    .rev()
                    .find(|s| string(s, "name").eq_ignore_ascii_case(&title))
                    .or_else(|| sections.last())
            })
            .ok_or_else(Failure::storage)?;
        (
            string(created_section, "id").to_owned(),
            string(created_section, "name").to_owned(),
        )
    };

    let target_turn = ::uuid::Uuid::new_v4().to_string();
    let prefix = if swarm { "/swarm " } else { "" };
    let message_text = if agent_name.is_empty() {
        format!("{prefix}[Handoff from {chief_name}]\n{clean_task}")
    } else {
        format!("{prefix}[Handoff from {chief_name} → @{agent_name}]\n{clean_task}")
    };
    let mut body = json!({"id": target_turn, "text": message_text});
    if agent_id.is_empty() {
        body["automatic"] = json!(true);
    } else {
        body["recipient"] = json!(agent_id);
    }
    let url = format!("/rooms/{section_id}");
    let result = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        transaction(db, || {
            if let Some(existing) = existing_handoff_in_db(db, turn_id, request)? {
                return Ok(json!({"status": "dispatched", "handoff": existing}));
            }
            if guide::is_handoff_wake(turn) {
                followup::check(db, turn, args)?;
            }
            // Record the dispatch and enqueue its recipient together, before
            // the scheduler can start a fast specialist or a retry can race it.
            crate::turns::admission::create(
                state,
                db,
                &format!("/api/channels/{section_id}/turns"),
                "channels",
                &section_id,
                &body,
            )?;
            let saved = save_in_db(
                db,
                state.config.now(),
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
                    wake_on_complete: args["wakeOnComplete"] == true,
                },
            )?;
            if args["wakeOnComplete"] == true
                && (guide::eligible(turn) || guide::is_review_wake(turn))
            {
                followup::register(
                    db,
                    string(&saved["handoff"], "id"),
                    project_id,
                    &section_id,
                    follow_up,
                )?;
            }
            Ok(saved)
        })?
    };
    crate::turns::start_queued(state, &target_turn).await?;
    Ok(result)
}
