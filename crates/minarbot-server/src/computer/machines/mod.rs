//! Paired machines: identity, pairing, peer credentials, remote agents and updates.

use super::{error, ssh, Result};
use crate::{
    data::agents as local_agents,
    files::{one, rows, text},
    web::Failure,
    AppState,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

mod access;
mod credentials;
mod discover;
mod health;
mod installations;
#[cfg(test)]
mod local_routes;
mod owner;
mod pairing;
mod peer_agents;
mod requests;
mod roster;
mod routes;
mod sockets;
mod ssh_routes;
mod updates;

#[cfg(test)]
mod tests;

pub(super) use access::{forward, forward_target};
pub(crate) use access::{gate as agent_access_gate, roster_change, Forwarded, ReviewMachine};
pub(super) use credentials::authorize_route;
pub use credentials::bridge;
pub(crate) use credentials::now;
pub use health::health;
pub(crate) use health::roster_changed;
pub(crate) use owner::{require_review as require_owner_review, token_can_review};
pub(crate) use pairing::pairing_code;
use peer_agents::agent_setup_allowed;
pub use requests::call_tool;
pub(crate) use roster::agent_provider_block;
use roster::public_peer_providers;
pub use routes::handle;
pub(super) use routes::handle_route;
use ssh_routes::ssh_route;
pub(super) use ssh_routes::{ssh_cancel, ssh_environment, ssh_paired, ssh_pairing_code};
pub use updates::{
    authorize_update, download_release, ensure_updates_allowed, set_updates, update_remote,
};

fn hash(v: &Value) -> String {
    digest(v.to_string().as_bytes())
}
fn digest(v: &[u8]) -> String {
    format!("{:x}", Sha256::digest(v))
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut v = [0; N];
    getrandom::getrandom(&mut v).map_err(|_| Failure::storage())?;
    Ok(v)
}
fn fields(v: &Value, keys: &[&str]) -> Result<()> {
    if !crate::files::keys(v, keys) {
        return Err(error(400, "Invalid machine request."));
    }
    Ok(())
}
fn field(v: &Value, max: usize) -> Result<String> {
    let s = v
        .as_str()
        .filter(|s| {
            !s.trim().is_empty()
                && s.encode_utf16().count() <= max
                && !s.chars().any(|c| c < ' ' || c == '\u{7f}')
        })
        .ok_or_else(|| error(400, "Invalid machine field."))?;
    Ok(s.trim().into())
}
fn request_id(v: &Value) -> Result<String> {
    v.as_str()
        .filter(|v| crate::web::id(v).is_some())
        .map(str::to_owned)
        .ok_or_else(|| error(400, "Invalid request ID."))
}
fn credential(v: &Value) -> Result<String> {
    v.as_str()
        .filter(|s| (16..=4096).contains(&s.len()) && token_syntax(s))
        .map(str::to_owned)
        .ok_or_else(|| error(400, "Invalid peer credential."))
}
fn token_syntax(s: &str) -> bool {
    !s.is_empty()
        && s.trim_end_matches('=')
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~+/-".contains(&b))
}
fn invalid() -> Failure {
    error(400, "Pairing request is invalid or expired.")
}
/// Pairing codes use these 32 letters, which leave out 0, 1, I and O so a
/// code read aloud or typed from another screen is not misread.
const PAIRING_CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const PAIRING_CODE_LENGTH: usize = 12;
const OWNER_CODE_LENGTH: usize = 16;
#[cfg(test)]
fn code(v: &Value) -> Result<String> {
    checked_code(v, false)
}
fn checked_code(v: &Value, owner: bool) -> Result<String> {
    let s = v.as_str().unwrap_or("").to_ascii_uppercase();
    let length = if owner {
        OWNER_CODE_LENGTH
    } else {
        PAIRING_CODE_LENGTH
    };
    if s.len() != length || !s.bytes().all(|b| PAIRING_CODE_ALPHABET.contains(&b)) {
        return Err(invalid());
    }
    Ok(s)
}
// Peers know this machine by its first allowed origin, else its Tailscale
// origin, else the origin it listens on.
pub(crate) fn public_origin(s: &AppState) -> String {
    s.config
        .allowed_origins
        .first()
        .cloned()
        .or_else(|| s.computer.tailscale.origin())
        .unwrap_or_else(|| s.origin.clone())
}
pub fn machine_origin(v: &str) -> Result<String> {
    if v.len() > 2048 || v.trim() != v {
        return Err(error(400, "Invalid machine origin."));
    }
    let u = url::Url::parse(v).map_err(|_| error(400, "Invalid machine origin."))?;
    if !(u.scheme() == "https"
        || u.scheme() == "http"
            && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        || !u.username().is_empty()
        || u.password().is_some()
        || u.path() != "/"
        || u.query().is_some()
        || u.fragment().is_some()
        || v.contains(['?', '#', '\\'])
        || u.origin().ascii_serialization() != v.strip_suffix('/').unwrap_or(v)
    {
        return Err(error(
            400,
            "Use an HTTPS origin without credentials, a path, query, or fragment.",
        ));
    }
    Ok(u.origin().ascii_serialization())
}
fn descriptor(v: &Value) -> Result<Value> {
    fields(v, &["id", "name", "version", "origin"])?;
    Ok(
        json!({"id":request_id(&v["id"])?,"name":field(&v["name"],120)?,"version":field(&v["version"],64)?,"origin":machine_origin(text(v,"origin"))?}),
    )
}
pub fn initialize(db: &Connection) -> crate::db::Result<()> {
    db.execute_batch(include_str!("../machines.sql"))?;
    let host = rustix::system::uname();
    let name = host.nodename().to_string_lossy();
    let name = name.trim().chars().take(120).collect::<String>();
    db.execute(
        "INSERT OR IGNORE INTO environment_identity VALUES(1,?,?)",
        params![uuid::Uuid::new_v4().to_string(), name],
    )?;
    Ok(())
}
fn with_db<T>(s: &AppState, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let g = s.database.lock().map_err(|_| Failure::storage())?;
    f(&g.connection)
}
fn tx<T>(s: &AppState, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    with_db(s, |db| super::transaction(db, f))
}
fn row(s: &AppState, id: &str) -> Result<Value> {
    with_db(s, |db| {
        one(
            db,
            "SELECT * FROM paired_machines WHERE environment_id=?",
            [id],
        )
    })?
    .ok_or_else(|| error(404, "Paired machine not found."))
}
pub fn version() -> String {
    crate::updates::version()
}
pub fn environment(s: &AppState) -> Result<Value> {
    let mut v = with_db(s, |db| {
        one(
            db,
            "SELECT environment_id AS id,name FROM environment_identity WHERE singleton=1",
            [],
        )
    })?
    .ok_or_else(Failure::storage)?;
    v["version"] = version().into();
    v["origin"] = machine_origin(&public_origin(s))?.into();
    Ok(v)
}
fn visible(s: &AppState, r: &Value) -> Result<Value> {
    let cached: Value = serde_json::from_str(text(r, "agents")).map_err(|_| Failure::storage())?;
    let allowed = with_db(s, |db| {
        one(
            db,
            "SELECT allowed FROM machine_update_policy WHERE environment_id=?",
            [text(r, "environment_id")],
        )
    })?
    .is_some_and(|v| v["allowed"] == 1);
    let mut v = json!({"id":r["environment_id"],"environmentId":r["environment_id"],"name":r["name"],"origin":r["origin"],"status":r["status"],"version":r["version"],"lastSeen":r["last_seen"],"agentCount":cached.as_array().map_or(0,|a|a.len()),"agents":cached,"pairingState":r["state"],"allowAgentMessaging":r["allow_agent_messaging"]==1,"allowUpdates":allowed});
    v["allowAgentSetup"] = json!(with_db(s, |db| agent_setup_allowed(
        db,
        text(r, "environment_id")
    ))?);
    (v["allowAgentAccess"], v["agentAccess"]) = with_db(s, |db| {
        let token = text(r, "local_token_id");
        Ok((
            json!(access::granted(db, token)?),
            json!(access::offered(db, token)?),
        ))
    })?;
    if r["state"] == "paired" && with_db(s, |db| owner::paired(db, text(r, "local_token_id")))? {
        v["sameOwner"] = json!(true);
    }
    if let Some(route) = ssh_route(s, text(r, "environment_id"))? {
        let (kind, address) = ssh::selected(s, &route);
        v["route"] = json!(kind);
        v["origin"] = json!(address);
    }
    if let Some(policy) = with_db(s, |db| {
        one(
            db,
            "SELECT allowed FROM computer_peer_messaging WHERE token_id=?",
            [text(r, "local_token_id")],
        )
    })? {
        v["remoteAgentMessaging"] = json!(policy["allowed"] == 1);
    }
    if let Some(report) = with_db(s, |db| {
        one(
            db,
            "SELECT report FROM machine_provider_reports WHERE environment_id=?",
            [text(r, "environment_id")],
        )
    })? {
        let report = crate::web::parse_json(text(&report, "report").as_bytes())?;
        v["providerInstances"] = public_peer_providers(&report["providerInstances"]);
        if let Some(bindings) = report["agentProviderInstances"].as_object() {
            v["agentProviders"] = json!(bindings
                .iter()
                .map(|(id, account)| (
                    id.clone(),
                    local_agents::device_provider_status(text(r, "name"), account)
                ))
                .collect::<serde_json::Map<String, Value>>());
        }
    }
    Ok(v)
}
pub fn list(s: &AppState) -> Result<Vec<Value>> {
    with_db(s, |db| {
        rows(
            db,
            "SELECT * FROM paired_machines ORDER BY name,environment_id",
            [],
        )
    })?
    .iter()
    .map(|r| visible(s, r))
    .collect()
}

fn no_secrets(value: &Value, tokens: &[&str]) -> Result<()> {
    let raw = value.to_string();
    if tokens.iter().any(|t| !t.is_empty() && raw.contains(t)) {
        return Err(error(
            502,
            "Remote response conflicts with peer credentials.",
        ));
    }
    Ok(())
}
const UPDATE_STATUS: &str = "/api/peer/updates";
const UPDATE_APPLY: &str = "/api/peer/updates/apply";
const PEER_AGENTS: &str = "/api/peer/agents";
pub(super) const PEER_AGENT_CREATE: &str = "/api/peer/agents/create";
pub(super) const PEER_AGENT_MODELS: &str = "/api/peer/agents/models";
const AGENT_CREATE_SCOPE: &str = "agents:create";
const AGENT_SETUP_PERMISSION: &str =
    "Agent setup requires permission from both owners in Settings > Machines.";
const PEER_PROBE_HEADER: &str = "x-minarbot-peer-probe";
/// Routes another machine calls without a browser. Each one checks the caller itself.
pub(crate) const PEER_ROUTES: [&str; 7] = [
    "/api/environment",
    "/api/pairing/redeem",
    "/api/machines/reciprocal",
    PEER_AGENTS,
    PEER_AGENT_CREATE,
    PEER_AGENT_MODELS,
    "/api/peer/unpair",
];
/// Whether another machine may call `path`: its machine, MCP, update and install routes.
pub(crate) fn peer_route(path: &str) -> bool {
    PEER_ROUTES.contains(&path)
        || path == "/mcp"
        || crate::updates::transport(path)
        || matches!(
            path,
            "/api/install/script" | "/api/install/release" | "/api/install/pairing-code"
        )
}
/// Peer routes another machine calls before it holds a token.
pub(crate) fn open_peer_route(path: &str) -> bool {
    matches!(
        path,
        "/api/environment" | "/api/pairing/redeem" | "/api/install/script"
    )
}
const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);

fn prior(s: &AppState, id: &str, fingerprint: &str) -> Result<Option<Value>> {
    let v = with_db(s, |db| {
        one(db, "SELECT * FROM machine_commands WHERE id=?", [id])
    })?;
    if let Some(v) = &v {
        if v["request"] != fingerprint {
            return Err(error(409, "Request ID was already used."));
        }
    }
    Ok(v)
}
fn receipt(
    s: &AppState,
    id: &str,
    digest: &str,
    machine: Option<&str>,
    result: &Value,
) -> Result<()> {
    with_db(s, |db| {
        db.execute(
            "INSERT INTO machine_commands VALUES(?,?,?,?)",
            params![id, digest, machine, result.to_string()],
        )?;
        Ok(())
    })
}
