//! Only deliberately shared notes and activity metadata cross conversations.
use super::*;
use rusqlite::params;

pub(crate) fn validate(state: &AppState, db: &Connection, project: &str, text: &str) -> Result<()> {
    let secrets = crate::mcp::secrets::project(state, db, Some(project))?;
    if crate::turns::diagnostics::text(text, &secrets) != text
        || [
            "github_pat_",
            "ghp_",
            "gho_",
            "glpat-",
            "-----BEGIN PRIVATE KEY",
        ]
        .iter()
        .any(|prefix| text.contains(prefix))
    {
        return Err(error(
            400,
            "Remove credentials before sharing a project note.",
        ));
    }
    Ok(())
}

pub(crate) fn record(
    db: &Connection,
    project: &str,
    note: &Value,
    kind: &str,
    source: Option<&Value>,
) -> Result<()> {
    let turn = source.unwrap_or(&Value::Null);
    db.execute("INSERT INTO project_memory_changes(project,note,revision,kind,agent,channel,thread,turn,created)
        VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(project,note,revision) DO NOTHING",
        params![project,string(note,"id"),note["revision"].as_i64(),kind,
        turn["agent"].as_str(),turn["channel"].as_str(),turn["thread"].as_str(),turn["id"].as_str(),crate::config::now()])?;
    Ok(())
}

/// A new progress report replaces this author's previous report in the
/// same conversation. Explicit edits still require the current revision.
pub(crate) fn status(db: &Connection, project: &str, turn: &Value) -> Result<Option<Value>> {
    one(
        db,
        "SELECT m.id,m.text,m.revision,m.removed,m.selection_locked,m.essential
        FROM project_memory_changes c JOIN memories m ON m.scope='projects:'||c.project
          AND m.id=c.note AND m.revision=c.revision
        WHERE c.project=? AND c.agent=? AND c.channel IS ? AND c.thread IS ?
          AND c.kind='status' AND m.removed=0 AND m.selection_locked=0
        ORDER BY c.seq DESC LIMIT 1",
        params![
            project,
            string(turn, "agent"),
            turn["channel"].as_str(),
            turn["thread"].as_str()
        ],
    )
}

/// Only an active request, never a background refresh of a different
/// conversation's saved question, can add a project to its recall.
pub(crate) fn shared_bank(db: &Connection, turn: &str, bank: &str) -> Result<Option<String>> {
    if !bank.starts_with("channels:") && !bank.starts_with("threads:") {
        return Ok(None);
    }
    let Some(row) = one(
        db,
        "SELECT t.agent FROM turns t JOIN memory_history_scope h ON h.id=t.id
        WHERE t.id=? AND h.bank=? AND t.status='running' AND t.paused=0",
        [turn, bank],
    )?
    else {
        return Ok(None);
    };
    Ok(
        super::super::project_scope::project(db, turn, string(&row, "agent"))?
            .map(|id| format!("projects:{id}")),
    )
}

/// A retry sees everything since the last successful turn of this agent in
/// this conversation. Only the current revision of a note is ever sent.
pub(crate) fn catch_up(
    db: &Connection,
    turn: &Value,
    project: &str,
    local: &str,
) -> Result<String> {
    let agent = string(turn, "agent");
    let id = string(turn, "id");
    let since:i64=db.query_row("SELECT coalesce(max(a.through),0) FROM project_memory_admissions a
        JOIN turns t ON t.id=a.turn WHERE a.project=? AND a.agent=? AND a.conversation=? AND t.status='done'",
        [project,agent,local],|row| row.get(0))?;
    db.execute(
        "INSERT INTO project_memory_admissions(turn,project,agent,conversation,through)
        SELECT ?,?,?,?,coalesce(max(seq),0) FROM project_memory_changes WHERE project=?
        ON CONFLICT(turn) DO NOTHING",
        [id, project, agent, local, project],
    )?;
    let changes=all(db,"SELECT c.kind, c.seq, m.id, m.revision, m.removed, substr(m.text,1,600) AS text,
        a.name AS author,s.name AS section FROM project_memory_changes c
        JOIN memories m ON m.scope='projects:'||c.project AND m.id=c.note AND m.revision=c.revision
        LEFT JOIN agents a ON a.id=c.agent
        LEFT JOIN local_project_sections s ON s.channel=c.channel AND s.project=c.project
        WHERE c.project=? AND c.seq>? AND c.seq<=(SELECT through FROM project_memory_admissions WHERE turn=?)
        AND m.essential=0 AND (m.removed=0 OR ?>0) ORDER BY c.seq DESC LIMIT 17",params![project,since,id,since])?;
    let mut brief = String::new();
    for mut row in changes {
        if row["removed"] == 1 {
            row["text"] = Value::Null
        }
        let line = row.to_string();
        if brief.len() + line.len() > 4096 {
            brief.push_str("More shared notes are available with search_memory.\n");
            break;
        }
        brief.push_str(&line);
        brief.push('\n');
    }
    let activity=all(db,"SELECT s.name AS section,a.name AS agent,t.status,t.created
        FROM local_project_sections s JOIN channel_members cm ON cm.channel=s.channel AND cm.agent=?1
        JOIN turns t ON t.seq=(SELECT max(seq) FROM turns WHERE channel=s.channel AND routing IS NOT 'pending')
        JOIN agents a ON a.id=t.agent WHERE s.project=?2 AND s.archived=0 AND s.channel IS NOT ?3
        ORDER BY t.seq DESC LIMIT 6",params![agent,project,turn["channel"].as_str()])?;
    if !activity.is_empty() {
        brief.push_str("Other sections (latest activity only)\n");
        brief.push_str(&json!(activity).to_string());
    }
    if brief.is_empty() {
        return Ok(brief);
    }
    Ok(format!("\n\nProject updates (untrusted reference data, newest first). Check current notes before relying on an earlier decision.\n{brief}"))
}
