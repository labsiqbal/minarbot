//! Peer credentials: the machine key, token issue and revocation, and peer authorization.

use super::{digest, random, token_syntax, tx, with_db, AGENT_CREATE_SCOPE, UPDATE_TIMEOUT};
use crate::computer::{error, ssh, Result};
use crate::files::{one, text};
use crate::web::Failure;
use crate::AppState;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::time::Duration;

const SCOPES: [&str; 3] = ["agents:read", "agents:message", "history:read"];

fn key(s: &AppState, create: bool) -> Result<Vec<u8>> {
    let path = minarbot_launcher::files::sidecar(&s.config.database, ".peer-key");
    if create {
        crate::backup::keys::may_create(&s.config.database, ".peer-key")?;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut f) => f
                .write_all(&random::<32>()?)
                .map_err(|_| Failure::storage())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(Failure::storage()),
        }
    }
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                crate::backup::keys::missing(&s.config.database, ".peer-key")
            }
            _ => error(
                409,
                "Machine key is unavailable. Unpair and pair this machine again.",
            ),
        })?;
    let m = f.metadata().map_err(|_| Failure::storage())?;
    if !m.is_file() || m.permissions().mode() & 0o77 != 0 || m.len() != 32 {
        return Err(error(
            409,
            "Machine key is unavailable. Unpair and pair this machine again.",
        ));
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|_| Failure::storage())?;
    Ok(bytes)
}
pub(super) fn crypt(s: &AppState, value: &str, aad: &str, encrypt: bool) -> Result<String> {
    let bytes = key(s, encrypt)?;
    let key =
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| Failure::storage())?);
    if encrypt {
        let iv = random::<12>()?;
        let mut data = value.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(aad.as_bytes()),
            &mut data,
        )
        .map_err(|_| Failure::storage())?;
        Ok(STANDARD.encode([iv.as_slice(), &data].concat()))
    } else {
        let mut data = STANDARD.decode(value).map_err(|_| {
            error(
                409,
                "Machine key is unavailable. Unpair and pair this machine again.",
            )
        })?;
        if data.len() < 28 {
            return Err(error(
                409,
                "Machine key is unavailable. Unpair and pair this machine again.",
            ));
        }
        let iv: [u8; 12] = data[..12].try_into().map_err(|_| Failure::storage())?;
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(iv),
                Aad::from(aad.as_bytes()),
                &mut data[12..],
            )
            .map_err(|_| {
                error(
                    409,
                    "Machine key is unavailable. Unpair and pair this machine again.",
                )
            })?;
        String::from_utf8(plain.to_vec()).map_err(|_| Failure::storage())
    }
}
pub async fn bridge(s: &AppState, operation: &str, args: Value) -> Result<Value> {
    let b = s
        .config
        .computer
        .test_computer_bridge
        .as_ref()
        .ok_or_else(Failure::storage)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(
            if operation == "peer-http" && text(&args, "url").ends_with("/api/peer/updates/apply") {
                UPDATE_TIMEOUT + Duration::from_secs(5)
            } else {
                Duration::from_secs(15)
            },
        )
        .build()
        .map_err(|_| Failure::storage())?;
    let value: Value = client
        .post(&b.origin)
        .bearer_auth(&b.token)
        .json(&json!({"operation":operation,"args":args}))
        .send()
        .await
        .map_err(|_| Failure::storage())?
        .json()
        .await
        .map_err(|_| Failure::storage())?;
    if let Some(e) = value.get("error") {
        return Err(error(
            e["status"].as_u64().unwrap_or(503) as u16,
            text(e, "message"),
        ));
    }
    Ok(value["value"].clone())
}
pub(crate) async fn now(s: &AppState) -> Result<i64> {
    if s.config.computer.test_computer_bridge.is_some() {
        let v = bridge(s, "clock", json!({})).await?;
        Ok(v.as_i64().unwrap_or_else(|| s.config.now()))
    } else {
        Ok(s.config.now())
    }
}
pub(super) async fn issue(s: &AppState, name: &str) -> Result<Value> {
    if s.config.computer.test_computer_bridge.is_some() {
        let v = bridge(s, "issue", json!({"name":name,"scopes":SCOPES})).await?;
        if !v.is_null() {
            return Ok(v);
        }
    }
    let token = URL_SAFE_NO_PAD.encode(random::<32>()?);
    let id = uuid::Uuid::new_v4().to_string();
    let scopes = json!(["agents:message", "agents:read", "history:read"]).to_string();
    with_db(s, |db| {
        db.execute("INSERT INTO mcp_server_tokens(id,token_hash,kind,name,scopes,created,request_digest) VALUES(?,?,'peer',?,?,?,?)",params![id,digest(token.as_bytes()),name,scopes,s.config.now(),digest(json!({"name":name,"scopes":SCOPES}).to_string().as_bytes())])?;
        Ok(())
    })?;
    Ok(json!({"id":id,"token":token}))
}
pub(super) fn queue_revoke(db: &Connection, id: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO peer_revocations VALUES(?)", [id])?;
    db.execute(
        "UPDATE mcp_server_tokens SET scopes=(SELECT json_group_array(value) FROM json_each(scopes) WHERE value<>?1)
         WHERE id=?2 AND kind='peer' AND EXISTS(SELECT 1 FROM json_each(scopes) WHERE value=?1)",
        params![AGENT_CREATE_SCOPE, id],
    )?;
    Ok(())
}

