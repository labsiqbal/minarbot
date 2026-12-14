//! Health checks that keep each paired machine's status and roster current.

use super::{
    credentials::{crypt, now, revoke},
    no_secrets,
    requests::{connection, peer_client, RemoteRequest},
    roster::{cache_roster, mark_online},
    tx, with_db, PEER_AGENTS,
};
use crate::computer::{ssh, Result};
use crate::files::{rows, text};
use crate::web::Failure;
use crate::AppState;
use futures_util::{stream, StreamExt, TryStreamExt};
use rusqlite::params;
use serde_json::{json, Value};

pub(super) const MAX_STALE_AGE_MS: i64 = 90_000;

pub(super) fn failed_status(
    failure: &Failure,
    prior: &str,
    seen: Option<i64>,
    now: i64,
) -> &'static str {
    let timed_out = failure.code == "peer_check_timeout";
    if [401, 409].contains(&failure.status) || (timed_out && prior == "unauthorized") {
        return "unauthorized";
    }
    if timed_out && seen.is_some_and(|last_seen| now.saturating_sub(last_seen) <= MAX_STALE_AGE_MS)
    {
        return "stale";
    }
    "offline"
}

pub(super) async fn check_machine(
    s: &AppState,
    r: &Value,
    client: &reqwest::Client,
    mode: RemoteRequest,
) -> Result<()> {
    let origin = text(r, "origin");
    let mut seen = r["last_seen"].as_i64();
    let result = async {
        let route = connection(s, origin, text(r, "environment_id"), client, mode).await?;
        let peer = &route.peer;
        let token = crypt(s, text(r, "token"), origin, false)?;
        let back = crypt(
            s,
            text(r, "return_token"),
            &format!("{origin}:return"),
            false,
        )?;
        no_secrets(peer, &[&token, &back])?;
        let response = route
            .request(s, PEER_AGENTS, Some(&token), None, mode)
            .await?;

        if matches!(mode, RemoteRequest::Probe) && response == json!({"reachable":true}) {
            seen = Some(mark_online(s, r, peer)?);
            let roster = route
                .request(s, PEER_AGENTS, Some(&token), None, RemoteRequest::Standard)
                .await;
            return match roster {
                Ok(roster) => {
                    let _ = cache_roster(s, r, &roster, &[&token, &back]);
                    Ok(())
                }
                Err(failure) if failure.status == 401 => Err(failure),
                Err(_) => Ok(()),
            };
        }

        // Older peers ignore the probe header and send the roster as usual.
        cache_roster(s, r, &response, &[&token, &back])?;
        mark_online(s, r, peer)?;
        Ok(())
    }
    .await;
    if let Err(failure) = result {
        let status = failed_status(&failure, text(r, "status"), seen, s.config.now());
        with_db(s, |db| {
            // A slow check must not overwrite a newer successful check.
            db.execute(
                "UPDATE paired_machines SET status=? WHERE environment_id=? AND local_token_id=? AND last_seen IS ?",
                params![status, text(r, "environment_id"), text(r, "local_token_id"), seen],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}
fn paired(s: &AppState) -> Result<Vec<Value>> {
    with_db(s, |db| {
        rows(db, "SELECT * FROM paired_machines WHERE state='paired'", [])
    })
}

/// A peer gets a hint to refresh its own roster. No agent data or grants
/// travel in the hint. The regular health check covers missed notifications.
pub(crate) fn roster_changed(s: &AppState, source: Option<&str>) {
    s.events.machines_changed();
    let state = s.clone();
    let source = source.map(str::to_owned);
    crate::supervisor::spawn("machine health check", async move {
        let Ok(peers) = paired(&state) else {
            return;
        };
        let others = peers
            .into_iter()
            .filter(|peer| source.as_deref() != Some(text(peer, "local_token_id")));
        let s = &state;
        stream::iter(others)
            .for_each_concurrent(8, |peer| async move {
                let _ = super::access::notify_change(s, &peer).await;
            })
            .await;
    });
}

pub async fn health(s: &AppState) -> Result<()> {
    let now = now(s).await?;
    let abandoned = tx(s, |db| {
        let rows = rows(db, "SELECT r.id FROM ssh_machine_routes r JOIN pairing_codes c ON c.id=r.id WHERE c.expires<=? AND NOT EXISTS(SELECT 1 FROM paired_machines p WHERE p.environment_id=r.environment_id)", [now])?;
        for row in &rows {
            db.execute(
                "DELETE FROM ssh_machine_routes WHERE id=?",
                [text(row, "id")],
            )?;
        }
        Ok(rows)
    })?;
    for row in abandoned {
        ssh::forget(s, text(&row, "id")).await;
    }
    let expired = with_db(s, |db| {
        rows(
            db,
            "SELECT token_id FROM peer_pairing_pending WHERE expires<=?",
            [now],
        )
    })?;
    for r in expired {
        with_db(s, |db| {
            db.execute(
                "DELETE FROM peer_pairing_pending WHERE token_id=?",
                [text(&r, "token_id")],
            )?;
            Ok(())
        })?;
        let _ = revoke(s, text(&r, "token_id")).await;
    }
    let revoked = with_db(s, |db| {
        rows(db, "SELECT token_id FROM peer_revocations", [])
    })?;
    for r in revoked {
        let _ = revoke(s, text(&r, "token_id")).await;
    }
    let peers = paired(s)?;
    let client = peer_client()?;
    stream::iter(peers)
        .map(|peer| {
            let client = &client;
            async move { check_machine(s, &peer, client, RemoteRequest::Probe).await }
        })
        .buffer_unordered(8)
        .try_collect::<Vec<()>>()
        .await?;
    Ok(())
}
