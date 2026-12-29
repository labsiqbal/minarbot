//! Agent access: the owner of a paired machine uses this machine's agents
//! with the full interface. The owner of the agents grants it per machine,
//! which adds a scope to the peer token issued to that machine. The other
//! machine then forwards its browser's agent requests here with that token,
//! and they run as the local owner's requests on allowed routes.

use super::{
    credentials::{authorize, crypt},
    fields, hash, request_id,
    requests::{connection, peer_client, Reach, RemoteRequest},
    row, tx, visible, with_db,
};
use crate::computer::{error, Result};
use crate::files::{one, text};
use crate::sync::Mutex;
use crate::web::Failure;
use crate::AppState;
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderName, HeaderValue, Method},
    response::Response,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The peer token scope that lets a paired machine use agents here.
pub(super) const AGENT_ACCESS_SCOPE: &str = "agents:operate";
/// Marks a request forwarded by a paired machine for agent access.
pub(super) const FORWARD_HEADER: &str = "x-minarbot-agent-access";
/// Sent with roster reads by machines that understand `agentAccess` and
/// `hidden`; older machines reject unknown roster fields.
pub(super) const ROSTER_HEADER: &str = "x-minarbot-roster";
pub(super) const CHANGED_HEADER: &str = "x-minarbot-access-changed";
pub(super) const ACCESS_OFF: &str =
    "Agent access is off. Turn it on for this machine in Settings > Machines on the paired machine.";

/// A paired machine that sent a forwarded request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewMachine {
    pub(crate) id: String,
    pub(crate) name: String,
}

/// A forwarded request that the pairing gate treats as the local owner's.
#[derive(Clone)]
pub(crate) struct Forwarded(String);

impl Forwarded {
    pub(crate) fn token_id(&self) -> &str {
        &self.0
    }

    /// Returns the paired machine identity when this forwarded request came
    /// from a live, unrevoked owner-code pairing with both agent access and
    /// owner settings scope.
    pub(crate) fn owner_machine(&self, db: &Connection, now: i64) -> Result<Option<ReviewMachine>> {
        let row = one(
            db,
            "SELECT m.environment_id, m.name
             FROM paired_machines m
             JOIN mcp_server_tokens t ON m.local_token_id = t.id
             WHERE m.state = 'paired'
               AND t.id = ?1
               AND t.kind = 'peer'
               AND t.revoked IS NULL
               AND (t.expires IS NULL OR t.expires > ?2)
               AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value = ?3)
               AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value = ?4)",
            params![self.0, now, AGENT_ACCESS_SCOPE, super::owner::SETTINGS],
        )?;
        Ok(row.map(|r| ReviewMachine {
            id: text(&r, "environment_id").to_owned(),
            name: text(&r, "name").to_owned(),
        }))
    }

    /// Returns the paired machine identity for any live forwarded peer token
    /// (including shared pairings without an owner code).
    pub(crate) fn peer_machine(&self, db: &Connection) -> Result<Option<ReviewMachine>> {
        let row = one(
            db,
            "SELECT environment_id, name FROM paired_machines
             WHERE local_token_id = ? AND state = 'paired'",
            [&self.0],
        )?;
        Ok(row.map(|r| ReviewMachine {
            id: text(&r, "environment_id").to_owned(),
            name: text(&r, "name").to_owned(),
        }))
    }

    /// Whether this Minarbot still has the owner pairing it opened a view
    /// through. What it lets the other machine do here plays no part.
    pub(crate) fn opened(&self, db: &Connection) -> Result<bool> {
        Ok(super::owner::paired(db, &self.0)? && self.peer_machine(db)?.is_some())
    }

    /// A stream can outlive the grant that opened it. Check again under the
    /// same database lock used to read each batch of conversation updates.
    pub(crate) fn active(&self, db: &Connection, now: i64) -> Result<bool> {
        Ok(one(
            db,
            "SELECT 1 FROM paired_machines m JOIN mcp_server_tokens t ON m.local_token_id=t.id
             WHERE m.state='paired' AND t.id=?1 AND t.kind='peer' AND t.revoked IS NULL
             AND (t.expires IS NULL OR t.expires>?2)
             AND EXISTS(SELECT 1 FROM json_each(t.scopes) WHERE value=?3)",
            params![self.0, now, AGENT_ACCESS_SCOPE],
        )?
        .is_some())
    }
}

