use super::*;

pub(super) fn authorize_graph(db: &Connection, c: &Value, g: &Value) -> Result<()> {
    if c["kind"] != "session" {
        return Ok(());
    }
    for n in g["nodes"].as_array().into_iter().flatten() {
        if let Some(a) = n["agent"].as_str() {
            features::own(db, c, a)?;
        }
        for branch in n["branches"].as_array().into_iter().flatten() {
            if let Some(a) = branch["agent"].as_str() {
                features::own(db, c, a)?;
            }
        }
        if let Some(ch) = n["channel"].as_str() {
            let p = one(
                db,
                "SELECT project FROM local_project_sections WHERE channel=?",
                [ch],
            )?
            .ok_or_else(features::deny)?;
            features::member(db, c, string(&p, "project"))?;
        }
    }
    Ok(())
}

pub(super) fn authorize_existing(db: &Connection, c: &Value, id: &str, run: bool) -> Result<Value> {
    let row = one(
        db,
        if run {
            "SELECT agent,graph FROM workflow_runs WHERE id=?"
        } else {
            "SELECT w.agent,w.name,w.revision,v.graph FROM workflows w JOIN workflow_versions v ON v.workflow=w.id WHERE w.id=? ORDER BY v.revision DESC LIMIT 1"
        },
        [id],
    )?
    .ok_or_else(|| error(404, "Workflow not found."))?;
    features::own(db, c, string(&row, "agent"))?;
    let g = data::json(&row["graph"])?;
    authorize_graph(db, c, &g)?;
    Ok(row)
}

pub(super) fn authorize_write(db: &Connection, c: &Value, name: &str, a: &Value) -> Result<()> {
    if name == "create_workflow" {
        let agent = a["agent"]
            .as_str()
            .or(c["agent"].as_str())
            .ok_or_else(|| error(400, "Choose a workflow owner."))?;
        features::own(db, c, agent)?;
        authorize_graph(db, c, &a["graph"])?;
    } else {
        authorize_existing(db, c, string(a, "workflow"), false)?;
        if !a["graph"].is_null() {
            authorize_graph(db, c, &a["graph"])?;
        }
    }
    Ok(())
}

pub(super) fn plan_write(
    db: &Connection,
    c: &Value,
    name: &str,
    a: &Value,
    b: &mut Value,
) -> Result<String> {
    if name == "create_workflow" {
        b["revision"] = json!(0);
        Ok(format!(
            "/api/agents/{}/workflows",
            a["agent"].as_str().unwrap_or_else(|| string(c, "agent"))
        ))
    } else {
        let row = authorize_existing(db, c, string(a, "workflow"), false)?;
        if b.get("name").is_none() {
            b["name"] = row["name"].clone();
        }
        if b.get("graph").is_none() {
            b["graph"] = data::json(&row["graph"])?;
        }
        Ok(format!("/api/workflows/{}/edit", string(a, "workflow")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Result<(Connection, String, String)> {
        let path =
            std::env::temp_dir().join(format!("minarbot-wf-{}.sqlite", uuid::Uuid::new_v4()));
        let database = crate::db::open(&path, false, 1).map_err(|_| Failure::storage())?;
        let _ = std::fs::remove_file(&path);
        crate::data::initialize(&database).map_err(|_| Failure::storage())?;
        let db = database.connection;
        crate::automation::initialize(&db)?;
        let a = uuid::Uuid::new_v4().to_string();
        let b = uuid::Uuid::new_v4().to_string();
        for (id, name) in [(&a, "Alpha"), (&b, "Beta")] {
            db.execute(
                "INSERT INTO agents(id,name,role,model,instructions,revision) VALUES(?,?,'','fixture','Help.',1)",
                params![id, name],
            )?;
        }
        Ok((db, a, b))
    }

    fn simple_graph(agent: &str) -> Value {
        json!({
            "entry": "step1",
            "maxSteps": 10,
            "nodes": [
                {"id": "step1", "kind": "agent", "agent": agent, "prompt": "Work", "next": "out"},
                {"id": "out", "kind": "output"}
            ]
        })
    }

    #[test]
    fn session_defaults_owner_and_blocks_cross_agent_steps() -> Result<()> {
        let (db, a, b) = test_db()?;
        let session = json!({"kind": "session", "agent": a});
        let args = json!({"name": "Solo", "graph": simple_graph(&a)});
        authorize_write(&db, &session, "create_workflow", &args)?;

        let mut body = json!({"name": "Solo", "graph": simple_graph(&a)});
        let path = plan_write(&db, &session, "create_workflow", &args, &mut body)?;
        assert_eq!(path, format!("/api/agents/{a}/workflows"));
        assert_eq!(body["revision"], json!(0));

        // Cross-agent owner is rejected for session callers.
        let other_owner = json!({"agent": b, "name": "Other", "graph": simple_graph(&a)});
        assert!(authorize_write(&db, &session, "create_workflow", &other_owner).is_err());

        // Cross-agent node step is rejected for session callers.
        let other_step = json!({"name": "Cross", "graph": simple_graph(&b)});
        assert!(authorize_write(&db, &session, "create_workflow", &other_step).is_err());

        // Cross-agent parallel branch is rejected for session callers.
        let parallel_cross = json!({
            "name": "Parallel",
            "graph": {
                "entry": "par",
                "maxSteps": 10,
                "nodes": [
                    {
                        "id": "par",
                        "kind": "parallel",
                        "branches": [
                            {"kind": "agent", "agent": a, "prompt": "One"},
                            {"kind": "agent", "agent": b, "prompt": "Two"}
                        ],
                        "next": "out"
                    },
                    {"id": "out", "kind": "output"}
                ]
            }
        });
        assert!(authorize_write(&db, &session, "create_workflow", &parallel_cross).is_err());

        // Peer callers can create workflows targeting any agent.
        let peer = json!({"kind": "peer"});
        authorize_write(&db, &peer, "create_workflow", &other_owner)?;
        assert!(authorize_write(&db, &peer, "create_workflow", &args).is_err());
        Ok(())
    }

    #[test]
    fn update_workflow_preserves_omitted_name_or_graph() -> Result<()> {
        let (db, a, _) = test_db()?;
        let wf_id = uuid::Uuid::new_v4().to_string();
        let g = simple_graph(&a);
        db.execute(
            "INSERT INTO workflows(id,agent,name,revision) VALUES(?,?,?,1)",
            params![wf_id, a, "Initial"],
        )?;
        db.execute(
            "INSERT INTO workflow_versions(workflow,revision,graph) VALUES(?,1,?)",
            params![wf_id, g.to_string()],
        )?;

        let session = json!({"kind": "session", "agent": a});
        let rename_only = json!({"workflow": wf_id, "revision": 1, "name": "Renamed"});
        authorize_write(&db, &session, "update_workflow", &rename_only)?;
        let mut body = json!({"revision": 1, "name": "Renamed"});
        let path = plan_write(&db, &session, "update_workflow", &rename_only, &mut body)?;
        assert_eq!(path, format!("/api/workflows/{wf_id}/edit"));
        assert_eq!(body["name"], json!("Renamed"));
        assert_eq!(body["graph"], g);

        let graph_only = json!({"workflow": wf_id, "revision": 1, "graph": g});
        let mut body2 = json!({"revision": 1, "graph": g});
        plan_write(&db, &session, "update_workflow", &graph_only, &mut body2)?;
        assert_eq!(body2["name"], json!("Initial"));
        Ok(())
    }
}
