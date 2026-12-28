//! Project access follows the saved conversation. Tool arguments cannot choose it.
use super::*;

pub(crate) fn binding(db: &Connection, turn: &Value) -> Result<Option<Value>> {
    if let Some(thread) = turn["thread"].as_str() {
        one(
            db,
            "SELECT project,folder FROM local_project_threads WHERE thread=?",
            [thread],
        )
    } else if let Some(channel) = turn["channel"].as_str() {
        one(
            db,
            "SELECT project FROM channels WHERE id=? AND project IS NOT NULL",
            [channel],
        )
    } else {
        Ok(None)
    }
}

pub(crate) fn member(db: &Connection, project: &str, agent: &str) -> Result<bool> {
    let current = one(
        db,
        "SELECT p.archived,m.write FROM local_projects p
        JOIN local_project_members m ON m.project=p.id WHERE p.id=? AND p.deleted=0 AND m.agent=?",
        [project, agent],
    )?
    .ok_or_else(|| error(403, "Agent is not an active project member."))?;
    if current["archived"] == 1 {
        return Err(error(409, "Project is archived."));
    }
    Ok(current["write"] == 1)
}

/// Check the author as well as the project at the moment a tool is used.
pub(crate) fn project(db: &Connection, turn: &str, agent: &str) -> Result<Option<String>> {
    let row = one(
        db,
        "SELECT agent,thread,channel FROM turns WHERE id=?",
        [turn],
    )?
    .ok_or_else(|| error(404, "Task not found."))?;
    if row["agent"] != agent {
        return Err(error(403, "Task belongs to another agent."));
    }
    let Some(context) = binding(db, &row)? else {
        return Ok(None);
    };
    let id = string(&context, "project");
    member(db, id, agent)?;
    Ok(Some(id.to_owned()))
}

/// A conversation carrying project context must never fall back to a personal chat.
pub(crate) fn inherit(db: &Connection, source: &Value, thread: &str, agent: &str) -> Result<()> {
    if let Some(context) = binding(db, source)? {
        let project = string(&context, "project");
        member(db, project, agent)?;
        db.execute("INSERT INTO local_project_threads(thread,project,folder)
            VALUES(?,?,coalesce(nullif(?,''),(SELECT directory FROM local_project_folders WHERE project=? ORDER BY rowid LIMIT 1),''))",
            rusqlite::params![thread, project, context["folder"].as_str(), project])?;
    }
    Ok(())
}

/// New worker conversations start with the same project boundary as their coordinator.
pub(crate) fn worker(db: &Connection, parent: &str, thread: &str, agent: &str) -> Result<()> {
    let turn = one(db, "SELECT thread,channel FROM turns WHERE id=?", [parent])?
        .ok_or_else(Failure::storage)?;
    inherit(db, &turn, thread, agent)
}
