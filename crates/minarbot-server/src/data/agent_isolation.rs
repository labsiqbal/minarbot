use crate::data::*;
use rusqlite::OptionalExtension;

pub const PERSONAL: &str = "personal";
pub const SANDBOXED: &str = "sandboxed";

/// What a profile request says about where the agent's commands run.
pub struct Access {
    mode: Option<&'static str>,
    host_shell: Option<bool>,
}

pub fn parse(v: &Value) -> Result<Access> {
    let mode = match v.get("isolationMode").map(Value::as_str) {
        None => None,
        Some(Some("personal")) => Some(PERSONAL),
        Some(Some("sandboxed")) => Some(SANDBOXED),
        Some(_) => {
            return Err(error(
                400,
                "Isolation mode must be \"personal\" or \"sandboxed\".",
            ))
        }
    };
    let host_shell = v
        .get("hostShell")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| error(400, "Shell uses this machine must be a boolean."))
        })
        .transpose()?;
    Ok(Access { mode, host_shell })
}

impl Access {
    /// Whether the mode differs from the one `agent` has.
    pub fn changes_mode(&self, agent: &Value) -> bool {
        self.mode
            .is_some_and(|mode| mode != string(agent, "isolationMode"))
    }

    pub fn copy(&self, request: &mut Value) {
        if let Some(mode) = self.mode {
            request["isolationMode"] = json!(mode);
        }
        if let Some(enabled) = self.host_shell {
            request["hostShell"] = json!(enabled);
        }
    }

    /// Saves both choices. A Sandboxed agent's shell never uses this machine,
    /// and leaving the sandbox does not turn that back on. "Always allow"
    /// rules were given for the other place, so a change drops them.
    pub fn save(&self, db: &Connection, agent: &str) -> Result<()> {
        let before = host_shell(db, agent)?;
        if let Some(mode) = self.mode {
            save(db, agent, mode)?;
        }
        let sandboxed = get(db, agent)? == SANDBOXED;
        let after = !sandboxed && self.host_shell.unwrap_or(before);
        if table(db, "agent_host_shell")? {
            db.execute(
                "INSERT INTO agent_host_shell(agent,enabled) VALUES(?,?)
                 ON CONFLICT(agent) DO UPDATE SET enabled=excluded.enabled",
                rusqlite::params![agent, after],
            )?;
        }
        if before != after && table(db, "harness_policies")? {
            db.execute("DELETE FROM harness_policies WHERE agent=?", [agent])?;
        }
        Ok(())
    }
}

pub fn attach(db: &Connection, agent: &mut Value) -> Result<()> {
    let id = string(agent, "id").to_owned();
    agent["isolationMode"] = json!(get(db, &id)?);
    agent["hostShell"] = json!(host_shell(db, &id)?);
    Ok(())
}

/// A project grant is meaningful only when the engine cannot fall back to
/// the owner's machine accounts. This never changes the member's profile.
pub fn project_sandbox(db: &Connection, turn: &Value) -> Result<bool> {
    if !table(db, "project_development")? {
        return Ok(false);
    }
    let Some(scope) = project_scope::binding(db, turn)? else {
        return Ok(false);
    };
    exists(
        db,
        "SELECT 1 FROM project_development WHERE project=? AND sandbox=1",
        [string(&scope, "project")],
    )
}

pub fn for_turn(db: &Connection, turn: &Value) -> Result<&'static str> {
    if project_sandbox(db, turn)? {
        Ok(SANDBOXED)
    } else {
        get(db, string(turn, "agent"))
    }
}

pub fn profile(db: &Connection, turn: &Value) -> Result<Value> {
    let mut agent = agents::read(db, string(turn, "agent"))?;
    if project_sandbox(db, turn)? {
        agent["isolationMode"] = json!(SANDBOXED);
        agent["hostShell"] = json!(false);
    }
    Ok(agent)
}

/// Whether the owner lets the agent's shell use this machine.
pub fn host_shell(db: &Connection, agent: &str) -> Result<bool> {
    Ok(table(db, "agent_host_shell")?
        && exists(
            db,
            "SELECT 1 FROM agent_host_shell WHERE agent=? AND enabled=1",
            [agent],
        )?
        && get(db, agent)? == PERSONAL)
}

/// Refuses to turn the switch on for anyone but the owner.
pub fn authorize(
    db: &Connection,
    agent: Option<&str>,
    v: &Value,
    headers: &HeaderMap,
    peer: Option<&crate::computer::Forwarded>,
    now: i64,
) -> Result<()> {
    if v["hostShell"] != true || agent.is_some_and(|id| host_shell(db, id).unwrap_or(false)) {
        return Ok(());
    }
    const OWNER: &str = "Letting an agent's shell use this machine requires the owner.";
    if headers.contains_key("authorization") {
        return Err(error(403, OWNER));
    }
    crate::computer::require_owner_review(peer, db, now, OWNER).map(|_| ())
}

