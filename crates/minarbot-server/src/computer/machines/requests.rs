//! Requests to paired machines: route selection, the peer HTTP client and remote tool calls.

use super::{
    credentials::{bridge, crypt},
    descriptor, no_secrets, row,
    ssh_routes::{ssh_client, ssh_route},
    version, with_db, AGENT_SETUP_PERMISSION, PEER_AGENTS, PEER_AGENT_CREATE, PEER_AGENT_MODELS,
    PEER_PROBE_HEADER, UPDATE_APPLY,
};
use crate::computer::{error, ssh, Result};
use crate::files::text;
use crate::updates::PeerError;
use crate::web::Failure;
use crate::AppState;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rusqlite::params;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// What the owner can do about a refusal from another machine. Only these
/// known answers are shown, never text the other machine chose.
fn refusal(value: &Value) -> Option<(u16, &'static str)> {
    if value["code"] == "device_pairing_required" {
        return Some((502, "The other machine asks machines for browser sign-in. Update Minarbot there, then try again."));
    }
    Some(match value["error"].as_str()? {
        "Pairing request is invalid or expired." => (400, "The other machine refused the pairing code. Check the code on the other machine. If it expired or was already used, show a new one."),
        "Too many pairing attempts. Try again in two minutes." => (429, "The other machine received too many pairing attempts. Try again in two minutes."),
        "Update is being verified. Retry after restart." => (503, "The other machine is finishing an update. Try again in a minute."),
        _ => return None,
    })
}
fn rejection(status: u16, update: bool, value: Option<&Value>) -> Failure {
    if update {
        if let Some(failure) = value.and_then(|v| {
            PeerError::from_code(text(v, "code"))
                .or_else(|| crate::updates::github_remote_error(text(v, "code"), text(v, "error")))
        }) {
            return failure;
        }
        if [401, 403].contains(&status) {
            return PeerError::PermissionRevoked.failure();
        }
        if status >= 500 && value.is_none_or(|v| v["code"] != "storage_failed") {
            return PeerError::Unconfirmed.failure();
        }
    }
    let message = if update {
        let reason =
            value.and_then(|v| v["error"].as_str()).filter(|v| {
                matches!(*v,
            "Another update is already running."
            | "Release version is not an update."
            | "Insufficient disk space for update snapshot and trial."
            | "Request ID was already used for another release."
            | "Receiving server restarted during the update."
            | "Receiving machine is not running under the Minarbot launcher."
            | "Peer release download failed integrity, permission, time or size checks."
            | "Machine updates require permission from both owners in Settings > Machines.")
            });
        format!(
            "Remote machine rejected the update (HTTP {status}).{}",
            reason.map(|r| format!(" {r}")).unwrap_or_default()
        )
    } else if let Some((status, reason)) = value.and_then(refusal) {
        return error(status, reason);
    } else {
        "Remote machine rejected the request.".to_owned()
    };
    error(
        if [401, 403].contains(&status) {
            401
        } else {
            502
        },
        message,
    )
}
pub(super) async fn remote(
    s: &AppState,
    origin: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<Value> {
    remote_request(s, origin, path, token, body, None).await
}

async fn remote_request(
    s: &AppState,
    origin: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
    peer_update_timeout: Option<Duration>,
) -> Result<Value> {
    let client = peer_client()?;
    let mode = peer_update_timeout.map_or(RemoteRequest::Standard, RemoteRequest::Update);
    remote_with_client(s, origin, path, token, body, mode, &client).await
}

fn peer_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
}

pub(super) fn peer_client() -> Result<reqwest::Client> {
    peer_builder().build().map_err(|_| Failure::storage())
}

/// How a working route reaches the machine.
#[derive(Clone)]
pub(super) enum Reach {
    Address,
    Lan(String, std::net::SocketAddr),
    Ssh(std::path::PathBuf),
}

impl Reach {
    /// A client for WebSockets, which start from HTTP/1.1 only.
    pub(super) fn socket_client(&self) -> Result<reqwest::Client> {
        let builder = match self {
            Self::Address => peer_builder(),
            Self::Lan(host, address) => peer_builder().resolve(host, *address),
            Self::Ssh(socket) => peer_builder().unix_socket(socket.clone()),
        };
        builder
            .http1_only()
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|_| Failure::storage())
    }
}

pub(super) struct PeerRoute {
    pub(super) client: reqwest::Client,
    pub(super) reach: Reach,
    pub(super) origin: String,
    pub(super) peer: Value,
}

impl PeerRoute {
    pub(super) async fn request(
        &self,
        s: &AppState,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
        mode: RemoteRequest,
    ) -> Result<Value> {
        remote_with_client(s, &self.origin, path, token, body, mode, &self.client).await
    }
}

