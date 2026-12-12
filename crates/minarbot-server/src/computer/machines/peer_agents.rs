//! The peer agent roster and agent setup on a paired machine.

use super::{
    credentials::{authorize, crypt},
    field, fields, hash, no_secrets, request_id,
    requests::{connection, peer_client, RemoteRequest},
    roster::{agents, cache_roster, mark_online, public_peer_providers},
    row, tx, visible, with_db, AGENT_CREATE_SCOPE, AGENT_SETUP_PERMISSION, PEER_AGENTS,
    PEER_AGENT_CREATE,
};
use crate::computer::{error, Result};
use crate::data::agents as local_agents;
use crate::files::{one, rows, text};
use crate::web::Failure;
use crate::AppState;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const AGENT_ROSTER: &str = "SELECT id,name,role,model,provider_instance,
    coalesce((SELECT hidden FROM agent_visibility v WHERE v.agent=agents.id),0) AS hidden,
    coalesce((SELECT revision FROM agent_visibility v WHERE v.agent=agents.id),0) AS visibility_revision,
    CASE WHEN EXISTS(SELECT 1 FROM turns t WHERE t.agent=agents.id
        AND t.status IN('queued','running') AND t.paused=0) THEN 'working' ELSE 'idle' END AS status
    FROM agents";

fn agent_summary(mut agent: Value, extended: bool) -> Value {
    if let Some(fields) = agent.as_object_mut() {
        fields.remove("provider_instance");
        let hidden = fields.remove("hidden");
        let revision = fields.remove("visibility_revision");
        if extended {
            fields.insert("hidden".into(), json!(hidden == Some(json!(1))));
            // A paired machine with agent access hides and restores with it.
            fields.insert("visibilityRevision".into(), revision.unwrap_or(json!(0)));
        }
    }
    agent
}

pub(super) async fn peer_agents(
    s: &AppState,
    header: Option<&str>,
    policy: bool,
    report_providers: bool,
    probe: bool,
    extended: bool,
    access_changed: bool,
) -> Result<Value> {
    let auth = authorize(s, header).await?;
    if with_db(s,|db|one(db,"SELECT 1 FROM paired_machines WHERE local_token_id=? UNION ALL SELECT 1 FROM peer_pairing_pending WHERE token_id=? AND expires>?",params![text(&auth,"id"),text(&auth,"id"),s.config.now()]))?.is_none(){return Err(error(401,"Unauthorized peer request."));}
    if probe {
        if access_changed {
            // A notification contains no grant. Verify the current roster
            // using our own credentials for this paired machine.
            let paired = with_db(s, |db| {
                one(
                    db,
                    "SELECT * FROM paired_machines WHERE local_token_id=? AND state='paired'",
                    [text(&auth, "id")],
                )
            })?;
            if let Some(paired) = paired {
                let client = peer_client()?;
                super::health::check_machine(s, &paired, &client, RemoteRequest::Standard).await?;
            }
        }
        return Ok(json!({"reachable":true}));
    }
    // Read provider metadata before opening the roster connection. Calling the
    // provider-instance list helper inside this database closure re-enters the
    // non-reentrant database mutex and stalls every request on this machine.
    let provider_metadata = if report_providers {
        Some(public_peer_providers(
            &crate::data::provider_instances::list(s)?["providers"],
        ))
    } else {
        None
    };
    let mut result = with_db(s, |db| {
        let roster = rows(
            db,
            &format!("{AGENT_ROSTER} WHERE id<>? ORDER BY rowid"),
            [crate::mcp::guide::ID],
        )?;
        let mut result = json!({});
        if let Some(metadata) = &provider_metadata {
            let mut bindings = serde_json::Map::new();
            for agent in &roster {
                let binding = text(agent, "provider_instance");
                if binding.is_empty() {
                    bindings.insert(text(agent, "id").to_owned(), Value::Null);
                } else if metadata
                    .as_array()
                    .is_some_and(|instances| instances.iter().any(|a| a["id"] == binding))
                {
                    bindings.insert(text(agent, "id").to_owned(), json!(binding));
                }
            }
            result["providerInstances"] = metadata.clone();
            result["agentProviderInstances"] = json!(bindings);
        }
        result["agents"] = json!(roster
            .into_iter()
            .map(|agent| agent_summary(agent, extended))
            .collect::<Vec<_>>());
        Ok(result)
    })?;
    if policy {
        let allowed = with_db(s, |db| {
            one(
                db,
                "SELECT allow_agent_messaging FROM paired_machines WHERE local_token_id=?",
                [text(&auth, "id")],
            )
        })?
        .is_none_or(|r| r["allow_agent_messaging"] != 0);
        result["messagingAllowed"] = json!(
            allowed
                && auth["scopes"]
                    .as_array()
                    .is_some_and(|a| a.contains(&json!("agents:message")))
        );
    }
    if extended {
        result["agentAccess"] = json!(auth["scopes"]
            .as_array()
            .is_some_and(|scopes| scopes.contains(&json!(super::access::AGENT_ACCESS_SCOPE))));
    }
    no_secrets(&result, &[text(&auth, "token")])?;
    Ok(result)
}