/// Whether a request may be forwarded: the agents, projects, rooms, swarms,
/// conversations, files and approvals, and what their forms read. Settings,
/// Vault, machines, invitations, updates and Computer stay with the machine's
/// own owner.
pub(crate) fn forwardable(method: &Method, path: &str) -> bool {
    if path.contains("..") || path.contains("//") || path.contains(['%', '\\']) {
        return false;
    }
    let read = matches!(*method, Method::GET | Method::HEAD);
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["api", "agents"] => true,
        ["api", "agents", "board"] => read,
        ["api", "agents", id, rest @ ..] if !id.is_empty() => match rest {
            [] => read,
            ["folder"] => read,
            ["folder", "reset"] => *method == Method::POST,
            ["turns"
            | "threads"
            | "goal"
            | "loop"
            | "dispatch"
            | "compaction"
            | "queue"
            | "files"
            | "sites"
            | "skills"
            | "skill-packs"
            | "workspace"
            | "git"
            | "panel"
            | "memory"
            | "history"
            | "edit"
            | "visibility"
            | "avatar"
            | "template"
            | "runtimes"
            | "scripts"
            | "routines"
            | "workflows"
            | "connected-apps"
            | "connected-app-policies"
            | "mcp"
            | "swarms"
            | "html-replies"
            | "mcp-apps", ..] => true,
            _ => false,
        },
        ["api", "project-folders"] => read,
        ["api", "projects"] => true,
        ["api", "projects", id, rest @ ..] if !id.is_empty() => match rest {
            [] => read,
            ["invitations", ..] => false,
            ["edit"
            | "archive"
            | "restore"
            | "delete"
            | "thread"
            | "sections"
            | "agents"
            | "members"
            | "environment"
            | "git"
            | "routines"
            | "workflows"
            | "workflow-runs"
            | "workflow-notifications"
            | "connected-apps"
            | "capability-scopes"
            | "mcp", ..] => true,
            _ => false,
        },
        ["api", "channels"] => true,
        ["api", "channels", id, rest @ ..] if !id.is_empty() => match rest {
            [] => read,
            ["turns" | "edit" | "read" | "discussions" | "goal" | "loop" | "dispatch"
            | "compaction" | "queue" | "files" | "sites" | "workspace" | "git" | "panel"
            | "memory" | "history" | "routines" | "swarms" | "html-replies" | "mcp-apps", ..] => {
                true
            }
            _ => false,
        },
        ["api", "swarms"] => read,
        ["api", "swarms", id, ..] => !id.is_empty(),
        ["api", "threads", id, ..] | ["api", "turns", id, ..] | ["api", "turn-waits", id, ..] => {
            !id.is_empty()
        }
        ["api", "provider-instances"]
        | ["api", "provider-instances", _, "models"]
        | ["api", "environment"]
        | ["api", "routines"] => read,
        _ => false,
    }
}

/// Whether the token issued to a paired machine carries agent access.
pub(super) fn granted(db: &Connection, token_id: &str) -> Result<bool> {
    Ok(one(
        db,
        "SELECT scopes FROM mcp_server_tokens WHERE id=?",
        [token_id],
    )?
    .is_some_and(|row| {
        serde_json::from_str::<Vec<String>>(text(&row, "scopes"))
            .is_ok_and(|scopes| scopes.iter().any(|s| s == AGENT_ACCESS_SCOPE))
    }))
}

/// Whether the paired machine lets this machine use its agents, as its last
/// roster said.
pub(super) fn offered(db: &Connection, token_id: &str) -> Result<bool> {
    Ok(one(
        db,
        "SELECT allowed FROM computer_peer_access WHERE token_id=?",
        [token_id],
    )?
    .is_some_and(|row| row["allowed"] == 1))
}

