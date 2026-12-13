//! HTTP routes for machines, pairing and peer requests.

use super::{
    credentials::now,
    environment, field, fields, hash,
    health::health,
    invalid, list,
    pairing::{add, new_code, reciprocal, redeem, route_environment, unpair, unpair_remote},
    peer_agents::{
        create_peer_agent, peer_agent_models, peer_agents, remote_agent_setup, set_agent_setup,
    },
    prior, receipt, request_id, row, tx,
    updates::set_updates,
    visible, with_db, PEER_AGENTS, PEER_AGENT_CREATE, PEER_AGENT_MODELS, PEER_PROBE_HEADER,
};
use crate::computer::{error, ssh, Result};
use crate::files::{rows, text};
use crate::web::Failure;
use crate::AppState;
use rusqlite::params;
use serde_json::{json, Value};

pub async fn handle(
    s: &AppState,
    request: axum::extract::Request,
) -> Result<axum::response::Response> {
    handle_route(s, request, None).await
}

pub(in crate::computer) async fn handle_route(
    s: &AppState,
    request: axum::extract::Request,
    route: Option<&ssh::Route>,
) -> Result<axum::response::Response> {
    use axum::http::Method;
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let requested = s.computer.tailscale.origin().filter(|origin| {
        origin.strip_prefix("https://") == crate::text_header(request.headers(), "host")
    });
    let requested = requested.as_deref();
    let auth = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if request.uri().query().is_some() {
        return Err(error(400, "Machine routes do not accept query parameters."));
    }
    if matches!(
        path.as_str(),
        "/api/machines/discover" | "/api/machines/minarbots"
    ) {
        if method != Method::GET {
            return Err(error(405, "Method not allowed."));
        }
        if route.is_some() || auth.is_some() {
            return Err(error(
                403,
                "Discovery requires the local owner in Minarbot.",
            ));
        }
        crate::files::origin(s, &request)?;
        let found = if path == "/api/machines/discover" {
            super::discover::discover(s).await?
        } else {
            super::installations::installations(s).await?
        };
        return Ok(crate::json_response(200, found));
    }
    if method == Method::GET {
        let value = match path.as_str() {
            "/api/environment" => route_environment(s, route, requested)?,
            "/api/machines" => {
                if s.config
                    .computer
                    .test_computer_bridge
                    .as_ref()
                    .is_some_and(|b| {
                        request
                            .headers()
                            .get("x-minarbot-test-refresh")
                            .and_then(|v| v.to_str().ok())
                            == Some(b.token.as_str())
                    })
                {
                    health(s).await?;
                }
                json!({"machines":list(s)?})
            }
            PEER_AGENTS => {
                peer_agents(
                    s,
                    auth.as_deref(),
                    request
                        .headers()
                        .get("x-minarbot-messaging-policy")
                        .and_then(|v| v.to_str().ok())
                        == Some("1"),
                    crate::text_header(request.headers(), "x-minarbot-provider-accounts")
                        == Some("1"),
                    crate::text_header(request.headers(), PEER_PROBE_HEADER) == Some("1"),
                    crate::text_header(request.headers(), super::access::ROSTER_HEADER)
                        == Some("2"),
                    crate::text_header(request.headers(), super::access::CHANGED_HEADER)
                        == Some("1"),
                )
                .await?
            }
            "/api/mcp-server/peer-tokens" => with_db(s, |db| {
                Ok(
                    json!({"items":rows(db,"SELECT id,name,scopes,created,last_used AS lastUsed,revoked FROM mcp_server_tokens WHERE kind='peer' ORDER BY created DESC,id",[])?.into_iter().map(|mut r|{r["scopes"]=serde_json::from_str(text(&r,"scopes")).unwrap_or(Value::Null);r}).collect::<Vec<_>>()}),
                )
            })?,
            _ => return Err(error(405, "Method not allowed.")),
        };
        return Ok(crate::json_response(200, value));
    }
    if method != Method::POST {
        return Err(error(405, "Method not allowed."));
    }
    let transport = [
        "/api/pairing/redeem",
        "/api/machines/reciprocal",
        "/api/peer/unpair",
        PEER_AGENT_CREATE,
        PEER_AGENT_MODELS,
    ]
    .contains(&path.as_str());
    if path == "/api/pairing/redeem" {
        let now = now(s).await?;
        tx(s, |db| {
            let bucket = now / 60000;
            db.execute(
                "DELETE FROM pairing_rate_limit WHERE bucket<?",
                [bucket - 1],
            )?;
            let count: i64 = db.query_row(
                "SELECT coalesce(sum(attempts),0) FROM pairing_rate_limit",
                [],
                |r| r.get(0),
            )?;
            if count >= 12 {
                return Err(error(
                    429,
                    "Too many pairing attempts. Try again in two minutes.",
                ));
            }
            db.execute("INSERT INTO pairing_rate_limit VALUES(?,1) ON CONFLICT(bucket) DO UPDATE SET attempts=attempts+1",[bucket])?;
            Ok(())
        })?;
    }
    if transport {
        if request.headers().contains_key("origin")
            || request.headers().contains_key("sec-fetch-site")
            || request
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                != Some("application/json")
        {
            return Err(
                if matches!(path.as_str(), PEER_AGENT_CREATE | PEER_AGENT_MODELS) {
                    error(
                        400,
                        "Peer agent setup requires JSON without browser headers.",
                    )
                } else {
                    invalid()
                },
            );
        }
    } else {
        crate::files::mutation(s, &request)?;
        if matches!(
            path.as_str(),
            "/api/machines/agent-setup"
                | "/api/machines/agent-access"
                | "/api/machines/agents"
                | "/api/machines/agent-models"
        ) && auth.is_some()
        {
            return Err(error(
                403,
                "Agent setup requires the local owner in Minarbot.",
            ));
        }
    }
    let limit = if matches!(path.as_str(), PEER_AGENT_CREATE | "/api/machines/agents") {
        192 * 1024
    } else {
        8192
    };
    let value = crate::computer::body(request, limit).await.map_err(|e| {
        if transport && !matches!(path.as_str(), PEER_AGENT_CREATE | PEER_AGENT_MODELS) {
            invalid()
        } else {
            e
        }
    })?;
    let result = match path.as_str() {
        "/api/environment" => {
            fields(&value, &["id", "name"])?;
            let id = request_id(&value["id"])?;
            let name = field(&value["name"], 120)?;
            let fp = hash(&json!({"name":name}));
            if let Some(old) = prior(s, &id, &fp)? {
                serde_json::from_str(text(&old, "result")).map_err(|_| Failure::storage())?
            } else {
                with_db(s, |db| {
                    db.execute(
                        "UPDATE environment_identity SET name=? WHERE singleton=1",
                        [name],
                    )?;
                    Ok(())
                })?;
                let v = environment(s)?;
                receipt(s, &id, &fp, None, &v)?;
                v
            }
        }
        "/api/pairing-codes" => {
            fields(&value, &["id", "sameOwner"])?;
            let id = request_id(&value["id"])?;
            let now = now(s).await?;
            with_db(s, |db| {
                new_code(db, &id, now, value["sameOwner"] == true, |_| Ok(()))
            })?
        }
        "/api/machines" if auth.is_some() && value["sameOwner"] == true => return Err(invalid()),
        "/api/machines" if value.get("environmentId").is_some() => {
            fields(&value, &["id", "code", "environmentId", "sameOwner"])?;
            if value["sameOwner"] != true {
                return Err(invalid());
            }
            let id = request_id(&value["id"])?;
            let peer = request_id(&value["environmentId"])?;
            let code = super::checked_code(&value["code"], true)?;
            super::owner::upgrade(s, &id, &peer, &code).await?
        }
        "/api/machines" => add(s, &value).await?,
        "/api/pairing/redeem" if value.get("upgrade").is_some() => {
            super::owner::accept(s, &value, auth.as_deref()).await?
        }
        "/api/pairing/redeem" => redeem(s, &value, route, requested).await?,
        "/api/machines/reciprocal" => reciprocal(s, &value, auth.as_deref(), route).await?,
        "/api/machines/remove" => unpair(s, &value).await?,
        "/api/peer/unpair" => unpair_remote(s, &value, auth.as_deref()).await?,
        PEER_AGENT_CREATE => {
            let (status, agent) = create_peer_agent(s, &value, auth.as_deref()).await?;
            return Ok(crate::json_response(status, agent));
        }
        PEER_AGENT_MODELS => peer_agent_models(s, &value, auth.as_deref()).await?,
        "/api/machines/agents" => remote_agent_setup(s, &value, PEER_AGENT_CREATE).await?,
        "/api/machines/agent-models" => remote_agent_setup(s, &value, PEER_AGENT_MODELS).await?,
        "/api/machines/agent-setup" => set_agent_setup(s, &value)?,
        "/api/machines/agent-access" => super::access::set_agent_access(s, &value)?,
        "/api/machines/updates" => set_updates(s, &value)?,
        "/api/machines/agent-messaging" => {
            fields(&value, &["id", "environmentId", "allowed"])?;
            let id = request_id(&value["id"])?;
            let machine = request_id(&value["environmentId"])?;
            let allowed = value["allowed"]
                .as_bool()
                .ok_or_else(|| error(400, "Agent messaging setting is invalid."))?;
            let fp = hash(&json!({"machine":machine,"allowed":allowed}));
            if let Some(old) = prior(s, &id, &fp)? {
                serde_json::from_str(text(&old, "result")).map_err(|_| Failure::storage())?
            } else {
                let r = row(s, &machine)?;
                with_db(s, |db| {
                    db.execute(
                        "UPDATE paired_machines SET allow_agent_messaging=? WHERE environment_id=?",
                        params![allowed as i64, machine],
                    )?;
                    if !allowed {
                        db.execute("UPDATE turns SET status='cancelled',paused=0,revision=revision+1,error='Peer agent messaging was disabled by the host owner.' WHERE id IN(SELECT turn FROM mcp_server_messages WHERE caller=?) AND status NOT IN('done','cancelled')",[text(&r,"local_token_id")])?;
                    }
                    Ok(())
                })?;
                let v = visible(s, &row(s, &machine)?)?;
                receipt(s, &id, &fp, Some(&machine), &v)?;
                v
            }
        }
        _ => return Err(error(404, "Route not found.")),
    };
    Ok(crate::json_response(200, result))
}