pub(super) fn agent_setup_allowed(db: &Connection, machine: &str) -> Result<bool> {
    Ok(one(
        db,
        "SELECT allowed FROM machine_agent_setup_policy WHERE environment_id=?",
        [machine],
    )?
    .is_some_and(|v| v["allowed"] == 1))
}

pub(super) fn set_agent_setup(s: &AppState, v: &Value) -> Result<Value> {
    fields(v, &["id", "environmentId", "allowed"])?;
    let id = request_id(&v["id"])?;
    let machine = request_id(&v["environmentId"])?;
    let allowed = v["allowed"]
        .as_bool()
        .ok_or_else(|| error(400, "Agent setup setting is invalid."))?;
    let fingerprint = hash(&json!({"agentSetupPolicy":machine,"allowed":allowed}));
    tx(s, |db| {
        let token = one(
            db,
            "SELECT t.id,t.scopes FROM paired_machines m
            JOIN mcp_server_tokens t ON t.id=m.local_token_id
            WHERE m.environment_id=? AND m.state='paired' AND t.kind='peer' AND t.revoked IS NULL",
            [&machine],
        )?
        .ok_or_else(|| error(409, "Pair this machine again before enabling agent setup."))?;
        if let Some(old) = one(db, "SELECT request FROM machine_commands WHERE id=?", [&id])? {
            if old["request"] != fingerprint {
                return Err(error(409, "Request ID was already used."));
            }
            return Ok(());
        }
        let mut scopes: Vec<String> =
            serde_json::from_str(text(&token, "scopes")).map_err(|_| Failure::storage())?;
        scopes.retain(|scope| scope != AGENT_CREATE_SCOPE);
        if allowed {
            scopes.push(AGENT_CREATE_SCOPE.into());
        }
        scopes.sort();
        db.execute(
            "UPDATE mcp_server_tokens SET scopes=? WHERE id=?",
            params![json!(scopes).to_string(), text(&token, "id")],
        )?;
        db.execute("INSERT INTO machine_agent_setup_policy VALUES(?,?) ON CONFLICT(environment_id) DO UPDATE SET allowed=excluded.allowed", params![machine, allowed])?;
        db.execute(
            "INSERT INTO machine_commands VALUES(?,?,?,NULL)",
            params![id, fingerprint, machine],
        )?;
        Ok(())
    })?;
    visible(s, &row(s, &machine)?)
}

fn validate_agent_create(agent: &Value) -> Result<()> {
    fields(
        agent,
        &[
            "id",
            "name",
            "providerInstance",
            "model",
            "instructions",
            "modelOptions",
            "role",
            "threadLimit",
            "toolBudget",
            "isolationMode",
        ],
    )?;
    request_id(&agent["id"])?;
    Ok(())
}

fn require_agent_setup(db: &Connection, token_id: &str) -> Result<()> {
    let allowed = one(
        db,
        "SELECT 1 FROM paired_machines m
        JOIN machine_agent_setup_policy p USING(environment_id)
        JOIN mcp_server_tokens t ON t.id=m.local_token_id
        WHERE m.local_token_id=?1 AND m.state='paired' AND p.allowed=1
        AND t.kind='peer' AND t.revoked IS NULL
        AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value=?2)",
        params![token_id, AGENT_CREATE_SCOPE],
    )?;
    if allowed.is_none() {
        return Err(error(403, AGENT_SETUP_PERMISSION));
    }
    Ok(())
}

pub(super) async fn create_peer_agent(
    s: &AppState,
    agent: &Value,
    header: Option<&str>,
) -> Result<(u16, Value)> {
    let auth = authorize(s, header).await?;
    let created = tx(s, |db| {
        require_agent_setup(db, text(&auth, "id"))?;
        validate_agent_create(agent)?;
        no_secrets(agent, &[text(&auth, "token")])?;
        let (status, created) = local_agents::create(s, db, agent, &mut Default::default())?;
        let summary = one(
            db,
            &format!("{AGENT_ROSTER} WHERE id=?"),
            [text(&created, "id")],
        )?
        .ok_or_else(Failure::storage)?;
        let summary = agent_summary(summary, false);
        no_secrets(&summary, &[text(&auth, "token")])?;
        Ok((status, summary))
    })?;
    super::roster_changed(s, Some(text(&auth, "id")));
    Ok(created)
}

