//! Machines reached through an SSH route.

use super::{
    credentials::{now, queue_revoke, revoke},
    descriptor, environment,
    pairing::pairing_code,
    row, tx, visible, with_db,
};
use crate::computer::{error, ssh, Result};
use crate::files::{one, rows, text};
use crate::web::Failure;
use crate::AppState;
use rusqlite::params;
use serde_json::Value;
use std::time::Duration;

pub(super) fn ssh_route(s: &AppState, machine: &str) -> Result<Option<ssh::Route>> {
    with_db(s, |db| {
        one(
            db,
            "SELECT data FROM ssh_machine_routes WHERE environment_id=?",
            [machine],
        )
    })?
    .map(|row| serde_json::from_str(text(&row, "data")).map_err(|_| Failure::storage()))
    .transpose()
}

pub(in crate::computer) async fn ssh_pairing_code(
    s: &AppState,
    route: &ssh::Route,
    peer: &Value,
) -> Result<String> {
    let now = now(s).await?;
    let machine = text(peer, "id");
    let own = environment(s)?;
    if own["id"] == machine || row(s, machine).is_ok() {
        return Err(error(409, "Machine is already paired or is this machine."));
    }
    let data = serde_json::to_string(route).map_err(|_| Failure::storage())?;
    let value = with_db(s, |db| {
        pairing_code(db, &route.id, now, |db| {
            db.execute(
                "INSERT INTO ssh_machine_routes VALUES(?,?,?)",
                params![route.id, machine, data],
            )?;
            Ok(())
        })
    })?;
    Ok(text(&value, "code").to_owned())
}

pub(in crate::computer) fn ssh_paired(s: &AppState, machine: &str) -> Result<Value> {
    let row = row(s, machine)?;
    if row["state"] != "paired" {
        return Err(error(502, "SSH pairing did not finish."));
    }
    visible(s, &row)
}

pub(in crate::computer) async fn ssh_cancel(s: &AppState, id: &str) -> Result<()> {
    let revoked = tx(s, |db| {
        let revoked = rows(db, "SELECT p.local_token_id AS id FROM paired_machines p JOIN ssh_machine_routes r ON r.environment_id=p.environment_id WHERE r.id=? AND p.origin=? UNION SELECT p.token_id AS id FROM peer_pairing_pending p JOIN ssh_machine_routes r ON r.environment_id=p.environment_id WHERE r.id=? AND p.origin=?", params![id, format!("https://{id}.ssh.invalid"), id, format!("https://{id}.ssh.invalid")])?;
        for row in &revoked {
            let token = text(row, "id");
            queue_revoke(db, token)?;
            db.execute("DELETE FROM peer_pairing_pending WHERE token_id=?", [token])?;
            db.execute(
                "DELETE FROM paired_machines WHERE local_token_id=?",
                [token],
            )?;
        }
        db.execute("UPDATE pairing_codes SET used=1 WHERE id=?", [id])?;
        db.execute("DELETE FROM ssh_machine_routes WHERE id=?", [id])?;
        Ok(revoked)
    })?;
    for token in revoked {
        revoke(s, text(&token, "id")).await?;
    }
    Ok(())
}

pub(super) fn ssh_client(socket: std::path::PathBuf) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .unix_socket(socket)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| Failure::storage())
}

pub(in crate::computer) async fn ssh_environment(
    socket: std::path::PathBuf,
    origin: &str,
) -> Result<Value> {
    let response = ssh_client(socket)?
        .get(format!("{origin}/api/environment"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| error(502, "The SSH tunnel could not reach Minarbot."))?;
    if !response.status().is_success() || response.content_length().is_none_or(|len| len > 4096) {
        return Err(error(502, "Invalid SSH machine identity."));
    }
    descriptor(
        &response
            .json()
            .await
            .map_err(|_| error(502, "Invalid SSH machine identity."))?,
    )
}

pub(super) async fn remove_ssh(s: &AppState, machine: &str) -> Result<()> {
    if let Some(route) = ssh_route(s, machine)? {
        with_db(s, |db| {
            db.execute("DELETE FROM ssh_machine_routes WHERE id=?", [&route.id])?;
            Ok(())
        })?;
        ssh::forget(s, &route.id).await;
    }
    Ok(())
}
