use super::*;

/// The folder a conversation works in, and whether it may write there.
pub struct Context {
    pub workspace: Option<(String, bool)>,
}
pub fn context(state: &AppState, db: &Connection, kind: &str, id: &str) -> Result<Context> {
    if !uuid(id) {
        return Err(error(404, "Conversation not found."));
    }
    let row = match kind {
        "agents" => one(db, "SELECT id FROM agents WHERE id=?", [id])?,
        "threads" => one(
            db,
            "SELECT id,agent FROM threads WHERE id=? AND deleted=0",
            [id],
        )?,
        "channels" => one(db, "SELECT id,project,lead FROM channels WHERE id=?", [id])?,
        _ => None,
    }
    .ok_or_else(|| error(404, "Conversation not found."))?;
    let project_context = if kind == "threads" {
        one(
            db,
            "SELECT project,folder FROM local_project_threads WHERE thread=?",
            [id],
        )?
    } else if kind == "channels" && row["project"].is_string() {
        Some(json!({"project":row["project"]}))
    } else {
        None
    };
    let mut agent = if kind == "agents" {
        Some(id.to_owned())
    } else if kind == "threads" {
        Some(string(&row, "agent").to_owned())
    } else {
        None
    };
    let mut workspace = None;
    let project = if let Some(context) = project_context {
        let project = projects::read(db, string(&context, "project"))?;
        let members = project["members"].as_array().ok_or_else(Failure::storage)?;
        if kind == "channels" {
            let channel_members = all(
                db,
                "SELECT agent FROM channel_members WHERE channel=?",
                [id],
            )?;
            agent = members
                .iter()
                .find(|m| channel_members.iter().any(|c| c["agent"] == m["agent"]))
                .map(|m| string(m, "agent").to_owned());
        }
        if let Some(agent) = &agent {
            let member = members
                .iter()
                .find(|m| m["agent"] == *agent)
                .ok_or_else(|| error(403, "Agent is not a project member."))?;
            if project["archived"] != true {
                let folders = project["folders"].as_array().ok_or_else(Failure::storage)?;
                if !folders.is_empty() {
                    let folder = context
                        .get("folder")
                        .filter(|v| v.is_string())
                        .or_else(|| folders.first())
                        .ok_or_else(Failure::storage)?;
                    if !folders.contains(folder) {
                        return Err(error(403, "Folder is not in this project."));
                    }
                    let path = folders::validate(state, folder, false, true)?;
                    workspace =
                        Some((path.to_string_lossy().into_owned(), member["write"] == true));
                }
            }
        }
        Some(string(&project, "id").to_owned())
    } else {
        None
    };
    if project.is_none() {
        if let Some(agent) = &agent {
            if let Ok(binding) = agent_folders::effective(state, db, agent) {
                workspace = Some((
                    binding.directory.to_string_lossy().into_owned(),
                    binding.write,
                ));
            }
        }
    }
    Ok(Context { workspace })
}
