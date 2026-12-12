//! Validation and caching of a paired machine's agent roster and provider report.

use super::{field, fields, no_secrets, request_id, tx, with_db};
use crate::computer::{error, Result};
use crate::data::providers;
use crate::files::{one, text};
use crate::AppState;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub(super) fn agents(value: &Value) -> Result<Value> {
    fields(
        value,
        &[
            "agents",
            "messagingAllowed",
            "agentAccess",
            "providerInstances",
            "agentProviderInstances",
        ],
    )?;
    if ["messagingAllowed", "agentAccess"]
        .iter()
        .any(|key| value.get(key).is_some_and(|v| !v.is_boolean()))
    {
        return Err(error(502, "Invalid remote messaging policy."));
    }
    let list = value["agents"]
        .as_array()
        .filter(|v| v.len() <= 500)
        .ok_or_else(|| error(502, "Invalid remote agent list."))?;
    let mut result = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for a in list {
        fields(
            a,
            &[
                "id",
                "name",
                "role",
                "model",
                "status",
                "hidden",
                "visibilityRevision",
            ],
        )?;
        if a.get("hidden").is_some_and(|v| !v.is_boolean())
            || a.get("visibilityRevision").is_some_and(|v| !v.is_u64())
        {
            return Err(error(502, "Invalid remote agent list."));
        }
        let id = request_id(&a["id"])?;
        if !ids.insert(id.clone()) {
            return Err(error(502, "Invalid remote agent list."));
        }
        result.push(json!({"id":id,"name":crate::data::field(a,"name",200)?,"role":text(a,"role").chars().filter(|c|!c.is_control() && *c!='\u{2028}'&&*c!='\u{2029}').collect::<String>().trim().chars().take(60).collect::<String>(),"model":a["model"].as_str().filter(|s|s.encode_utf16().count()<=200).unwrap_or(""),"status":field(&a["status"],32)?}));
        // Only agents ever hidden carry these, so cached rosters keep their shape.
        if let Some(last) = result.last_mut() {
            if a["hidden"] == true {
                last["hidden"] = json!(true);
            }
            if let Some(revision) = a["visibilityRevision"].as_u64().filter(|r| *r > 0) {
                last["visibilityRevision"] = json!(revision);
            }
        }
    }
    Ok(json!(result))
}
pub(super) fn provider_report(roster: &Value, agents: &Value) -> Result<Option<Value>> {
    let invalid = || error(502, "Invalid remote provider report.");
    let (accounts, bindings) = match (
        roster.get("providerInstances"),
        roster.get("agentProviderInstances"),
    ) {
        (None, None) => return Ok(None),
        (Some(accounts), Some(Value::Object(bindings))) => (accounts, bindings),
        _ => return Err(invalid()),
    };
    providers::validate_metadata(accounts).map_err(|_| invalid())?;
    let account_ids = accounts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["id"].as_str())
        .collect::<std::collections::HashSet<_>>();
    let agent_ids = agents
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["id"].as_str())
        .collect::<std::collections::HashSet<_>>();
    if bindings.len() > agent_ids.len()
        || bindings.iter().any(|(agent, account)| {
            !agent_ids.contains(agent.as_str())
                || !account.is_null() && account.as_str().is_none_or(|id| !account_ids.contains(id))
        })
    {
        return Err(invalid());
    }
    Ok(Some(
        json!({"providerInstances":public_peer_providers(accounts),"agentProviderInstances":bindings}),
    ))
}

pub(super) fn public_peer_providers(providers: &Value) -> Value {
    json!(providers
        .as_array()
        .into_iter()
        .flatten()
        .map(|provider| {
            json!({"id":text(provider, "id"),"displayName":text(provider, "displayName"),
            "enabled":provider["enabled"] == true,"installed":provider["installed"] == true})
        })
        .collect::<Vec<_>>())
}

pub(in crate::computer) fn agent_provider_block(
    db: &Connection,
    machine: &str,
    agent: &str,
) -> Result<Option<String>> {
    let row = one(db, "SELECT m.name FROM machine_provider_reports r JOIN paired_machines m USING(environment_id),json_each(r.report,'$.agentProviderInstances') b WHERE m.environment_id=? AND b.key=? AND b.type='null'",[machine,agent])?;
    Ok(row.map(|row| format!("No provider on {}", text(&row, "name"))))
}

pub(super) fn cache_provider_report(
    db: &Connection,
    id: &str,
    report: Option<&Value>,
) -> Result<()> {
    if let Some(report) = report {
        db.execute("INSERT INTO machine_provider_reports VALUES(?,?) ON CONFLICT(environment_id) DO UPDATE SET report=excluded.report",params![id,report.to_string()])?;
    } else {
        db.execute(
            "DELETE FROM machine_provider_reports WHERE environment_id=?",
            [id],
        )?;
    }
    Ok(())
}

pub(super) fn cache_roster(
    s: &AppState,
    r: &Value,
    roster: &Value,
    secrets: &[&str],
) -> Result<bool> {
    let cached = agents(roster)?;
    let providers = provider_report(roster, &cached)?;
    no_secrets(&json!({"cached":cached,"providers":providers}), secrets)?;
    let serialized = cached.to_string();
    let mut access_changed = false;
    let updated = tx(s, |db| {
        let id = text(r, "environment_id");
        let token_id = text(r, "local_token_id");
        // A roster read may have started before a concurrent create refreshed this cache.
        let changed = db.execute(
            "UPDATE paired_machines SET agents=?1 WHERE environment_id=?2 AND local_token_id=?3 AND (agents=?4 OR agents=?1)",
            params![serialized, id, token_id, text(r, "agents")],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        cache_provider_report(db, id, providers.as_ref())?;
        let access = roster["agentAccess"].as_bool().unwrap_or(false) as i64;
        access_changed = db.execute(
            "INSERT INTO computer_peer_access VALUES(?,?) ON CONFLICT(token_id) DO UPDATE SET allowed=excluded.allowed WHERE allowed<>excluded.allowed",
            params![token_id,access],
        )? != 0;
        if let Some(allowed) = roster["messagingAllowed"].as_bool() {
            db.execute("INSERT INTO computer_peer_messaging VALUES(?,?) ON CONFLICT(token_id) DO UPDATE SET allowed=excluded.allowed",params![token_id,allowed as i64])?;
        } else {
            db.execute(
                "DELETE FROM computer_peer_messaging WHERE token_id=?",
                [token_id],
            )?;
        }
        Ok(true)
    })?;
    if access_changed || (updated && serialized != text(r, "agents")) {
        s.events.machines_changed();
    }
    Ok(updated)
}

pub(super) fn mark_online(s: &AppState, r: &Value, peer: &Value) -> Result<i64> {
    let seen = s.config.now();
    with_db(s, |db| {
        db.execute(
            "UPDATE paired_machines SET status='online',name=?,version=?,last_seen=? WHERE environment_id=? AND local_token_id=?",
            params![text(peer, "name"), text(peer, "version"), seen, text(r, "environment_id"), text(r, "local_token_id")],
        )?;
        Ok(seen)
    })
}
