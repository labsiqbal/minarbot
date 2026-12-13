//! Pairing codes, pairing and unpairing with another machine.

use super::{
    checked_code, credential,
    credentials::{authorize, crypt, issue, now, queue_revoke, revoke},
    descriptor, environment, fields, hash,
    health::check_machine,
    invalid, machine_origin, no_secrets, owner, prior, public_origin, random, receipt, request_id,
    requests::{connection, peer_client, remote, RemoteRequest},
    roster::{agents, cache_provider_report, provider_report},
    row,
    ssh_routes::{remove_ssh, ssh_route},
    tx, visible, with_db, OWNER_CODE_LENGTH, PAIRING_CODE_ALPHABET, PAIRING_CODE_LENGTH,
    PEER_AGENTS,
};
use crate::computer::{error, ssh, Result};
use crate::files::{one, text};
use crate::AppState;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

// Loopback only reaches another instance on this host. A peer on another
// machine would call itself when it tries to confirm the return connection.
fn local_only(origin: &str) -> bool {
    url::Url::parse(origin).is_ok_and(|url| match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => host.trim_end_matches('.') == "localhost",
        None => false,
    })
}

async fn confirm(s: &AppState, r: &Value) -> Result<Value> {
    if r["state"] == "paired" {
        return visible(s, r);
    }
    let origin = text(r, "origin");
    let token = crypt(s, text(r, "token"), origin, false)?;
    let back = crypt(
        s,
        text(r, "return_token"),
        &format!("{origin}:return"),
        false,
    )?;
    remote(
        s,
        origin,
        "/api/machines/reciprocal",
        Some(&token),
        Some(&json!({"environment":environment(s)?,"token":back})),
    )
    .await?;
    with_db(s, |db| {
        db.execute(
            "UPDATE paired_machines SET state='paired' WHERE environment_id=? AND local_token_id=?",
            params![r["environment_id"].as_str(), r["local_token_id"].as_str()],
        )?;
        Ok(())
    })?;
    let machine = text(r, "environment_id");
    check_machine(
        s,
        &row(s, machine)?,
        &peer_client()?,
        RemoteRequest::Standard,
    )
    .await?;
    s.events.machines_changed();
    visible(s, &row(s, machine)?)
}
pub(super) async fn add(s: &AppState, v: &Value) -> Result<Value> {
    fields(v, &["id", "origin", "code", "sameOwner"])?;
    let id = request_id(&v["id"])?;
    let origin = machine_origin(text(v, "origin"))?;
    let owned = v["sameOwner"] == true;
    let code = checked_code(&v["code"], owned).map_err(|_| {
        error(
            400,
            "Enter the 12-character pairing code or the 16-character code for your own machine.",
        )
    })?;
    let fingerprint = hash(&json!({"origin":origin,"code":code}));
    if let Some(prior) = prior(s, &id, &fingerprint)? {
        let r = row(s, text(&prior, "environment_id")).map_err(|_| {
            error(
                409,
                "Pairing result is uncertain. Check both machines, then create a new code.",
            )
        })?;
        return confirm(s, &r).await;
    }
    let local = environment(s)?;
    if local_only(text(&local, "origin")) && !local_only(&origin) {
        return Err(error(409, "This machine only has a local address. Turn on Tailscale HTTPS on this machine or configure a reachable HTTPS address, then try again."));
    }
    if local["origin"] == origin {
        return Err(error(
            409,
            "Enter the address of the other machine. This address belongs to the current machine.",
        ));
    }
    if let Some(existing) = with_db(s, |db| {
        one(
            db,
            "SELECT state,environment_id FROM paired_machines WHERE origin=?",
            [&origin],
        )
    })? {
        if existing["state"] == "pending" {
            return Err(error(409, "An earlier pairing is incomplete. Unpair this machine first, then create a new code on the other machine."));
        }
        if owned {
            return owner::upgrade(s, &id, text(&existing, "environment_id"), &code).await;
        }
        return Err(error(409, "This machine is already paired."));
    }
    receipt(s, &id, &fingerprint, None, &Value::Null)?;
    let mut offer = json!({"code":code,"returnPairing":local});
    if owned {
        offer["sameOwner"] = json!(true);
    }
    let response = remote(s, &origin, "/api/pairing/redeem", None, Some(&offer)).await?;
    fields(&response, &["environment", "token", "sameOwner"])?;
    if (response["sameOwner"] == true) != owned {
        return Err(error(
            409,
            "The two machines chose different access. Create a new code and try again.",
        ));
    }
    let peer = descriptor(&response["environment"])?;
    let token = credential(&response["token"])?;
    if peer["id"] == environment(s)?["id"] || peer["origin"] != origin {
        return Err(error(
            502,
            "Remote machine identity does not match its origin.",
        ));
    }
    no_secrets(&peer, &[&token])?;
    if row(s, text(&peer, "id")).is_ok() {
        return Err(error(409, "This environment is already paired."));
    }
    let issued = issue(s, &format!("Minarbot: {}", text(&peer, "name"))).await?;
    let result = (|| {
        let back = credential(&issued["token"])?;
        no_secrets(&peer, &[&back])?;
        let enc = crypt(s, &token, &origin, true)?;
        let enc_back = crypt(s, &back, &format!("{origin}:return"), true)?;
        tx(s, |db| {
            if owned {
                owner::grant(db, text(&issued, "id"))?;
            }
            db.execute(
                "INSERT INTO paired_machines VALUES(?,?,?,?,?,?,'pending','offline',?,NULL,'[]',1)",
                params![
                    text(&peer, "id"),
                    text(&peer, "name"),
                    origin,
                    enc,
                    text(&issued, "id"),
                    enc_back,
                    text(&peer, "version")
                ],
            )?;
            db.execute(
                "UPDATE machine_commands SET environment_id=? WHERE id=?",
                params![text(&peer, "id"), id],
            )?;
            Ok(())
        })
    })();
    if result.is_err() {
        let _ = revoke(s, text(&issued, "id")).await;
        let _ = remote(
            s,
            &origin,
            "/api/peer/unpair",
            Some(&token),
            Some(&json!({})),
        )
        .await;
        return Err(error(
            503,
            "Pairing could not be saved. Create a new code and try again.",
        ));
    }
    confirm(s, &row(s, text(&peer, "id"))?).await.map_err(|_| {
        error(
            409,
            "Return pairing is not confirmed. Retry the same request or unpair this machine.",
        )
    })
}
pub(super) async fn redeem(
    s: &AppState,
    v: &Value,
    route: Option<&ssh::Route>,
    requested: Option<&str>,
) -> Result<Value> {
    let owned = v["sameOwner"] == true;
    let (peer, code) = (|| {
        fields(v, &["code", "returnPairing", "sameOwner"])?;
        let c = checked_code(&v["code"], owned)?;
        let p = descriptor(&v["returnPairing"])?;
        let own = public_origin(s);
        if p["id"] == environment(s)?["id"]
            || route.is_none()
                && (p["origin"] == own || (!local_only(&own) && local_only(text(&p, "origin"))))
        {
            return Err(invalid());
        }
        Ok((p, c))
    })()
    .map_err(|_| invalid())?;
    let peer_origin = if let Some(route) = route {
        let configured = ssh_route(s, text(&peer, "id"))?
            .filter(|configured| {
                configured.id == route.id && configured.advertised == peer["origin"]
            })
            .ok_or_else(invalid)?;
        configured.storage_origin()
    } else {
        text(&peer, "origin").to_owned()
    };
    let now = now(s).await?;
    tx(s, |db| {
        let changed = db.execute(
            "UPDATE pairing_codes SET used=1 WHERE digest=? AND expires>? AND used=0
             AND NOT EXISTS(SELECT 1 FROM pairing_code_targets WHERE id=pairing_codes.id AND origin<>?)
             AND (CASE WHEN ?4 IS NULL THEN NOT EXISTS(SELECT 1 FROM ssh_machine_routes WHERE id=pairing_codes.id) ELSE id=?4 END)",
            params![hash(&json!(code)), now, text(&peer, "origin"), route.map(|r| &r.id)],
        )?;
        if changed!=1 || one(db,"SELECT 1 FROM paired_machines WHERE environment_id=? UNION ALL SELECT 1 FROM peer_pairing_pending WHERE environment_id=?",params![text(&peer,"id"),text(&peer,"id")])?.is_some(){return Err(invalid());}
        Ok(())
    })?;
    let issued = issue(s, &format!("Minarbot: {}", text(&peer, "name")))
        .await
        .map_err(|_| {
            error(
                503,
                "Peer token service is unavailable. Create a new code and try again.",
            )
        })?;
    tx(s, |db| {
        if owned {
            owner::grant(db, text(&issued, "id"))?;
        }
        db.execute(
            "INSERT INTO peer_pairing_pending VALUES(?,?,?,?,?,?)",
            params![
                text(&issued, "id"),
                text(&peer, "id"),
                text(&peer, "name"),
                peer_origin,
                text(&peer, "version"),
                now + 600000
            ],
        )?;
        Ok(())
    })?;
    let mut result =
        json!({"environment":route_environment(s, route, requested)?,"token":issued["token"]});
    if owned {
        result["sameOwner"] = json!(true);
    }
    Ok(result)
}
pub(super) fn route_environment(
    s: &AppState,
    route: Option<&ssh::Route>,
    requested: Option<&str>,
) -> Result<Value> {
    let mut env = environment(s)?;
    if let Some(route) = route {
        env["origin"] = json!(route.return_origin());
    } else if let Some(origin) = requested {
        env["origin"] = json!(origin);
    }
    Ok(env)
}

