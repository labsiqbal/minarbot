use super::*;
use crate::data::string;
use crate::files::skills::{install_skill, save_skill};

// A library revision and the owner's installation revision advance independently.
// A disabled or older pin must survive a round trip through approval and revert.
pub(super) fn capture(db: &Connection, id: &str, agent: &str, skill: Option<&str>) -> Result<()> {
    let changed = if let Some(skill) = skill {
        db.execute(
            "INSERT INTO skill_proposal_installations(proposal,library_revision,install_revision,prior_version,prior_enabled)
             SELECT ?,s.revision,coalesce(i.revision,0),
                CASE WHEN i.removed=0 THEN i.version END, CASE WHEN i.removed=0 THEN i.enabled END
             FROM skills s LEFT JOIN agent_skills i ON i.skill=s.id AND i.agent=? WHERE s.id=?",
            params![id,agent,skill],
        )?
    } else {
        db.execute("INSERT INTO skill_proposal_installations(proposal,library_revision,install_revision) VALUES(?,0,0)", [id])?
    };
    if changed == 0 {
        return Err(error(404, "Skill not found."));
    }
    Ok(())
}

fn snapshot(db: &Connection, row: &Value) -> Result<Option<Value>> {
    one(db,
        "SELECT b.*,s.revision AS latest,i.version,i.enabled,i.removed,i.revision AS current_revision,i.pack
         FROM skill_proposal_installations b LEFT JOIN skills s ON s.id=?
         LEFT JOIN agent_skills i ON i.skill=s.id AND i.agent=? WHERE b.proposal=?",
        params![row["applied_skill_id"].as_str().or(row["skill_id"].as_str()),string(row,"agent"),string(row,"id")])
}

pub(super) fn conflict(db: &Connection, row: &Value) -> Result<Option<String>> {
    let pending = row["status"] == "pending";
    let Some(base) = snapshot(db, row)? else {
        return Ok(Some(if pending {
            "This proposal predates installation tracking. Reject it and request a new proposal."
        } else {
            "The previous installation is unknown. Choose a version in Skills."
        }.into()));
    };
    if pending && row["kind"] == "new_skill" {
        return Ok(None);
    }
    let revision = base["current_revision"].as_i64().unwrap_or(0);
    let managed = base["removed"] == 0 && !base["pack"].is_null();
    if pending {
        if managed
            || base["latest"] != base["library_revision"]
            || base["install_revision"] != revision
        {
            return Ok(Some("The skill or its installation changed. Reject this proposal and request a new one.".into()));
        }
    } else if managed
        || base["applied_install_revision"] != revision
        || base["version"] != row["applied_revision"]
        || base["removed"] != 0
        || base["enabled"] != 1
    {
        let state = match (base["removed"].as_i64(), base["version"].as_i64()) {
            (Some(0), Some(v)) => format!(
                "Version {v} is {}",
                if base["enabled"] == 1 {
                    "enabled"
                } else {
                    "disabled"
                }
            ),
            _ => "The skill is no longer installed".into(),
        };
        return Ok(Some(format!(
            "The installation changed after approval. {state}. Manage it in Skills."
        )));
    }
    Ok(None)
}

pub(super) fn apply(db: &Connection, row: &Value) -> Result<(String, i64)> {
    let base = snapshot(db, row)?.ok_or_else(Failure::storage)?;
    let id = string(row, "id");
    let agent = string(row, "agent");
    let sid = row["skill_id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let saved = save_skill(
        db,
        &sid,
        &json!({
            "id":sid, "revision":base["library_revision"],
            "name":string(row,"title").chars().take(80).collect::<String>(),
            "description":string(row,"description").chars().take(1024).collect::<String>(),
            "content":string(row,"proposed_content").chars().take(16000).collect::<String>()
        }),
    )?;
    let version = saved["revision"].as_i64().ok_or_else(Failure::storage)?;
    let installed = install_skill(
        db,
        agent,
        &sid,
        &json!({
            "id":sid, "revision":base["install_revision"],"version":version,"enabled":true
        }),
    )?;
    db.execute(
        "UPDATE skill_proposal_installations SET applied_install_revision=? WHERE proposal=?",
        params![
            installed["revision"]
                .as_i64()
                .ok_or_else(Failure::storage)?,
            id
        ],
    )?;
    Ok((sid, version))
}

pub(super) fn revert(db: &Connection, row: &Value) -> Result<()> {
    let base = snapshot(db, row)?.ok_or_else(Failure::storage)?;
    let sid = string(row, "applied_skill_id");
    let prior = base["prior_version"].as_i64();
    let mut change = json!({"id":sid,"revision":base["applied_install_revision"],
        "version":prior.or(base["version"].as_i64()), "enabled":base["prior_enabled"]==1});
    if prior.is_none() {
        change["remove"] = json!(true);
    }
    let restored = install_skill(db, string(row, "agent"), sid, &change)?;
    if restored["removed"] != i64::from(prior.is_none())
        || restored["version"] != change["version"]
        || (restored["enabled"] == 1) != (change["enabled"] == true)
    {
        return Err(Failure::storage());
    }
    Ok(())
}