pub(super) async fn connection(
    s: &AppState,
    origin: &str,
    machine: &str,
    client: &reqwest::Client,
    mode: RemoteRequest,
) -> Result<PeerRoute> {
    let Some(route) = ssh_route(s, machine)? else {
        let peer = descriptor(
            &remote_with_client(s, origin, "/api/environment", None, None, mode, client).await?,
        )?;
        if peer["id"] != machine || peer["origin"] != origin {
            return Err(error(401, "Remote machine identity changed."));
        }
        return Ok(PeerRoute {
            client: client.clone(),
            reach: Reach::Address,
            origin: origin.into(),
            peer,
        });
    };
    // The return route also keeps older peers working when we switch to HTTPS.
    let socket = ssh::socket(s, &route).await;
    let advertised = url::Url::parse(&route.advertised).map_err(|_| Failure::storage())?;
    let mut candidates = Vec::new();
    let lan_origin = if advertised.scheme() == "https" {
        Some(advertised.clone())
    } else {
        route
            .tailscale
            .as_deref()
            .and_then(|origin| url::Url::parse(origin).ok())
    };
    if let Some(lan_origin) = lan_origin {
        if let (Some(host), Some(port)) =
            (lan_origin.host_str(), lan_origin.port_or_known_default())
        {
            for ip in route.lan.iter().take(2) {
                let address = std::net::SocketAddr::new(*ip, port);
                let lan = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .resolve(host, address)
                    .build()
                    .map_err(|_| Failure::storage())?;
                candidates.push((
                    "LAN",
                    lan_origin.origin().ascii_serialization(),
                    lan,
                    Reach::Lan(host.to_owned(), address),
                ));
            }
        }
    }
    if let Some(origin) = route.tailscale.as_ref() {
        candidates.push(("Tailscale", origin.clone(), client.clone(), Reach::Address));
    }
    if advertised.scheme() == "https"
        && route.tailscale.as_deref() != Some(route.advertised.as_str())
    {
        let kind = if advertised
            .host_str()
            .is_some_and(|host| host.ends_with(".ts.net"))
        {
            "Tailscale"
        } else {
            "HTTPS"
        };
        candidates.push((
            kind,
            route.advertised.clone(),
            client.clone(),
            Reach::Address,
        ));
    }
    if let Ok(socket) = socket {
        candidates.push((
            "SSH",
            format!("http://127.0.0.1:{}", route.port),
            ssh_client(socket.clone())?,
            Reach::Ssh(socket),
        ));
    }
    let token = row(s, machine)
        .ok()
        .map(|r| crypt(s, text(&r, "token"), origin, false))
        .transpose()?;
    let token = token.as_deref();
    for (kind, origin, client, reach) in candidates {
        if kind != "SSH" && token.is_none() {
            continue;
        }
        let response = remote_with_client(
            s,
            &origin,
            "/api/environment",
            None,
            None,
            RemoteRequest::RouteProbe,
            &client,
        )
        .await;
        let Ok(peer) = response.and_then(|value| descriptor(&value)) else {
            continue;
        };
        if peer["id"] != machine {
            if kind == "SSH" {
                return Err(error(401, "Remote machine identity changed."));
            }
            continue;
        }
        if kind != "SSH"
            && remote_with_client(
                s,
                &origin,
                PEER_AGENTS,
                token,
                None,
                RemoteRequest::RouteProbe,
                &client,
            )
            .await
            .is_err()
        {
            continue;
        }
        let peer_route = PeerRoute {
            client,
            reach,
            origin,
            peer,
        };
        if kind == "SSH" {
            let origin = text(&peer_route.peer, "origin");
            if origin.starts_with("https://") && route.advertised != origin {
                with_db(s, |db| {
                    db.execute("UPDATE ssh_machine_routes SET data=json_set(data,'$.advertised',?) WHERE id=?", params![origin, route.id])?;
                    Ok(())
                })?;
            }
        }
        ssh::select(
            s,
            &route,
            kind,
            (kind != "SSH").then_some(peer_route.origin.as_str()),
        );
        return Ok(peer_route);
    }
    Err(error(502, "No working route to this machine."))
}

#[derive(Clone, Copy)]
pub(super) enum RemoteRequest {
    Standard,
    Probe,
    RouteProbe,
    AccessChanged,
    Update(Duration),
}

pub(super) fn probe_timeout() -> Failure {
    Failure::new(504, "peer_check_timeout", "Peer status check timed out.")
}