pub(super) async fn reciprocal(
    s: &AppState,
    v: &Value,
    header: Option<&str>,
    route: Option<&ssh::Route>,
) -> Result<Value> {
    let auth = authorize(s, header).await?;
    fields(v, &["environment", "token"])?;
    let peer = descriptor(&v["environment"])?;
    let token = credential(&v["token"])?;
    let origin = if let Some(route) = route {
        let configured = ssh_route(s, text(&peer, "id"))?
            .filter(|configured| {
                configured.id == route.id && configured.advertised == peer["origin"]
            })
            .ok_or_else(|| error(401, "Unauthorized peer request."))?;
        configured.storage_origin()
    } else {
        text(&peer, "origin").to_owned()
    };
    let origin = origin.as_str();
    let pending = with_db(s, |db| {
        one(
            db,
            "SELECT * FROM peer_pairing_pending WHERE token_id=? AND expires>?",
            params![text(&auth, "id"), s.config.now()],
        )
    })?;
    let Some(pending) = pending else {
        if let Ok(r) = row(s, text(&peer, "id")) {
            if r["local_token_id"] == auth["id"]
                && r["origin"] == origin
                && crypt(s, text(&r, "token"), origin, false)? == token
            {
                return Ok(json!({"ok":true}));
            }
        }
        return Err(error(401, "Unauthorized peer request."));
    };
    if pending["environment_id"] != peer["id"] || pending["origin"] != origin {
        return Err(error(401, "Unauthorized peer request."));
    }
    let route = connection(
        s,
        origin,
        text(&peer, "id"),
        &peer_client()?,
        RemoteRequest::Standard,
    )
    .await?;
    let roster = route
        .request(s, PEER_AGENTS, Some(&token), None, RemoteRequest::Standard)
        .await?;
    let cached = agents(&roster)?;
    let providers = provider_report(&roster, &cached)?;
    no_secrets(
        &json!({"peer":peer,"cached":cached,"providers":providers}),
        &[&token, text(&auth, "token")],
    )?;
    let enc = crypt(s, &token, origin, true)?;
    let back = crypt(s, text(&auth, "token"), &format!("{origin}:return"), true)?;
    tx(s, |db| {
        if one(
            db,
            "SELECT 1 FROM peer_pairing_pending WHERE token_id=? AND expires>?",
            params![text(&auth, "id"), s.config.now()],
        )?
        .is_none()
        {
            return Err(error(401, "Unauthorized peer request."));
        }
        db.execute(
            "INSERT INTO paired_machines VALUES(?,?,?,?,?,?,'paired','online',?,?,?,1)",
            params![
                text(&peer, "id"),
                text(&peer, "name"),
                origin,
                enc,
                text(&auth, "id"),
                back,
                text(&peer, "version"),
                s.config.now(),
                cached.to_string()
            ],
        )?;
        cache_provider_report(db, text(&peer, "id"), providers.as_ref())?;
        if owner::paired(db, text(&auth, "id"))? && roster["agentAccess"] == true {
            db.execute(
                "INSERT OR REPLACE INTO computer_peer_access VALUES(?,1)",
                [text(&auth, "id")],
            )?;
        }
        db.execute(
            "DELETE FROM peer_pairing_pending WHERE token_id=?",
            [text(&auth, "id")],
        )?;
        Ok(())
    })?;
    s.events.machines_changed();
    Ok(json!({"ok":true}))
}