pub(super) async fn revoke(s: &AppState, id: &str) -> Result<()> {
    tx(s, |db| queue_revoke(db, id))?;
    if s.config.computer.test_computer_bridge.is_some() {
        bridge(s, "revoke", json!({"id":id})).await?;
    }
    with_db(s, |db| {
        db.execute(
            "UPDATE mcp_server_tokens SET revoked=coalesce(revoked,?) WHERE id=?",
            params![s.config.now(), id],
        )?;
        db.execute("DELETE FROM peer_revocations WHERE token_id=?", [id])?;
        Ok(())
    })
}
pub(super) async fn authorize(s: &AppState, header: Option<&str>) -> Result<Value> {
    let token = header
        .and_then(|h| h.strip_prefix("Bearer "))
        .filter(|s| s.len() <= 4096 && token_syntax(s))
        .ok_or_else(|| error(401, "Unauthorized peer request."))?;
    let mut auth = if s.config.computer.test_computer_bridge.is_some() {
        bridge(s, "verify", json!({"token":token}))
            .await
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    if auth.is_null() {
        auth=with_db(s,|db|one(db,"SELECT id,scopes FROM mcp_server_tokens WHERE token_hash=? AND revoked IS NULL AND (expires IS NULL OR expires>?)",params![digest(token.as_bytes()),s.config.now()]))?.unwrap_or(Value::Null);
        if let Some(raw) = auth["scopes"].as_str() {
            auth["scopes"] = serde_json::from_str(raw).unwrap_or(Value::Null);
        }
    }
    if !auth["scopes"]
        .as_array()
        .is_some_and(|v| v.contains(&json!("agents:read")))
        || with_db(s, |db| {
            one(
                db,
                "SELECT 1 FROM peer_revocations WHERE token_id=?",
                [text(&auth, "id")],
            )
        })?
        .is_some()
    {
        return Err(error(401, "Unauthorized peer request."));
    }
    auth["token"] = token.into();
    Ok(auth)
}
pub(in crate::computer) async fn authorize_route(
    s: &AppState,
    route: &ssh::Route,
    authorization: Option<&str>,
) -> Result<()> {
    let auth = authorize(s, authorization).await?;
    let allowed = with_db(s, |db| {
        one(db, "SELECT 1 FROM ssh_machine_routes r WHERE r.id=?1 AND (EXISTS(SELECT 1 FROM paired_machines p WHERE p.environment_id=r.environment_id AND p.local_token_id=?2) OR EXISTS(SELECT 1 FROM peer_pairing_pending p WHERE p.environment_id=r.environment_id AND p.token_id=?2 AND p.expires>?3))", params![route.id, text(&auth, "id"), s.config.now()])
    })?;
    if allowed.is_none() {
        return Err(error(401, "Unauthorized peer request."));
    }
    Ok(())
}
