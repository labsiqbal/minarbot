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

/// Owner review routes that require a live owner-code pairing (`machines:settings`
/// plus active agent access) on the machine running the agent or Chief of Staff.
/// Add any new remote-reviewable card endpoint here so both forwarding and
/// receiving gates stay in lockstep.
pub(super) fn review_route(method: &Method, parts: &[&str]) -> bool {
    let write = method == Method::POST;
    match parts {
        ["api", "secret-requests" | "vault", "respond"] => write,
        ["api", "guide", "changes", id] => write && crate::data::uuid(id),
        _ => false,
    }
}

/// Checks inside the caller's DB lock that a forwarded owner-review request
/// still belongs to a live, unrevoked owner-code pairing, returning the
/// paired machine identity to record alongside the review. Local requests
/// (`peer` is `None`) pass through and return `Ok(None)`.
pub(crate) fn require_review(
    peer: Option<&super::access::Forwarded>,
    db: &Connection,
    now: i64,
    refusal: &str,
) -> Result<Option<super::access::ReviewMachine>> {
    let Some(peer) = peer else {
        return Ok(None);
    };
    peer.owner_machine(db, now)?
        .map(Some)
        .ok_or_else(|| error(403, refusal))
}

/// Returns whether a paired peer token ID currently holds live owner-code
/// pairing with active agent access.
pub(crate) fn token_can_review(db: &Connection, token_id: &str, now: i64) -> Result<bool> {
    Ok(one(
        db,
        "SELECT 1
         FROM paired_machines m
         JOIN mcp_server_tokens t ON m.local_token_id = t.id
         WHERE m.state = 'paired'
           AND t.id = ?1
           AND t.kind = 'peer'
           AND t.revoked IS NULL
           AND (t.expires IS NULL OR t.expires > ?2)
           AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value = ?3)
           AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value = ?4)",
        params![token_id, now, AGENT_ACCESS_SCOPE, SETTINGS],
    )?
    .is_some())
}

/// The owner can answer pending private and Chief of Staff review cards.
/// Vault management, pairing, trust changes, host networking and recovery
/// stay local. Never forward another forward route.
pub(super) fn settings(method: &Method, path: &str) -> bool {
    if path.contains("..") || path.contains("//") || path.contains(['%', '\\']) {
        return false;
    }
    let read = matches!(*method, Method::GET | Method::HEAD);
    let write = method == Method::POST;
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if review_route(method, parts.as_slice()) {
        return true;
    }
    match parts.as_slice() {
        ["api", "environment"] => write,
        ["api", "usage" | "host-metrics"] => read,
        ["api", "settings", "time-zone"] | ["api", "conversations", "settings"] => read || write,
        ["api", "provider-instances"] => write,
        ["api", "provider-instances", "detected"] => read,
        ["api", "provider-instances", "background"] => read || write,
        ["api", "provider-instances", "cli-updates"] => read,
        ["api", "provider-instances", "cli-updates", "check" | "apply"] => write,
        ["api", "agents", id, "delete"] => write && crate::data::uuid(id),
        ["api", "provider-instances", id, "update" | "refresh" | "delete" | "test" | "sign-in" | "sign-in-code"] => {
            write && !id.is_empty()
        }
        // Connected apps (Composio)
        ["api", "connected-apps"] | ["api", "connected-apps", "accounts"] => read,
        ["api", "connected-apps", "logo", id] => read && !id.is_empty(),
        ["api", "connected-apps", "key"] => read || write,
        ["api", "connected-apps", "key", "remove"] => write,
        ["api", "connected-apps", "connect" | "disconnect" | "grant-all", id] => {
            write && !id.is_empty()
        }
        // Skills, skill packs, and learning
        ["api", "skills"] | ["api", "skill-packs"] => read || write,
        ["api", "skills", "starters" | "inherited"] => read,
        ["api", "skills", id] | ["api", "skill-packs", id] => (read || write) && !id.is_empty(),
        ["api", "learning", "weights"] => read || write,
        ["api", "learning", "proposals", id, "approve" | "reject" | "revert"] => {
            write && !id.is_empty()
        }
        ["api", "agents", id, "learning"] => read && !id.is_empty(),
        ["api", "agents", id, "learning", "run"] => write && !id.is_empty(),
        // MCP connections (never mcp-server tokens)
        ["api", "mcp"] => read || write,
        ["api", "mcp", "inherited"] => read,
        ["api", "mcp", "test"] => write,
        ["api", "mcp", id] => (read || write) && !id.is_empty(),
        ["api", "mcp", id, "remove"] => write && !id.is_empty(),
        // Decision model and email settings (never inbound relay webhook)
        ["api", "settings", "decisions"] => read || write,
        ["api", "settings", "decisions", "check"] => write,
        ["api", "email", "settings"] => read || write,
        // Voice, browser device pairing, Computer setup, Shared data, Backup,
        // External access, and Vault (keep machine pairing and backup restore
        // local).
        ["api", "voice"] => read || write,
        ["api", "voice", "download" | "models"] => write,
        ["api", "device-pairing"] => read || write,
        ["api", "device-pairing", "code" | "revoke"] => write,
        ["api", "settings", "computer"] => read || write,
        ["api", "data"] => read,
        ["api", "data", "query" | "drop"] => write,
        ["api", "backup"] => read || write,
        ["api", "backup", "clear" | "dismiss"] => write,
        ["api", "backup", "file", token] => read && !token.is_empty(),
        ["api", "mcp-server", "peer-tokens"] => read || write,
        ["api", "mcp-server", "peer-tokens", id, "revoke"] => write && crate::data::uuid(id),
        ["api", "vault"] => read || write,
        ["api", "vault", "delete"] => write,
        ["api", "projects", id, "development"] => (read || write) && !id.is_empty(),
        ["api", "agents", id, "email", ..] => (read || write) && !id.is_empty(),
        _ => automation(read, write, parts.as_slice()) || computer(read, write, parts.as_slice()),
    }
}