/// `POST /api/machines/agent-access`: grants or revokes agent access for a
/// paired machine.
pub(super) fn set_agent_access(s: &AppState, v: &Value) -> Result<Value> {
    fields(v, &["id", "environmentId", "allowed"])?;
    let id = request_id(&v["id"])?;
    let machine = request_id(&v["environmentId"])?;
    let allowed = v["allowed"]
        .as_bool()
        .ok_or_else(|| error(400, "Agent access setting is invalid."))?;
    let fingerprint = hash(&json!({"agentAccess":machine,"allowed":allowed}));
    let changed = tx(s, |db| {
        let token = one(
            db,
            "SELECT t.id,t.scopes FROM paired_machines m
            JOIN mcp_server_tokens t ON t.id=m.local_token_id
            WHERE m.environment_id=? AND m.state='paired' AND t.kind='peer' AND t.revoked IS NULL",
            [&machine],
        )?
        .ok_or_else(|| error(409, "Pair this machine again before enabling agent access."))?;
        if let Some(old) = one(db, "SELECT request FROM machine_commands WHERE id=?", [&id])? {
            if old["request"] != fingerprint {
                return Err(error(409, "Request ID was already used."));
            }
            return Ok(false);
        }
        let mut scopes: Vec<String> =
            serde_json::from_str(text(&token, "scopes")).map_err(|_| Failure::storage())?;
        let changed = scopes.iter().any(|scope| scope == AGENT_ACCESS_SCOPE) != allowed;
        scopes.retain(|scope| scope != AGENT_ACCESS_SCOPE);
        if allowed {
            scopes.push(AGENT_ACCESS_SCOPE.into());
        }
        scopes.sort();
        db.execute(
            "UPDATE mcp_server_tokens SET scopes=? WHERE id=?",
            params![json!(scopes).to_string(), text(&token, "id")],
        )?;
        db.execute(
            "INSERT INTO machine_commands VALUES(?,?,?,NULL)",
            params![id, fingerprint, machine],
        )?;
        Ok(changed)
    })?;
    let peer = row(s, &machine)?;
    let result = visible(s, &peer)?;
    if changed {
        s.events.machines_changed();
        let state = s.clone();
        crate::supervisor::spawn("machine access", async move {
            // Older or offline peers still refresh at their next health check.
            let _ = notify_change(&state, &peer).await;
        });
    }
    Ok(result)
}

pub(super) async fn notify_change(s: &AppState, peer: &Value) -> Result<()> {
    let origin = text(peer, "origin");
    let machine = text(peer, "environment_id");
    let route = connection(s, origin, machine, &peer_client()?, RemoteRequest::Probe).await?;
    let token = crypt(s, text(peer, "token"), origin, false)?;
    route
        .request(
            s,
            super::PEER_AGENTS,
            Some(&token),
            None,
            RemoteRequest::AccessChanged,
        )
        .await?;
    Ok(())
}

/// The machine id and the `/api/...` path of a forwarding request
/// (`/api/machines/{id}/forward/{path}`).
pub(in crate::computer) fn forward_target(path: &str) -> Option<(&str, String)> {
    let rest = path.strip_prefix("/api/machines/")?;
    let (machine, rest) = rest.split_once("/forward/")?;
    Some((machine, format!("/api/{rest}")))
}

/// Whether a request changes the agent list a paired machine reports.
pub(crate) fn roster_change(method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    *method == Method::POST
        && matches!(
            parts.as_slice(),
            ["api", "agents"]
                | [
                    "api",
                    "agents",
                    _,
                    "visibility" | "delete" | "edit" | "avatar"
                ]
        )
}

/// Recently checked routes to paired machines, so each forwarded request does
/// not repeat the identity check.
type Routes = Mutex<HashMap<String, (Route, Instant)>>;

#[derive(Clone)]
struct Route {
    base: String,
    client: reqwest::Client,
    reach: Reach,
}

fn routes() -> &'static Routes {
    static ROUTES: OnceLock<Routes> = OnceLock::new();
    ROUTES.get_or_init(Default::default)
}
const ROUTE_TTL: Duration = Duration::from_secs(60);

const REQUEST_HEADERS: [HeaderName; 6] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::ACCEPT,
    header::RANGE,
    HeaderName::from_static("last-event-id"),
    HeaderName::from_static("x-file-name"),
];
const RESPONSE_HEADERS: [HeaderName; 9] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_DISPOSITION,
    header::CONTENT_ENCODING,
    header::CONTENT_RANGE,
    header::CACHE_CONTROL,
    header::ETAG,
    header::LAST_MODIFIED,
    header::CONTENT_SECURITY_POLICY,
];