pub fn get(db: &Connection, agent: &str) -> Result<&'static str> {
    if !table(db, "agent_isolation")? {
        return Ok(PERSONAL);
    }
    let mode: Option<String> = db
        .query_row(
            "SELECT mode FROM agent_isolation WHERE agent=?",
            [agent],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match mode.as_deref() {
        Some("sandboxed") => SANDBOXED,
        _ => PERSONAL,
    })
}

pub fn save(db: &Connection, agent: &str, mode: &str) -> Result<()> {
    if !table(db, "agent_isolation")? {
        return Ok(());
    }
    let normalized = if mode == SANDBOXED {
        SANDBOXED
    } else {
        PERSONAL
    };
    db.execute(
        "INSERT INTO agent_isolation(agent,mode) VALUES(?,?)
         ON CONFLICT(agent) DO UPDATE SET mode=excluded.mode",
        rusqlite::params![agent, normalized],
    )?;
    Ok(())
}

pub(crate) fn device_provider_status(device: &str, account: &Value) -> Value {
    let runnable = account.is_string();
    json!({
        "provider_instance": account,
        "runnable": runnable,
        "blocked_reason": (!runnable).then(|| format!("No provider on {device}"))
    })
}

pub(crate) fn device_binding_account<'a>(
    accounts: &'a Value,
    binding: &Value,
) -> Option<&'a Value> {
    let account = binding["provider_account_id"].as_str()?;
    let id = binding["id"].as_str()?;
    let family = binding["provider_id"].as_str()?;
    accounts
        .as_array()?
        .iter()
        .filter(|a| a["provider"] == family && (a["id"] == account || a["id"] == id))
        .min_by_key(|a| a["id"] != account)
}

pub(crate) fn device_bindings(
    db: &Connection,
    device: &str,
    owner: &str,
    name: &str,
    accounts: &Value,
    complete: bool,
) -> Result<Value> {
    let agents = all(
        db,
        "SELECT a.id AS agent,a.model,p.id,p.provider_account_id,p.provider_id
         FROM agents a
         JOIN agent_authority h ON h.agent=a.id
         LEFT JOIN provider_bindings p
           ON p.id=h.provider_binding AND p.device=h.home_device
          AND p.owner_account=h.owner_account AND p.readiness='ready'
         WHERE h.home_device=? AND h.owner_account=? ORDER BY a.id",
        [device, owner],
    )?;
    let bindings = agents
        .iter()
        .filter_map(|agent| {
            let account = device_binding_account(accounts, agent);
            if !complete && account.is_none() && !agent["id"].is_null() {
                return None;
            }
            let id = account.map_or(&Value::Null, |account| &account["id"]);
            let mut status = device_provider_status(name, id);
            status["binding"] = agent["id"].clone();
            status["model"] = if string(agent, "model").is_empty() {
                account.map_or(Value::Null, |account| account["defaultModel"].clone())
            } else {
                agent["model"].clone()
            };
            Some((string(agent, "agent").to_owned(), status))
        })
        .collect::<serde_json::Map<_, _>>();
    Ok(json!(bindings))
}

pub(super) fn runtime_blocked_reason(
    state: &AppState,
    db: &Connection,
    id: &str,
    instance: &str,
    runtime: &str,
    workspace_connected: bool,
) -> Result<Option<&'static str>> {
    if runtime == super::super::provider_instances::openai::KIND {
        let ok = super::super::provider_instances::instance_from_db(db, instance)?
            .is_some_and(|row| super::super::provider_instances::openai::ready_row(&row));
        return Ok((!ok).then_some("Configure a Base URL in Settings > Providers."));
    }
    // Same rule as `provider_instances::ready`: the instance's own binary
    // path, else the engine on PATH.
    let binary = super::super::one(
        db,
        "SELECT binary_path FROM provider_instances WHERE id=?",
        [instance],
    )?
    .is_some_and(|row| !super::super::string(&row, "binary_path").is_empty());
    if !binary && super::executable(state, runtime).is_none() {
        return Ok(Some("This engine is unavailable on this host."));
    }
    // ponytail: use the existing probe result when present, without probing on directory polls.
    if state
        .config
        .harness
        .cache
        .try_lock()
        .ok()
        .is_some_and(|cache| {
            cache.as_ref().is_some_and(|(at, catalog)| {
                at.elapsed() < std::time::Duration::from_secs(30)
                    && catalog["choices"].as_array().is_some_and(|choices| {
                        choices.iter().any(|choice| {
                            choice["runtime"] == runtime
                                && (choice["available"] == false || choice["signedIn"] == false)
                        })
                    })
            })
        })
    {
        return Ok(Some("Check this engine in Settings > Engines."));
    }
    if !workspace_connected
        && !super::super::exists(db,
            "SELECT 1 FROM local_project_members m JOIN local_projects p ON p.id=m.project WHERE m.agent=? AND p.deleted=0 AND p.archived=0",
            [id],
        )?
    {
        return Ok(Some("This agent needs a workspace folder."));
    }
    Ok(None)
}