async fn remote_with_client(
    s: &AppState,
    origin: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
    mode: RemoteRequest,
    client: &reqwest::Client,
) -> Result<Value> {
    let track_transport = matches!(mode, RemoteRequest::Update(_));
    let probe = matches!(
        mode,
        RemoteRequest::Probe | RemoteRequest::RouteProbe | RemoteRequest::AccessChanged
    );
    let timeout = match mode {
        RemoteRequest::Update(timeout) => timeout,
        RemoteRequest::RouteProbe => Duration::from_secs(2),
        _ if path == PEER_AGENT_MODELS => Duration::from_secs(50),
        _ => Duration::from_secs(10),
    };
    let update = path == UPDATE_APPLY;
    let agent_setup = matches!(path, PEER_AGENT_CREATE | PEER_AGENT_MODELS);
    let unavailable = || {
        if update {
            return PeerError::Unconfirmed.failure();
        }
        if agent_setup {
            return error(503, "Paired machine is offline.");
        }
        error(
            502,
            "Remote machine is unavailable or exceeded its time, size, or JSON limits.",
        )
    };
    let started = Instant::now();
    let interrupted = |phase: &str, failure: Failure| {
        if track_transport && matches!(path, "/api/environment" | UPDATE_APPLY) {
            eprintln!(
                "peer update request path={path} phase={phase} elapsed_ms={} code={}",
                started.elapsed().as_millis(),
                failure.code
            );
        }
        if update {
            PeerError::Unconfirmed.failure()
        } else if path == "/api/environment" && failure.code == PeerError::Timeout.code() {
            Failure::new(
                504,
                "peer_precheck_timeout",
                "Remote machine identity check timed out.",
            )
        } else {
            failure
        }
    };
    let operation = async {
        let mut req = if let Some(body) = body {
            client.post(format!("{origin}{path}")).json(body)
        } else {
            client.get(format!("{origin}{path}"))
        }
        .timeout(timeout);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        if path == PEER_AGENTS {
            req = req
                .header("X-Minarbot-Messaging-Policy", "1")
                .header("X-Minarbot-Provider-Accounts", "1")
                .header(super::access::ROSTER_HEADER, "2");
            if probe {
                req = req.header(PEER_PROBE_HEADER, "1");
            }
            if matches!(mode, RemoteRequest::AccessChanged) {
                req = req.header(super::access::CHANGED_HEADER, "1");
            }
        }
        let mut response = peer_http(s, req).await.map_err(|failure| {
            if track_transport {
                interrupted("headers", failure)
            } else if probe && failure.status == 504 {
                probe_timeout()
            } else {
                unavailable()
            }
        })?;
        let status = response.status();
        if probe && status == reqwest::StatusCode::GATEWAY_TIMEOUT {
            return Err(probe_timeout());
        }
        if agent_setup && matches!(status.as_u16(), 401 | 403) {
            return Err(error(403, AGENT_SETUP_PERMISSION));
        }
        if response.url().origin().ascii_serialization() != origin
            || response.content_length().is_some_and(|n| n > 128 * 1024)
            || !response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("application/json"))
        {
            return Err(if !status.is_success() {
                rejection(status.as_u16(), update, None)
            } else {
                unavailable()
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| {
            if track_transport {
                interrupted("body", PeerError::network(err))
            } else if probe && err.is_timeout() {
                probe_timeout()
            } else {
                Failure::storage()
            }
        })? {
            if bytes.len() + chunk.len() > 128 * 1024 {
                return Err(unavailable());
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&bytes);
        if !status.is_success() {
            if let Some(value) = value.as_ref().ok().filter(|_| agent_setup) {
                no_secrets(value, &[token.unwrap_or_default()])?;
                if let Some(message) = value["error"].as_str().filter(|_| {
                    matches!(status.as_u16(), 400 | 409)
                        || path == PEER_AGENT_MODELS
                            && (status.as_u16() == 404 || status.is_server_error())
                }) {
                    return Err(error(status.as_u16(), message));
                }
            }
            return Err(rejection(status.as_u16(), update, value.as_ref().ok()));
        }
        value.map_err(|_| unavailable())
    };
    tokio::time::timeout(timeout, operation)
        .await
        .map_err(|_| {
            if track_transport {
                interrupted("deadline", PeerError::Timeout.failure())
            } else if probe {
                probe_timeout()
            } else {
                unavailable()
            }
        })?
}

async fn peer_http(s: &AppState, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    if s.config.computer.test_computer_bridge.is_none() {
        return request.send().await.map_err(PeerError::network);
    }
    use reqwest::ResponseBuilderExt;
    let request = request.build().map_err(|_| Failure::storage())?;
    let headers = request
        .headers()
        .iter()
        .map(|(k, v)| {
            Ok((
                k.as_str().to_owned(),
                json!(v.to_str().map_err(|_| Failure::storage())?),
            ))
        })
        .collect::<Result<serde_json::Map<String, Value>>>()?;
    let body = request
        .body()
        .and_then(|b| b.as_bytes())
        .map(|b| String::from_utf8(b.to_vec()))
        .transpose()
        .map_err(|_| Failure::storage())?;
    let result = bridge(s, "peer-http", json!({"url":request.url().as_str(),"method":request.method().as_str(),"headers":headers,"body":body})).await?;
    let mut response = axum::http::Response::builder()
        .status(result["status"].as_u64().ok_or_else(Failure::storage)? as u16)
        .url(request.url().clone());
    for (k, v) in result["headers"].as_object().into_iter().flatten() {
        response = response.header(k, v.as_str().ok_or_else(Failure::storage)?);
    }
    Ok(response
        .body(
            STANDARD
                .decode(text(&result, "body"))
                .map_err(|_| Failure::storage())?,
        )
        .map_err(|_| Failure::storage())?
        .into())
}
pub async fn call_tool(s: &AppState, machine: &str, tool: &str, args: &Value) -> Result<Value> {
    let operation = async {
        let r = row(s, machine).map_err(|_| error(404, "Paired machine is unavailable."))?;
        if r["state"] != "paired" {
            return Err(error(404, "Paired machine is unavailable."));
        }
        let origin = text(&r, "origin");
        let route =
            connection(s, origin, machine, &peer_client()?, RemoteRequest::Standard).await?;
        let token = crypt(s, text(&r, "token"), origin, false)?;
        let return_token = crypt(
            s,
            text(&r, "return_token"),
            &format!("{origin}:return"),
            false,
        )?;
        let client = route.client;
        let origin = &route.origin;
        let mut session = None;
        let mut protocol = "2025-03-26".to_owned();
        let mut result = Value::Null;
        for message in [
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"minarbot-peer","version":version()}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}),
        ] {
            if !row(s, machine)
                .is_ok_and(|current| current["local_token_id"] == r["local_token_id"])
            {
                return Err(error(401, "Pairing was revoked."));
            }
            let mut request = client
                .post(format!("{origin}/mcp"))
                .bearer_auth(&token)
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", &protocol)
                .json(&message);
            if let Some(session) = &session {
                request = request.header("Mcp-Session-Id", session);
            }
            let mut response = peer_http(s, request).await.map_err(|_| {
                error(
                    502,
                    "Remote machine is offline or MCP request exceeded its bounds.",
                )
            })?;
            if !response.status().is_success() {
                return Err(error(
                    if [401, 403].contains(&response.status().as_u16()) {
                        401
                    } else {
                        502
                    },
                    "Remote MCP request was rejected.",
                ));
            }
            if let Some(id) = response
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
            {
                session = Some(id.to_owned());
            }
            if response.url().origin().ascii_serialization() != *origin
                || response.content_length().is_some_and(|n| n > 128 * 1024)
            {
                return Err(error(
                    502,
                    "Remote machine is offline or MCP request exceeded its bounds.",
                ));
            }
            if matches!(response.status().as_u16(), 202 | 204) {
                continue;
            }
            if !response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("application/json"))
            {
                return Err(error(
                    502,
                    "Remote machine is offline or MCP request exceeded its bounds.",
                ));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Failure::storage())? {
                if bytes.len() + chunk.len() > 128 * 1024 {
                    return Err(error(
                        502,
                        "Remote machine is offline or MCP request exceeded its bounds.",
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| error(502, "Remote MCP returned an invalid result."))?;
            no_secrets(&value, &[&token, &return_token])?;
            if message["id"] == 0 {
                protocol = value["result"]["protocolVersion"]
                    .as_str()
                    .unwrap_or("2025-03-26")
                    .to_owned();
            } else if message["id"] == 1 {
                if value["result"]["isError"] == true {
                    let content = value["result"]["content"]
                        .as_array()
                        .and_then(|a| a.iter().find(|v| v["type"] == "text"));
                    let status = content
                        .and_then(|v| serde_json::from_str::<Value>(text(v, "text")).ok())
                        .and_then(|v| v["status"].as_u64())
                        .filter(|s| [400, 401, 403, 404, 409, 429].contains(s))
                        .unwrap_or(502);
                    return Err(error(status as u16, "Remote agent request was rejected."));
                }
                result = value["result"]["structuredContent"].clone();
                if !result.is_object() {
                    return Err(error(502, "Remote MCP returned an invalid result."));
                }
            }
        }
        if let Some(session) = session {
            let _ = client
                .delete(format!("{origin}/mcp"))
                .bearer_auth(&token)
                .header("Mcp-Session-Id", session)
                .send()
                .await;
        }
        Ok(result)
    };
    tokio::time::timeout(Duration::from_secs(10), operation)
        .await
        .map_err(|_| {
            error(
                502,
                "Remote machine is offline or MCP request exceeded its bounds.",
            )
        })?
}