/// Forwards the local owner's agent request to a paired machine and streams
/// its response back.
pub(in crate::computer) async fn forward(
    s: &AppState,
    request: Request,
    machine: &str,
    path: &str,
) -> Result<Response> {
    let method = request.method().clone();
    if request.headers().contains_key(header::AUTHORIZATION) {
        return Err(error(
            403,
            "Agent access requires the local owner in Minarbot.",
        ));
    }
    // The paired machine checks each body; changes and sockets must come from
    // this Minarbot's own pages.
    if (!matches!(method, Method::GET | Method::HEAD) || super::sockets::requested(&request))
        && !crate::allowed(s, crate::text_header(request.headers(), "origin"))
    {
        return Err(error(403, "Request must originate from Minarbot."));
    }
    let settings = !forwardable(&method, path);
    if settings && !super::owner::settings(&method, path) {
        return Err(error(404, "Route not found."));
    }
    let machine = request_id(&json!(machine))?;
    let paired = row(s, &machine)?;
    if settings
        && !with_db(s, |db| {
            super::owner::paired(db, text(&paired, "local_token_id"))
        })?
    {
        return Err(error(404, "Route not found."));
    }
    if paired["state"] != "paired" {
        return Err(error(409, "Pair this machine again to use its agents."));
    }
    if !with_db(s, |db| offered(db, text(&paired, "local_token_id")))? {
        return Err(Failure::new(403, "agent_access_off", ACCESS_OFF));
    }
    let origin = text(&paired, "origin");
    let token = crypt(s, text(&paired, "token"), origin, false)?;
    let cached = routes()
        .lock()
        .get(&machine)
        .cloned()
        .filter(|(_, checked)| checked.elapsed() < ROUTE_TTL);
    let Route {
        base,
        client,
        reach,
    } = match cached {
        Some((route, _)) => route,
        None => {
            let route = connection(
                s,
                origin,
                &machine,
                &peer_client()?,
                RemoteRequest::Standard,
            )
            .await
            .map_err(|_| error(503, "Paired machine is offline."))?;
            let route = Route {
                base: route.origin,
                client: route.client,
                reach: route.reach,
            };
            routes()
                .lock()
                .insert(machine.clone(), (route.clone(), Instant::now()));
            route
        }
    };
    let query = request
        .uri()
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    if super::sockets::requested(&request) {
        let target = super::sockets::Target {
            client: reach.socket_client()?,
            url: format!("{base}{path}{query}"),
            token,
            grant: Forwarded(text(&paired, "local_token_id").to_owned()),
        };
        let relayed = super::sockets::relay(s, request, target).await?;
        return relayed.ok_or_else(|| {
            routes().lock().remove(&machine);
            error(503, "Paired machine is offline.")
        });
    }
    let method_name = method.clone();
    let mut outbound = client
        .request(method, format!("{base}{path}{query}"))
        .bearer_auth(&token)
        .header(FORWARD_HEADER, "1");
    for name in REQUEST_HEADERS {
        if let Some(value) = request.headers().get(&name) {
            outbound = outbound.header(name, value.clone());
        }
    }
    // Live streams stay open; other requests, uploads included, get a bound.
    if !path.ends_with("/stream") {
        let secs = if path == "/api/provider-instances/cli-updates/apply" {
            1200
        } else {
            600
        };
        outbound = outbound.timeout(Duration::from_secs(secs));
    }
    let body = reqwest::Body::wrap_stream(request.into_body().into_data_stream());
    let response = outbound.body(body).send().await.map_err(|_| {
        {
            let mut routes = routes().lock();
            routes.remove(&machine);
        }
        error(503, "Paired machine is offline.")
    })?;
    // Agent changes show in the sidebar's roster at once, not at the next
    // health check.
    if response.status().is_success()
        && path != "/api/secret-requests/respond"
        && !path.contains("/computer/")
        && (roster_change(&method_name, path) || settings && method_name == Method::POST)
    {
        let _ = super::health::check_machine(s, &paired, &client, RemoteRequest::Standard).await;
        s.events.machines_changed();
    }
    let mut builder = Response::builder().status(response.status().as_u16());
    for name in RESPONSE_HEADERS {
        if let Some(value) = response.headers().get(&name) {
            builder = builder.header(name, value.clone());
        }
    }
    builder
        .body(Body::from_stream(response.bytes_stream()))
        .map_err(|_| Failure::storage())
}