pub(super) async fn unpair(s: &AppState, v: &Value) -> Result<Value> {
    fields(v, &["id", "environmentId"])?;
    let id = request_id(&v["id"])?;
    let machine = request_id(&v["environmentId"])?;
    let fp = hash(&json!({"unpair":machine}));
    if prior(s, &id, &fp)?.is_some() {
        return Ok(json!({"ok":true}));
    }
    let r = row(s, &machine).ok();
    let managed = ssh_route(s, &machine)?.is_some();
    tx(s, |db| {
        db.execute(
            "DELETE FROM paired_machines WHERE environment_id=?",
            [&machine],
        )?;
        db.execute(
            "DELETE FROM machine_update_policy WHERE environment_id=?",
            [&machine],
        )?;
        if let Some(r) = &r {
            queue_revoke(db, text(r, "local_token_id"))?;
        }
        db.execute(
            "INSERT INTO machine_commands VALUES(?,?,NULL,'{\"ok\":true}')",
            params![id, fp],
        )?;
        Ok(())
    })?;
    if let Some(r) = r {
        s.events.machines_changed();
        let _ = revoke(s, text(&r, "local_token_id")).await;
        if let Ok(token) = crypt(s, text(&r, "token"), text(&r, "origin"), false) {
            if !managed {
                let _ = remote(
                    s,
                    text(&r, "origin"),
                    "/api/peer/unpair",
                    Some(&token),
                    Some(&json!({})),
                )
                .await;
            } else if let Ok(route) = connection(
                s,
                text(&r, "origin"),
                &machine,
                &peer_client()?,
                RemoteRequest::Standard,
            )
            .await
            {
                let _ = route
                    .request(
                        s,
                        "/api/peer/unpair",
                        Some(&token),
                        Some(&json!({})),
                        RemoteRequest::Standard,
                    )
                    .await;
            }
        }
    }
    remove_ssh(s, &machine).await?;
    Ok(json!({"ok":true}))
}