pub(super) async fn peer_agent_models(
    s: &AppState,
    value: &Value,
    header: Option<&str>,
) -> Result<Value> {
    let auth = authorize(s, header).await?;
    with_db(s, |db| require_agent_setup(db, text(&auth, "id")))?;
    fields(value, &["providerInstance"])?;
    let provider = field(&value["providerInstance"], 64)?;
    let models = crate::harness::model_catalog::models_for_instance(s, &provider, true).await?;
    no_secrets(&models, &[text(&auth, "token")])?;
    Ok(models)
}

fn agent_setup_peer(s: &AppState, machine: &str) -> Result<Value> {
    let paired = row(s, machine).map_err(|failure| {
        if failure.status == 404 {
            error(403, AGENT_SETUP_PERMISSION)
        } else {
            failure
        }
    })?;
    if paired["state"] != "paired" || !with_db(s, |db| agent_setup_allowed(db, machine))? {
        return Err(error(403, AGENT_SETUP_PERMISSION));
    }
    Ok(paired)
}

pub(super) async fn remote_agent_setup(s: &AppState, value: &Value, path: &str) -> Result<Value> {
    let creating = path == PEER_AGENT_CREATE;
    let body = if creating {
        fields(value, &["id", "environmentId", "agent"])?;
        validate_agent_create(&value["agent"])?;
        value["agent"].clone()
    } else {
        fields(value, &["id", "environmentId", "providerInstance"])?;
        json!({"providerInstance":field(&value["providerInstance"], 64)?})
    };
    let id = request_id(&value["id"])?;
    let machine = request_id(&value["environmentId"])?;
    let r = agent_setup_peer(s, &machine)?;
    let origin = text(&r, "origin");
    let token = crypt(s, text(&r, "token"), origin, false)?;
    let back = crypt(
        s,
        text(&r, "return_token"),
        &format!("{origin}:return"),
        false,
    )?;
    let secrets = [token.as_str(), back.as_str()];
    no_secrets(&body, &secrets)?;
    let route = connection(
        s,
        origin,
        &machine,
        &peer_client()?,
        RemoteRequest::Standard,
    )
    .await
    .map_err(|failure| {
        if matches!(failure.status, 502..=504) {
            error(503, "Paired machine is offline.")
        } else {
            failure
        }
    })?;
    if agent_setup_peer(s, &machine)?["local_token_id"] != r["local_token_id"] {
        return Err(error(403, AGENT_SETUP_PERMISSION));
    }
    if creating {
        // Reserve only the digest. The receiver owns the outcome and reauthorizes each retry.
        let mut command = json!({"createAgentOn":machine,"agent":body});
        command.sort_all_objects();
        let fingerprint = hash(&command);
        tx(s, |db| {
            db.execute(
                "INSERT OR IGNORE INTO machine_commands VALUES(?,?,?,NULL)",
                params![id, fingerprint, machine],
            )?;
            let saved = one(db, "SELECT request FROM machine_commands WHERE id=?", [&id])?;
            if saved.is_none_or(|saved| saved["request"] != fingerprint) {
                return Err(error(409, "Request ID was already used."));
            }
            Ok(())
        })?;
    }
    let result = match route
        .request(s, path, Some(&token), Some(&body), RemoteRequest::Standard)
        .await
    {
        Ok(result) => result,
        Err(failure) => {
            no_secrets(&json!(failure.message), &secrets)?;
            return Err(failure);
        }
    };
    no_secrets(&result, &secrets)?;
    if !creating {
        return Ok(result);
    }
    let summary = agents(&json!({"agents":[result]}))?[0].clone();
    if summary["id"] != body["id"] {
        return Err(error(502, "Paired machine returned an invalid agent."));
    }
    no_secrets(&route.peer, &secrets)?;
    for _ in 0..3 {
        let current = row(s, &machine)?;
        if current["local_token_id"] != r["local_token_id"] {
            return Err(error(403, AGENT_SETUP_PERMISSION));
        }
        let roster = route
            .request(s, PEER_AGENTS, Some(&token), None, RemoteRequest::Standard)
            .await?;
        if cache_roster(s, &current, &roster, &secrets)? {
            mark_online(s, &current, &route.peer)?;
            return Ok(summary);
        }
    }
    Err(error(
        503,
        "Agent was saved on the paired machine. Retry to refresh the agent list.",
    ))
}