/// Agents' Computers and browsers, their live views included, and the Chief
/// of Staff's Tasks and Monitor.
fn computer(read: bool, write: bool, parts: &[&str]) -> bool {
    match parts {
        ["api", "agents", id, "computer"] | ["api", "agents", id, "computer", "dev"] => {
            (read || write) && !id.is_empty()
        }
        ["api", "agents", id, "computer", "screenshot" | "vnc"] => read && !id.is_empty(),
        ["api", "agents", id, "computer", "start" | "stop" | "control" | "input" | "open-url" | "vnc-ticket"] => {
            write && !id.is_empty()
        }
        ["api", "browser-preview", "agents" | "ws"] => read,
        ["api", "browser-preview", "agents", id, "ws"] => read && !id.is_empty(),
        ["api", "vulp", "monitor" | "tasks"] => read,
        ["api", "vulp", "tasks", "seen"] => write,
        ["api", "vulp", "tasks", id, "report"] => read && !id.is_empty(),
        _ => false,
    }
}

/// Routines, Workflows and the Calendar across the machine's agents.
fn automation(read: bool, write: bool, parts: &[&str]) -> bool {
    match parts {
        ["api", "automation-calendar"]
        | ["api", "automation-calendar", "stream" | "routines.ics"]
        | ["api", "routine-schedule"]
        | ["api", "workflows" | "workflow-notifications"] => read,
        ["api", "routines" | "workflows" | "workflow-runs", id] => read && crate::data::uuid(id),
        ["api", "routines", id, action] => {
            crate::data::uuid(id)
                && match *action {
                    "runs" | "flow-runs" | "webhook-events" => read,
                    "edit" | "delete" | "test" => write,
                    "flow" | "webhook" => read || write,
                    _ => false,
                }
        }
        ["api", "workflows", id, action] => {
            crate::data::uuid(id)
                && match *action {
                    "runs" | "versions" | "webhook-events" => read,
                    "edit" | "delete" | "restore" | "run" => write,
                    "schedule" | "webhook" => read || write,
                    _ => false,
                }
        }
        ["api", "workflow-waits", id, step] => {
            read && crate::data::uuid(id) && step.parse::<u32>().is_ok()
        }
        ["api", "workflow-runs", id, "approve" | "cancel" | "retry"]
        | ["api", "workflow-notifications", id, "read"] => write && crate::data::uuid(id),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_machine_preferences_providers_and_review_cards_are_editable() -> Result<()> {
        for path in [
            "/api/environment",
            "/api/conversations/settings",
            "/api/settings/time-zone",
            "/api/provider-instances/work/update",
            "/api/provider-instances/cli-updates/check",
            "/api/provider-instances/cli-updates/apply",
            "/api/secret-requests/respond",
            "/api/vault/respond",
            "/api/guide/changes/11111111-1111-4111-8111-111111111111",
            "/api/agents/11111111-1111-4111-8111-111111111111/delete",
            "/api/connected-apps/key",
            "/api/connected-apps/key/remove",
            "/api/connected-apps/connect/gmail",
            "/api/connected-apps/disconnect/acc_1",
            "/api/connected-apps/grant-all/gmail",
            "/api/skills",
            "/api/skills/s1",
            "/api/skill-packs",
            "/api/skill-packs/p1",
            "/api/learning/weights",
            "/api/learning/proposals/p1/approve",
            "/api/learning/proposals/p1/reject",
            "/api/learning/proposals/p1/revert",
            "/api/agents/a1/learning/run",
            "/api/mcp",
            "/api/mcp/test",
            "/api/mcp/m1",
            "/api/mcp/m1/remove",
            "/api/settings/decisions",
            "/api/settings/decisions/check",
            "/api/email/settings",
            "/api/voice",
            "/api/voice/download",
            "/api/voice/models",
            "/api/device-pairing",
            "/api/device-pairing/code",
            "/api/device-pairing/revoke",
            "/api/settings/computer",
            "/api/data/query",
            "/api/data/drop",
            "/api/backup",
            "/api/backup/clear",
            "/api/backup/dismiss",
            "/api/mcp-server/peer-tokens",
            "/api/mcp-server/peer-tokens/11111111-1111-4111-8111-111111111111/revoke",
            "/api/vault",
            "/api/vault/delete",
        ] {
            assert!(settings(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/provider-instances/cli-updates",
            "/api/connected-apps",
            "/api/connected-apps/accounts",
            "/api/connected-apps/logo/gmail",
            "/api/connected-apps/key",
            "/api/skills",
            "/api/skills/starters",
            "/api/skills/inherited",
            "/api/skills/s1",
            "/api/skill-packs",
            "/api/skill-packs/p1",
            "/api/learning/weights",
            "/api/agents/a1/learning",
            "/api/mcp",
            "/api/mcp/inherited",
            "/api/mcp/m1",
            "/api/settings/decisions",
            "/api/email/settings",
            "/api/voice",
            "/api/device-pairing",
            "/api/settings/computer",
            "/api/data",
            "/api/backup",
            "/api/backup/file/tok123",
            "/api/mcp-server/peer-tokens",
            "/api/vault",
        ] {
            assert!(settings(&Method::GET, path), "GET {path}");
        }
        for (method, path) in [
            (Method::POST, "/api/provider-instances/cli-updates"),
            (Method::POST, "/api/skills/starters"),
            (Method::POST, "/api/skills/inherited"),
            (Method::POST, "/api/mcp/inherited"),
            (Method::GET, "/api/mcp/test"),
            (Method::GET, "/api/connected-apps/key/remove"),
            (Method::POST, "/api/connected-apps/logo/gmail"),
            (Method::GET, "/api/learning/proposals/p1/approve"),
            (Method::POST, "/api/agents/a1/learning"),
            (Method::GET, "/api/agents/a1/learning/run"),
            (Method::GET, "/api/settings/decisions/check"),
            (Method::POST, "/api/email/inbound"),
            (Method::GET, "/api/email/inbound"),
            (Method::POST, "/api/data"),
            (Method::GET, "/api/data/query"),
            (Method::GET, "/api/data/drop"),
            (Method::GET, "/api/voice/download"),
            (Method::GET, "/api/device-pairing/code"),
            (Method::GET, "/api/backup/clear"),
            (Method::POST, "/api/backup/file/tok123"),
            (Method::GET, "/api/vault/delete"),
            (
                Method::POST,
                "/api/mcp-server/peer-tokens/not-a-uuid/revoke",
            ),
            (
                Method::GET,
                "/api/agents/11111111-1111-4111-8111-111111111111/delete",
            ),
        ] {
            assert!(!settings(&method, path), "{method} {path}");
        }
        assert!(!settings(&Method::POST, "/api/agents/not-a-uuid/delete"));
        assert!(!settings(
            &Method::GET,
            "/api/guide/changes/11111111-1111-4111-8111-111111111111"
        ));
        assert!(!settings(&Method::POST, "/api/guide/changes/not-a-uuid"));
        assert!(!settings(&Method::POST, "/api/guide/changes/"));
        assert!(!settings(
            &Method::POST,
            "/api/guide/changes/11111111-1111-4111-8111-111111111111/extra"
        ));
        for path in [
            "/api/machines/agent-access",
            "/api/machines",
            "/api/pairing-codes",
            "/api/machines/id/forward/environment",
            "/api/install/tokens",
            "/api/backup/restore",
            "/api/provider-instances/../delete",
            "/api/provider-instances/a%2fb/delete",
            "/api/guide/changes/../vault",
        ] {
            assert!(!settings(&Method::POST, path), "{path}");
            assert!(!settings(&Method::GET, path), "{path}");
        }
        assert!(!settings(&Method::POST, "/api/host-metrics"));
        Ok(())
    }
}
