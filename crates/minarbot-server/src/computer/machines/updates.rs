//! Update permission and updates sent to a paired machine.

use super::{
    credentials::{authorize, crypt},
    fields, hash,
    health::check_machine,
    no_secrets, prior, receipt, request_id,
    requests::{connection, peer_client, PeerRoute, RemoteRequest},
    row, tx, visible, with_db, UPDATE_APPLY, UPDATE_STATUS, UPDATE_TIMEOUT,
};
use crate::computer::{error, Result};
use crate::files::{one, text};
use crate::updates::PeerError;
use crate::web::Failure;
use crate::AppState;
use rusqlite::params;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const RELEASE_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
fn update_deadline(bytes: u64) -> Duration {
    // Allow for packaging/verification, reconnects and a shared link below 30 KB/s.
    UPDATE_TIMEOUT + Duration::from_secs(bytes.div_ceil(8 * 1024))
}

pub fn set_updates(s: &AppState, v: &Value) -> Result<Value> {
    fields(v, &["id", "environmentId", "allowed"])?;
    let id = request_id(&v["id"])?;
    let machine = request_id(&v["environmentId"])?;
    let allowed = v["allowed"]
        .as_bool()
        .ok_or_else(|| error(400, "Update setting is invalid."))?;
    let fingerprint = hash(&json!({"updatePolicy":machine,"allowed":allowed}));
    if let Some(old) = prior(s, &id, &fingerprint)? {
        return serde_json::from_str(text(&old, "result")).map_err(|_| Failure::storage());
    }
    let r = row(s, &machine)?;
    if r["state"] != "paired" {
        return Err(error(404, "Paired machine not found."));
    }
    tx(s, |db| {
        let token = one(
            db,
            "SELECT scopes FROM mcp_server_tokens WHERE id=? AND kind='peer' AND revoked IS NULL",
            [text(&r, "local_token_id")],
        )?
        .ok_or_else(|| error(409, "Pair this machine again before enabling updates."))?;
        let mut scopes: Vec<String> =
            serde_json::from_str(text(&token, "scopes")).map_err(|_| Failure::storage())?;
        scopes.retain(|v| v != "machine:update");
        if allowed {
            scopes.push("machine:update".into());
        }
        scopes.sort();
        db.execute(
            "UPDATE mcp_server_tokens SET scopes=? WHERE id=?",
            params![json!(scopes).to_string(), text(&r, "local_token_id")],
        )?;
        db.execute("INSERT INTO machine_update_policy VALUES(?,?) ON CONFLICT(environment_id) DO UPDATE SET allowed=excluded.allowed",params![machine,allowed as i64])?;
        Ok(())
    })?;
    if !allowed {
        crate::updates::updates_revoked(&machine);
    }
    let value = visible(s, &r)?;
    receipt(s, &id, &fingerprint, Some(&machine), &value)?;
    Ok(value)
}
pub async fn authorize_update(s: &AppState, header: Option<&str>) -> Result<String> {
    let auth = authorize(s, header).await?;
    let r = with_db(s, |db| {
        one(
            db,
            "SELECT * FROM paired_machines WHERE local_token_id=? AND state='paired'",
            [text(&auth, "id")],
        )
    })?;
    if let Some(r) = r {
        if auth["scopes"]
            .as_array()
            .is_some_and(|a| a.contains(&json!("machine:update")))
            && visible(s, &r)?["allowUpdates"] == true
        {
            return Ok(text(&r, "environment_id").into());
        }
    }
    Err(error(
        403,
        "Machine updates require permission from both owners in Settings > Machines.",
    ))
}
fn permitted_peer(s: &AppState, machine: &str) -> Result<Value> {
    let r = row(s, machine).map_err(|failure| {
        if failure.status == 404 {
            PeerError::PermissionRevoked.failure()
        } else {
            failure
        }
    })?;
    if r["state"] != "paired" || visible(s, &r)?["allowUpdates"] != true {
        return Err(PeerError::PermissionRevoked.failure());
    }
    Ok(r)
}
fn reachable(r: &Value) -> bool {
    matches!(text(r, "status"), "online" | "version-mismatch")
}
async fn update_peer(s: &AppState, machine: &str) -> Result<Value> {
    let r = permitted_peer(s, machine)?;
    if reachable(&r) {
        return Ok(r);
    }
    // The cached status lags a peer restart; check live before refusing an update.
    check_machine(s, &r, &peer_client()?, RemoteRequest::Standard).await?;
    let r = permitted_peer(s, machine)?;
    if !reachable(&r) {
        return Err(PeerError::ConnectionLost.detail("Paired machine is offline."));
    }
    Ok(r)
}
pub async fn update_remote(
    s: &AppState,
    machine: &str,
    body: Option<&Value>,
    bytes: u64,
    progress: impl Fn(u64) -> Result<()>,
) -> Result<Value> {
    let r = update_peer(s, machine).await?;
    let origin = text(&r, "origin");
    let route = connection(
        s,
        origin,
        machine,
        &peer_client()?,
        RemoteRequest::Update(Duration::from_secs(10)),
    )
    .await?;
    let token = crypt(s, text(&r, "token"), origin, false)?;
    let status = route
        .request(
            s,
            UPDATE_STATUS,
            Some(&token),
            None,
            RemoteRequest::Standard,
        )
        .await?;
    let value = match body {
        Some(body)
            if body["source"] == "GitHub"
                && !(status["peerGitHubUpdates"] == true && status["peerApplyPolling"] == true) =>
        {
            return Err(PeerError::GitHubUnsupported.failure());
        }
        Some(body) if status["peerApplyPolling"] == true => {
            let mut body = body.clone();
            body["poll"] = json!(true);
            poll_update(s, &route, &token, &body, bytes, progress).await?
        }
        Some(body) => {
            let deadline = s
                .config
                .update
                .options()
                .test_peer_update_timeout_ms
                .map_or_else(|| update_deadline(bytes), Duration::from_millis);
            route
                .request(
                    s,
                    UPDATE_APPLY,
                    Some(&token),
                    Some(body),
                    RemoteRequest::Update(deadline),
                )
                .await?
        }
        None => status,
    };
    if body.is_some() && crate::web::id(text(&value, "id")).is_none() {
        return Err(PeerError::Unconfirmed.failure());
    }
    no_secrets(
        &value,
        &[
            &token,
            &crypt(
                s,
                text(&r, "return_token"),
                &format!("{origin}:return"),
                false,
            )?,
        ],
    )?;
    Ok(value)
}
async fn poll_update(
    s: &AppState,
    route: &PeerRoute,
    token: &str,
    body: &Value,
    total: u64,
    progress: impl Fn(u64) -> Result<()>,
) -> Result<Value> {
    let mut last_reply = Instant::now();
    loop {
        let reply = route
            .request(
                s,
                UPDATE_APPLY,
                Some(token),
                Some(body),
                RemoteRequest::Update(Duration::from_secs(10)),
            )
            .await;
        match reply {
            Ok(value) if value["pending"] == true => {
                progress(value["bytesTransferred"].as_u64().unwrap_or(0))?;
                last_reply = Instant::now();
            }
            Ok(value)
                if value["accepted"] == true && crate::web::id(text(&value, "id")).is_some() =>
            {
                // A receiver that restarted into the new release confirms the attempt
                // without a byte count. Its launcher only applies a complete, verified archive.
                progress(value["bytesTransferred"].as_u64().unwrap_or(total))?;
                return Ok(value);
            }
            Err(failure) if failure.code != PeerError::Unconfirmed.code() => return Err(failure),
            _ if last_reply.elapsed() >= Duration::from_secs(90) => {
                return Err(PeerError::Unconfirmed.failure())
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub async fn download_release(
    s: &AppState,
    machine: &str,
    release: &str,
    offset: u64,
    polling: bool,
) -> Result<reqwest::Response> {
    let r = update_peer(s, machine).await?;
    if !minarbot_launcher::files::release_id(release) {
        return Err(error(400, "Invalid release path."));
    }
    let origin = text(&r, "origin");
    let token = crypt(s, text(&r, "token"), origin, false)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(RELEASE_IDLE_TIMEOUT)
        .build()
        .map_err(|_| Failure::storage())?;
    let route = connection(s, origin, machine, &client, RemoteRequest::Standard).await?;
    let origin = &route.origin;
    let mut request = route
        .client
        .get(format!("{origin}/api/updates/releases/{release}"))
        .bearer_auth(token);
    if polling {
        request = request.header("X-Minarbot-Update-Poll", "1");
    }
    if offset > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
    }
    request.send().await.map_err(PeerError::network)
}

pub async fn ensure_updates_allowed(state: &AppState, machine: &str) -> Result<()> {
    update_peer(state, machine).await.map(|_| ())
}
