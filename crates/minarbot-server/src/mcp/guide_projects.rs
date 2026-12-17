//! Readable Apply-card settings for project proposals made by the Chief of Staff.

use super::{guide, Result};
use crate::{
    data::{self, error, string},
    AppState,
};
use rusqlite::Connection;
use serde_json::{json, Value};

fn access(write: &Value) -> &'static str {
    if write == true {
        "Read and write"
    } else {
        "Read only"
    }
}

fn agent_name(db: &Connection, id: &Value) -> Result<String> {
    if id == guide::ID {
        return Err(error(400, "Choose a regular agent."));
    }
    let agent = data::agents::read(db, id.as_str().unwrap_or_default())?;
    Ok(string(&agent, "name").to_owned())
}

/// Readable card settings for a project proposal, and the confirmation its Apply stands for.
pub(super) fn project_plan(
    state: &AppState,
    db: &Connection,
    name: &str,
    args: &Value,
    plan: &mut Value,
) -> Result<()> {
    let project = |id: &Value| -> Result<Value> {
        Ok(data::projects::read(db, id.as_str().unwrap_or_default())?["name"].clone())
    };
    match name {
        "create_project" => {
            let title = string(args, "name").trim();
            let mut settings = serde_json::Map::new();
            if let Some(description) = args["description"].as_str().filter(|d| !d.is_empty()) {
                settings.insert("description".into(), json!(description));
            }
            let folders = args["folders"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|folder| {
                    Ok(if folder["mode"] == "new" {
                        format!(
                            "New folder: {}",
                            data::projects::new_folder(state, title)?.display()
                        )
                    } else {
                        format!("Existing folder: {}", string(folder, "path"))
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            if !folders.is_empty() {
                settings.insert("folders".into(), json!(folders));
            }
            let members = args["members"].as_array().cloned().unwrap_or_default();
            let lines = members
                .iter()
                .map(|member| {
                    Ok(format!(
                        "{}: {}",
                        agent_name(db, &member["agent"])?,
                        access(&member["write"])
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            if !lines.is_empty() {
                settings.insert("members".into(), json!(lines));
            }
            plan["body"]["confirmWrite"] = json!(members.iter().any(|m| m["write"] == true));
            plan["target"] = json!({"project": title});
            plan["settings"] = Value::Object(settings);
        }
        "add_project_member" => {
            plan["body"]["confirmWrite"] = json!(args["write"] == true);
            plan["target"] = json!({"project": project(&args["project"])?, "member": agent_name(db, &args["agent"])?});
            plan["settings"] = json!({"access": access(&args["write"])});
        }
        _ => {
            plan["target"] = json!({"project": project(&args["project"])?});
            plan["settings"] = json!({"section": string(args, "name").trim()});
        }
    }
    Ok(())
}
