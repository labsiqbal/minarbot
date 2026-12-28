use super::*;

pub(super) fn eligible_agents(
    db: &Connection,
    turn: &Value,
    after: &str,
    recipients: Option<&[String]>,
) -> Result<Vec<Value>> {
    let binding = crate::data::project_scope::binding(db, turn)?;
    let project = binding.as_ref().and_then(|ctx| ctx["project"].as_str());
    let lineage = ancestors(db, string(turn, "id"))?;
    let channel = lineage.iter().find_map(|r| r["channel"].as_str());
    let room = exists(
        db,
        "SELECT 1 FROM room_turns WHERE turn=?",
        [string(turn, "id")],
    )?;
    let excluded: Vec<_> = lineage
        .iter()
        .take(if room { 1 } else { lineage.len() })
        .map(|r| r["agent"].clone())
        .collect();
    // Check explicit recipients against the same eligibility rules before paging.
    let recipients_json = recipients.map(|ids| json!(ids).to_string());
    let mut rows = all(
        db,
        "SELECT id,name,role,substr(instructions,1,300) AS description FROM agents
         WHERE id>? AND id<>? AND id NOT IN(SELECT value FROM json_each(?))
         AND NOT EXISTS(SELECT 1 FROM agent_visibility WHERE agent=agents.id AND hidden=1)
         AND (? IS NULL OR id IN(SELECT agent FROM channel_members WHERE channel=?))
         AND (?6 IS NULL OR id IN(SELECT value FROM json_each(?6)))
         AND (?7 IS NULL OR id IN(SELECT agent FROM local_project_members WHERE project=?7))
         ORDER BY id LIMIT 11",
        params![
            after,
            crate::mcp::guide::ID,
            json!(excluded).to_string(),
            channel,
            channel,
            recipients_json,
            project
        ],
    )?;
    for row in &mut rows {
        let active = all(
            db,
            "SELECT t.status FROM turns t LEFT JOIN channels c ON c.id=t.channel
             LEFT JOIN local_project_threads b ON b.thread=t.thread
             WHERE t.agent=?1 AND (t.status IN ('queued','running') OR t.paused=1)
             AND (?2 IS NULL OR coalesce(c.project,b.project)=?2)",
            params![string(row, "id"), project],
        )?;
        row["status"] = json!(if active.iter().any(|r| r["status"] == "running") {
            "working"
        } else if active.is_empty() {
            "idle"
        } else {
            "waiting"
        });
        let queued = all(
            db,
            "SELECT t.id FROM turns t LEFT JOIN local_project_threads b ON b.thread=t.thread
                WHERE t.agent=? AND t.status='queued' AND t.channel IS NULL AND b.project IS ?",
            params![string(row, "id"), project],
        )?;
        let mut count = 0;
        for item in queued {
            if ancestors(db, string(&item, "id"))?
                .iter()
                .all(|r| r["channel"].is_null())
            {
                count += 1;
            }
        }
        row["queuedMessages"] = json!(count);
    }
    if channel.is_none() && project.is_none() {
        for mut row in crate::computer::remote::roster(db, true)? {
            let id = string(&row, "id");
            if id > after && recipients.is_none_or(|ids| ids.iter().any(|value| value == id)) {
                row["queuedMessages"] = json!(0);
                rows.push(row);
            }
        }
    }
    rows.sort_by(|a, b| string(a, "id").cmp(string(b, "id")));
    rows.truncate(11);
    Ok(rows)
}
pub(super) fn resolve(db: &Connection, name: &str) -> Result<Option<String>> {
    if !name.contains('@') {
        let rows = all(
            db,
            "SELECT id FROM agents WHERE id<>? AND (id=? OR lower(name)=lower(?)) ORDER BY (id=?) DESC LIMIT 2",
            [crate::mcp::guide::ID, name, name, name],
        )?;
        if !rows.is_empty() {
            return Ok((rows.len() == 1 || rows[0]["id"] == name)
                .then(|| string(&rows[0], "id").to_owned()));
        }
    }
    Ok(crate::computer::remote::resolve_flexible(db, name, None)?
        .map(|r| format!("{}@{}", string(&r, "agent"), string(&r, "machine"))))
}