/// Admits a request a paired machine forwarded for agent access, so the rest
/// of the router handles it as the local owner's. Other requests pass.
pub(crate) async fn gate(
    s: &AppState,
    mut request: Request,
) -> std::result::Result<Request, Response> {
    if !request.headers().contains_key(FORWARD_HEADER) {
        return Ok(request);
    }
    match admit(s, &mut request).await {
        Ok(()) => Ok(request),
        Err(failure) => Err(crate::json_response(
            failure.status,
            json!({"error": failure.message, "code": failure.code}),
        )),
    }
}

async fn admit(s: &AppState, request: &mut Request) -> Result<()> {
    let headers = request.headers();
    if s.auth.is_some()
        || headers.contains_key(header::ORIGIN)
        || headers.contains_key(header::COOKIE)
    {
        return Err(error(403, "Agent access is unavailable."));
    }
    let auth = authorize(s, crate::text_header(headers, "authorization")).await?;
    let paired = with_db(s, |db| {
        one(
            db,
            "SELECT 1 FROM paired_machines WHERE local_token_id=? AND state='paired'",
            [text(&auth, "id")],
        )
    })?
    .is_some();
    let scoped = auth["scopes"]
        .as_array()
        .is_some_and(|scopes| scopes.contains(&json!(AGENT_ACCESS_SCOPE)));
    if !paired || !scoped {
        return Err(Failure::new(403, "agent_access_off", ACCESS_OFF));
    }
    let settings = super::owner::settings(request.method(), request.uri().path())
        && auth["scopes"]
            .as_array()
            .is_some_and(|scopes| scopes.contains(&json!(super::owner::SETTINGS)));
    if !forwardable(request.method(), request.uri().path()) && !settings {
        return Err(error(404, "Route not found."));
    }
    let host = s
        .origin
        .split_once("://")
        .map_or(s.origin.as_str(), |(_, host)| host);
    let headers = request.headers_mut();
    let forwarded: Vec<HeaderName> = headers
        .keys()
        .filter(|name| {
            let name = name.as_str();
            name == "forwarded"
                || name.starts_with("x-forwarded-")
                || name.starts_with("tailscale-user-")
        })
        .cloned()
        .collect();
    for name in forwarded {
        headers.remove(name);
    }
    headers.remove(header::AUTHORIZATION);
    headers.remove(FORWARD_HEADER);
    let value = |text: &str| HeaderValue::from_str(text).map_err(|_| Failure::storage());
    headers.insert(header::HOST, value(host)?);
    headers.insert(header::ORIGIN, value(&s.origin)?);
    headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    request
        .extensions_mut()
        .insert(Forwarded(text(&auth, "id").to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_agent_routes_are_forwarded() {
        let get = Method::GET;
        let post = Method::POST;
        for path in [
            "/api/agents",
            "/api/agents/a1/turns",
            "/api/agents/a1/turns/stream",
            "/api/agents/a1/files/f1",
            "/api/agents/a1/swarms",
            "/api/agents/a1/html-replies/r1",
            "/api/agents/a1/mcp-apps/app1/call",
            "/api/threads/t1/harness-approvals/h1",
            "/api/turns/u1/inspect",
            "/api/turn-waits/w1",
            "/api/projects",
            "/api/projects/p1/edit",
            "/api/projects/p1/archive",
            "/api/projects/p1/restore",
            "/api/projects/p1/delete",
            "/api/projects/p1/thread",
            "/api/projects/p1/sections",
            "/api/projects/p1/sections/s1/edit",
            "/api/projects/p1/agents/a1",
            "/api/projects/p1/members/m1",
            "/api/projects/p1/environment/settings",
            "/api/projects/p1/git/diff",
            "/api/projects/p1/routines/r1/run",
            "/api/projects/p1/workflows/w1/run",
            "/api/projects/p1/workflow-runs/wr1",
            "/api/projects/p1/workflow-notifications",
            "/api/projects/p1/connected-apps",
            "/api/projects/p1/capability-scopes",
            "/api/projects/p1/mcp/m1",
            "/api/channels",
            "/api/channels/c1/turns",
            "/api/channels/c1/turns/stream",
            "/api/channels/c1/turns/t1/cancel",
            "/api/channels/c1/edit",
            "/api/channels/c1/read",
            "/api/channels/c1/discussions/r1/stop",
            "/api/channels/c1/goal/stop",
            "/api/channels/c1/loop",
            "/api/channels/c1/dispatch",
            "/api/channels/c1/compaction",
            "/api/channels/c1/queue",
            "/api/channels/c1/files/f1",
            "/api/channels/c1/panel/workspace/file",
            "/api/channels/c1/memory/knowledge",
            "/api/channels/c1/history/search",
            "/api/channels/c1/swarms",
            "/api/channels/c1/html-replies/r1",
            "/api/channels/c1/mcp-apps/app1",
            "/api/swarms/sw1/workers/w1/stop",
        ] {
            assert!(forwardable(&post, path), "{path}");
        }
        for path in [
            "/api/agents/board",
            "/api/project-folders",
            "/api/projects",
            "/api/projects/p1",
            "/api/channels",
            "/api/channels/c1",
            "/api/channels/c1/panel",
            "/api/channels/c1/swarms",
            "/api/swarms",
            "/api/swarms/sw1",
            "/api/provider-instances/p1/models",
            "/api/environment",
            "/api/routines",
            "/api/agents/a1/goal",
            "/api/agents/a1/loop",
            "/api/agents/a1/folder",
        ] {
            assert!(forwardable(&get, path), "{path}");
        }
        assert!(forwardable(&post, "/api/agents/a1/goal/stop"));
        assert!(forwardable(&post, "/api/agents/a1/folder/reset"));
        for (method, path) in [
            (&post, "/api/agents/board"),
            (&post, "/api/project-folders"),
            (&post, "/api/projects/p1"),
            (&get, "/api/projects/p1/invitations"),
            (&post, "/api/projects/p1/invitations"),
            (&get, "/api/invitations/i1/accept"),
            (&post, "/api/channels/c1"),
            (&get, "/api/channels/c1/unknown"),
            (&post, "/api/swarms"),
            (&get, "/api/swarms/"),
            (&post, "/api/routines"),
            (&post, "/api/provider-instances"),
            (&get, "/api/provider-instances/cli-updates"),
            (&post, "/api/provider-instances/cli-updates/apply"),
            (&post, "/api/environment"),
            (&post, "/api/agents/a1/delete"),
            (&get, "/api/agents/a1/computer"),
            (&get, "/api/agents/a1/computer/vnc"),
            (&post, "/api/agents/a1/folder"),
            (&get, "/api/agents/a1/email"),
            (&get, "/api/agents/a1/unknown"),
            (&get, "/api/vault"),
            (&get, "/api/machines"),
            (&get, "/api/settings/decisions"),
            (&get, "/api/updates"),
            (&get, "/api/agents/../vault"),
            (&get, "/api/agents/a1/%2e%2e/x"),
            (&get, "/api/agents//x"),
            (&get, "/api/threads/"),
        ] {
            assert!(!forwardable(method, path), "{path}");
        }
    }

    #[test]
    fn forwarding_paths_name_the_machine_and_the_agent_route() {
        assert_eq!(
            forward_target("/api/machines/m1/forward/agents/a1/turns"),
            Some(("m1", "/api/agents/a1/turns".to_owned()))
        );
        assert_eq!(forward_target("/api/machines/m1/agents"), None);
    }

    #[test]
    fn request_header_allowlist_forwards_attachment_headers_only() {
        assert!(REQUEST_HEADERS.contains(&HeaderName::from_static("x-file-name")));
        assert!(REQUEST_HEADERS.contains(&header::CONTENT_LENGTH));
        for blocked in [
            header::AUTHORIZATION,
            header::ORIGIN,
            header::COOKIE,
            header::HOST,
        ] {
            assert!(!REQUEST_HEADERS.contains(&blocked), "{blocked}");
        }
    }
}
