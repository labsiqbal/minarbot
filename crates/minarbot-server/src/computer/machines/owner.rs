//! Settings shared by two machines paired with an owner code. A normal
//! messaging token cannot acquire this scope by enabling agent access.
use super::{
    access::{self, AGENT_ACCESS_SCOPE},
    checked_code,
    credentials::{authorize, crypt, now},
    environment, fields, hash,
    health::check_machine,
    invalid, prior, request_id,
    requests::{connection, peer_client, RemoteRequest},
    row, tx, visible, with_db,
};
use crate::computer::error;
use crate::computer::Result;
use crate::files::{one, text};
use crate::web::Failure;
use crate::AppState;
use axum::http::Method;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub(super) const SETTINGS: &str = "machines:settings";

pub(super) fn grant(db: &Connection, id: &str) -> Result<()> {
    for scope in [AGENT_ACCESS_SCOPE, SETTINGS] {
        let updated = db.execute(
            "UPDATE mcp_server_tokens SET scopes=CASE WHEN EXISTS(SELECT 1 FROM json_each(scopes) WHERE value=?1)
                THEN scopes ELSE json_insert(scopes,'$[#]',?1) END
             WHERE id=?2 AND kind='peer' AND revoked IS NULL",
            params![scope, id],
        )?;
        if updated != 1 {
            return Err(Failure::storage());
        }
    }
    Ok(())
}

pub(super) fn paired(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM mcp_server_tokens t, json_each(t.scopes) s
         WHERE t.id=?1 AND t.kind='peer' AND t.revoked IS NULL AND s.value=?2)",
        params![id, SETTINGS],
        |row| row.get(0),
    )?)
}

/// Bind the grant and its retry receipt to the same live pairing. A removal or
/// a different pairing while the other machine replied cancels the change.
fn finish(db: &Connection, peer: &Value, id: &str, fingerprint: &str) -> Result<()> {
    let machine = text(peer, "environment_id");
    let token = text(peer, "local_token_id");
    let live = one(
        db,
        "SELECT 1 FROM paired_machines
         WHERE environment_id=? AND local_token_id=? AND state='paired'",
        params![machine, token],
    )?;
    if live.is_none() {
        return Err(invalid());
    }
    if paired(db, token)? {
        return Err(error(409, "This machine already belongs to My machines."));
    }
    grant(db, token)?;
    db.execute(
        "INSERT INTO machine_commands VALUES(?,?,?,NULL)",
        params![id, fingerprint, machine],
    )?;
    Ok(())
}

/// An existing connection proves which machine is on the other end. The new
/// owner code proves the owner wants to grant more access on both sides.
pub(super) async fn upgrade(s: &AppState, id: &str, machine: &str, code: &str) -> Result<Value> {
    let peer = row(s, machine)?;
    let origin = text(&peer, "origin");
    let fingerprint = hash(&json!({"origin":origin,"code":code}));
    if let Some(command) = prior(s, id, &fingerprint)? {
        if command["environment_id"] != machine {
            return Err(invalid());
        }
        return visible(s, &peer);
    }
    if peer["state"] != "paired" || with_db(s, |db| paired(db, text(&peer, "local_token_id")))? {
        return Err(error(
            409,
            "This machine is already paired. Review its access in Settings → Machines.",
        ));
    }
    let client = peer_client()?;
    let route = connection(s, origin, machine, &client, RemoteRequest::Standard).await?;
    let token = crypt(s, text(&peer, "token"), origin, false)?;
    let request = json!({
        "id": id,
        "code": code,
        "sameOwner": true,
        "environmentId": machine,
        "upgrade": environment(s)?["id"],
    });
    let accepted = route
        .request(
            s,
            "/api/pairing/redeem",
            Some(&token),
            Some(&request),
            RemoteRequest::Standard,
        )
        .await?;
    if accepted != json!({"id":id,"environmentId":machine,"sameOwner":true}) {
        return Err(invalid());
    }
    tx(s, |db| finish(db, &peer, id, &fingerprint))?;
    check_machine(s, &peer, &client, RemoteRequest::Standard).await?;
    s.events.machines_changed();
    let _ = access::notify_change(s, &peer).await;
    visible(s, &row(s, machine)?)
}

pub(super) async fn accept(s: &AppState, v: &Value, header: Option<&str>) -> Result<Value> {
    fields(v, &["id", "code", "sameOwner", "environmentId", "upgrade"])?;
    let code = checked_code(&v["code"], true)?;
    let id = request_id(&v["id"])?;
    let machine = request_id(&v["upgrade"])?;
    let local = environment(s)?["id"].clone();
    if v["sameOwner"] != true || v["environmentId"] != local {
        return Err(invalid());
    }
    let auth = authorize(s, header).await?;
    let peer = row(s, &machine)?;
    if peer["state"] != "paired" || auth["id"] != peer["local_token_id"] {
        return Err(invalid());
    }
    let fingerprint = hash(&json!({"upgrade":auth["id"],"code":code}));
    let ok = json!({"id":id,"environmentId":local,"sameOwner":true});
    if prior(s, &id, &fingerprint)?.is_some() {
        let token = text(&auth, "id");
        if with_db(
            s,
            |db| Ok(paired(db, token)? && access::granted(db, token)?),
        )? {
            return Ok(ok);
        }
        return Err(invalid());
    }
    let time = now(s).await?;
    tx(s, |db| {
        let changed = db.execute(
            "UPDATE pairing_codes SET used=1 WHERE digest=? AND used=0 AND expires>?
             AND NOT EXISTS(SELECT 1 FROM pairing_code_targets WHERE id=pairing_codes.id)
             AND NOT EXISTS(SELECT 1 FROM ssh_machine_routes WHERE id=pairing_codes.id)",
            params![hash(&json!(code)), time],
        )?;
        if changed != 1 {
            return Err(invalid());
        }
        finish(db, &peer, &id, &fingerprint)
    })?;
    s.events.machines_changed();
    Ok(ok)
}

/// The owner can answer a pending private card. Vault management, pairing,
/// trust changes, host networking and recovery stay local.
/// Never forward another forward route.
pub(super) fn settings(method: &Method, path: &str) -> bool {
    if path.contains("..") || path.contains("//") || path.contains(['%', '\\']) {
        return false;
    }
    let read = matches!(*method, Method::GET | Method::HEAD);
    let write = method == Method::POST;
    match path
        .trim_start_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["api", "environment"] | ["api", "secret-requests", "respond"] => write,
        ["api", "usage" | "host-metrics"] => read,
        ["api", "settings", "time-zone"] | ["api", "conversations", "settings"] => read || write,
        ["api", "provider-instances"] => write,
        ["api", "provider-instances", "detected"] => read,
        ["api", "provider-instances", "background"] => read || write,
        ["api", "provider-instances", id, "update" | "refresh" | "delete" | "test" | "sign-in" | "sign-in-code"] => {
            write && !id.is_empty()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_machine_preferences_and_providers_are_editable() -> Result<()> {
        for path in [
            "/api/environment",
            "/api/conversations/settings",
            "/api/settings/time-zone",
            "/api/provider-instances/work/update",
        ] {
            assert!(settings(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/machines/agent-access",
            "/api/machines",
            "/api/pairing-codes",
            "/api/machines/id/forward/environment",
            "/api/vault",
            "/api/backup/restore",
            "/api/provider-instances/../delete",
            "/api/provider-instances/a%2fb/delete",
        ] {
            assert!(!settings(&Method::POST, path), "{path}");
            assert!(!settings(&Method::GET, path), "{path}");
        }
        assert!(!settings(&Method::POST, "/api/host-metrics"));
        Ok(())
    }
}
