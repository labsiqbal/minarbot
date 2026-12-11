use super::{features, Result};
use crate::data::{all, error, one, string};
use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;

fn slug(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn current_turn_project_and_section(
    db: &Connection,
    c: &Value,
) -> Result<(Option<String>, Option<String>)> {
    if c["kind"] != "session" {
        return Ok((None, None));
    }
    let Some(turn) = one(
        db,
        "SELECT channel, thread FROM turns WHERE id=? AND agent=?",
        [string(c, "turn"), string(c, "agent")],
    )?
    else {
        return Ok((None, None));
    };
    let channel = turn["channel"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let project = one(
        db,
        "SELECT project FROM local_project_threads WHERE thread=?
         UNION
         SELECT project FROM local_project_sections WHERE channel=?",
        [turn["thread"].as_str(), turn["channel"].as_str()],
    )?
    .and_then(|row| row["project"].as_str().map(str::to_owned));
    Ok((project, channel))
}

fn resolve_project(db: &Connection, c: &Value, raw: &str) -> Result<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        let (project, _) = current_turn_project_and_section(db, c)?;
        let id = project.ok_or_else(|| error(404, "Project not found."))?;
        return features::member(db, c, &id);
    }
    if crate::web::id(trimmed).is_some() {
        return features::member(db, c, trimmed);
    }
    let wanted_slug = slug(trimmed);
    let rows = if c["kind"] == "session" {
        all(
            db,
            "SELECT p.id, p.name FROM local_projects p
             JOIN local_project_members m ON m.project=p.id
             WHERE p.deleted=0 AND p.archived=0 AND m.agent=?",
            [string(c, "agent")],
        )?
    } else {
        all(
            db,
            "SELECT id, name FROM local_projects WHERE deleted=0 AND archived=0",
            [],
        )?
    };
    let mut matches = Vec::new();
    for row in rows {
        let id = string(&row, "id").to_owned();
        let name = string(&row, "name");
        let name_hit = name.eq_ignore_ascii_case(trimmed)
            || (!wanted_slug.is_empty() && slug(name) == wanted_slug);
        let folder_hit = if name_hit {
            false
        } else {
            all(
                db,
                "SELECT directory FROM local_project_folders WHERE project=?",
                [id.as_str()],
            )?
            .into_iter()
            .any(|f| {
                Path::new(string(&f, "directory"))
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|base| {
                        base.eq_ignore_ascii_case(trimmed)
                            || (!wanted_slug.is_empty() && slug(base) == wanted_slug)
                    })
            })
        };
        if name_hit || folder_hit {
            matches.push(id);
        }
    }
    match matches.len() {
        0 => Err(error(404, "Project not found.")),
        1 => features::member(db, c, &matches[0]),
        _ => Err(error(
            409,
            "Multiple projects match that name; pass the project ID.",
        )),
    }
}

fn resolve_section_id(db: &Connection, c: &Value, project: &Value, raw: &str) -> Result<String> {
    let sections = project["sections"].as_array().ok_or_else(features::deny)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        let (_, channel) = current_turn_project_and_section(db, c)?;
        if let Some(ch) = channel {
            if sections.iter().any(|s| s["id"] == ch) {
                return Ok(ch);
            }
        }
        return Err(features::deny());
    }
    if let Some(found) = sections.iter().find(|s| s["id"] == trimmed) {
        return Ok(string(found, "id").to_owned());
    }
    let clean = trimmed.trim_start_matches('#').trim();
    let wanted_slug = slug(clean);
    let mut matches: Vec<&Value> = sections
        .iter()
        .filter(|s| {
            let name = string(s, "name");
            name.eq_ignore_ascii_case(clean)
                || (!wanted_slug.is_empty() && slug(name) == wanted_slug)
        })
        .collect();
    if matches.len() > 1 {
        let active: Vec<&Value> = matches
            .iter()
            .copied()
            .filter(|s| s["archived"] != true)
            .collect();
        if active.len() == 1 {
            matches = active;
        }
    }
    if matches.len() == 1 {
        Ok(string(matches[0], "id").to_owned())
    } else {
        Err(features::deny())
    }
}

/// Resolves the target project and section UUID for `send_section_message`,
/// accepting project UUIDs, project names, folder slugs, section UUIDs/names,
/// or omitting them to target the active section turn.
pub(super) fn resolve_section_message_target(
    db: &Connection,
    c: &Value,
    a: &Value,
) -> Result<(Value, String)> {
    let project = resolve_project(db, c, a["project"].as_str().unwrap_or(""))?;
    let section_id = resolve_section_id(db, c, &project, a["section"].as_str().unwrap_or(""))?;
    Ok((project, section_id))
}