pub(super) async fn unpair_remote(s: &AppState, v: &Value, header: Option<&str>) -> Result<Value> {
    fields(v, &[])?;
    let auth = authorize(s, header).await?;
    let id = text(&auth, "id");
    let r=with_db(s,|db|one(db,"SELECT environment_id FROM paired_machines WHERE local_token_id=? UNION ALL SELECT environment_id FROM peer_pairing_pending WHERE token_id=?",params![id,id]))?.ok_or_else(||error(401,"Unauthorized peer request."))?;
    tx(s, |db| {
        db.execute(
            "DELETE FROM paired_machines WHERE environment_id=?",
            [text(&r, "environment_id")],
        )?;
        db.execute("DELETE FROM peer_pairing_pending WHERE token_id=?", [id])?;
        db.execute(
            "DELETE FROM machine_update_policy WHERE environment_id=?",
            [text(&r, "environment_id")],
        )?;
        queue_revoke(db, id)?;
        Ok(())
    })?;
    s.events.machines_changed();
    let _ = revoke(s, id).await;
    Ok(json!({"ok":true}))
}

/// Maps random bytes to pairing-code letters. 256 byte values split evenly over the
/// 32 letters, so every byte is used and each letter is equally likely.
pub(super) fn code_from<const N: usize>(bytes: [u8; N]) -> String {
    bytes
        .iter()
        .map(|b| char::from(PAIRING_CODE_ALPHABET[usize::from(*b) % PAIRING_CODE_ALPHABET.len()]))
        .collect()
}

pub(crate) fn pairing_code(
    db: &Connection,
    id: &str,
    now: i64,
    commit: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Value> {
    new_code(db, id, now, false, commit)
}

pub(super) fn new_code(
    db: &Connection,
    id: &str,
    now: i64,
    owned: bool,
    commit: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Value> {
    // Distinct code lengths bind the choice to the stored digest. Neither
    // end can upgrade a shared code by changing a request flag.
    let code = if owned {
        code_from(random::<OWNER_CODE_LENGTH>()?)
    } else {
        code_from(random::<PAIRING_CODE_LENGTH>()?)
    };
    let expires = now + 600000;
    crate::computer::transaction(db, |db| {
        if one(db, "SELECT 1 FROM pairing_codes WHERE id=?", [&id])?.is_some() {
            return Err(error(
                409,
                "This code was already shown. Create a new pairing code.",
            ));
        }
        let count: i64 = db.query_row(
            "SELECT count(*) FROM pairing_codes WHERE used=0 AND expires>?",
            [now],
            |r| r.get(0),
        )?;
        if count >= 5 {
            return Err(error(
                429,
                "Five pairing codes are active. Wait for one to expire.",
            ));
        }
        db.execute(
            "INSERT INTO pairing_codes VALUES(?,?,?,0)",
            params![id, hash(&json!(code)), expires],
        )?;
        commit(db)?;
        Ok(())
    })?;
    Ok(json!({"code":code,"expiresAt":expires}))
}