pub(super) fn resolve_recipient_id(db: &Connection, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if crate::web::id(trimmed).is_some() {
        return Ok(trimmed.to_owned());
    }
    let rows = all(
        db,
        "SELECT id FROM agents WHERE id<>? AND lower(name)=lower(?) LIMIT 2",
        [super::guide::ID, trimmed],
    )?;
    if rows.len() == 1 {
        Ok(string(&rows[0], "id").to_owned())
    } else {
        Ok(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE local_projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', revision INTEGER NOT NULL DEFAULT 1, deleted INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL DEFAULT 0, updated INTEGER NOT NULL DEFAULT 0, channel TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0, codegraph_enabled INTEGER NOT NULL DEFAULT 1, allow_installation_apps INTEGER NOT NULL DEFAULT 0) STRICT;
             CREATE TABLE channels(id TEXT PRIMARY KEY, project TEXT, activity INTEGER NOT NULL DEFAULT 0, read_position INTEGER NOT NULL DEFAULT 0) STRICT;
             CREATE TABLE local_project_sections(project TEXT NOT NULL, channel TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0, revision INTEGER NOT NULL DEFAULT 1) STRICT;
             CREATE TABLE local_project_members(project TEXT NOT NULL, agent TEXT NOT NULL, write INTEGER NOT NULL DEFAULT 0) STRICT;
             CREATE TABLE local_project_folders(project TEXT NOT NULL, directory TEXT NOT NULL) STRICT;
             CREATE TABLE local_project_threads(thread TEXT PRIMARY KEY, project TEXT NOT NULL, folder TEXT NOT NULL DEFAULT '') STRICT;
             CREATE TABLE threads(id TEXT PRIMARY KEY, agent TEXT NOT NULL, name TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0) STRICT;
             CREATE TABLE turns(id TEXT PRIMARY KEY, agent TEXT NOT NULL, channel TEXT, thread TEXT, created TEXT NOT NULL DEFAULT '2026-12-11T00:00:00Z') STRICT;
             CREATE TABLE conversation_attention(channel TEXT, thread TEXT) STRICT;
             CREATE TABLE agents(id TEXT PRIMARY KEY, name TEXT NOT NULL) STRICT;
             INSERT INTO agents VALUES ('48e97b3c-87b7-45b7-be3a-fda351ac50e4', 'QA Reviewer'), ('80f200ed-8a82-4691-a059-f26caf6a415d', 'Frontend'), ('99999999-9999-4999-8999-999999999999', 'Outsider');
             INSERT INTO local_projects(id, name, channel) VALUES ('0c448e77-1c40-4b82-a14f-9b533b597491', 'Landing Page', 'fa09e8e8-7f4f-4114-9996-8bcd35a9ee81');
             INSERT INTO channels(id, project) VALUES ('fa09e8e8-7f4f-4114-9996-8bcd35a9ee81', '0c448e77-1c40-4b82-a14f-9b533b597491'), ('16e38765-82ea-463b-a5fc-2331a1fdde5e', '0c448e77-1c40-4b82-a14f-9b533b597491');
             INSERT INTO local_project_sections VALUES ('0c448e77-1c40-4b82-a14f-9b533b597491', 'fa09e8e8-7f4f-4114-9996-8bcd35a9ee81', 'general', 0, 0, 1);
             INSERT INTO local_project_sections VALUES ('0c448e77-1c40-4b82-a14f-9b533b597491', '16e38765-82ea-463b-a5fc-2331a1fdde5e', 'Hero section implementation and QA', 1, 0, 1);
             INSERT INTO local_project_members VALUES ('0c448e77-1c40-4b82-a14f-9b533b597491', '48e97b3c-87b7-45b7-be3a-fda351ac50e4', 0);
             INSERT INTO local_project_folders VALUES ('0c448e77-1c40-4b82-a14f-9b533b597491', '/home/iqbal/Minarbot/Projects/landing-page');
             INSERT INTO turns(id, agent, channel) VALUES ('qa-turn', '48e97b3c-87b7-45b7-be3a-fda351ac50e4', '16e38765-82ea-463b-a5fc-2331a1fdde5e');",
        )?;
        Ok(db)
    }

    #[test]
    fn resolves_project_slug_section_name_and_active_context_with_membership_check() -> Result<()> {
        let db = fixture_db()?;
        let qa_caller = json!({
            "kind": "session",
            "agent": "48e97b3c-87b7-45b7-be3a-fda351ac50e4",
            "turn": "qa-turn",
        });

        // Exact arguments QA Reviewer sent in preview: folder slug + section title.
        let (project, section) = resolve_section_message_target(
            &db,
            &qa_caller,
            &json!({
                "project": "landing-page",
                "section": "Hero section implementation and QA",
            }),
        )?;
        assert_eq!(project["id"], "0c448e77-1c40-4b82-a14f-9b533b597491");
        assert_eq!(section, "16e38765-82ea-463b-a5fc-2331a1fdde5e");

        // Display name + #-prefixed section name.
        let (_, section2) = resolve_section_message_target(
            &db,
            &qa_caller,
            &json!({
                "project": "Landing Page",
                "section": "#Hero section implementation and QA",
            }),
        )?;
        assert_eq!(section2, "16e38765-82ea-463b-a5fc-2331a1fdde5e");

        // Omitted project/section inherits from active section turn.
        let (project3, section3) = resolve_section_message_target(&db, &qa_caller, &json!({}))?;
        assert_eq!(project3["id"], "0c448e77-1c40-4b82-a14f-9b533b597491");
        assert_eq!(section3, "16e38765-82ea-463b-a5fc-2331a1fdde5e");

        // Non-member session cannot resolve the project by slug or UUID.
        let outsider = json!({
            "kind": "session",
            "agent": "99999999-9999-4999-8999-999999999999",
            "turn": "other-turn",
        });
        assert!(resolve_section_message_target(
            &db,
            &outsider,
            &json!({"project": "landing-page", "section": "Hero section implementation and QA"})
        )
        .is_err());

        // Recipient name resolves to agent UUID.
        assert_eq!(
            resolve_recipient_id(&db, "Frontend")?,
            "80f200ed-8a82-4691-a059-f26caf6a415d"
        );
        Ok(())
    }
}
