use super::{error, Result};
use crate::{web::Failure, AppState};
use axum::{
    extract::{ConnectInfo, Request},
    http::Method,
    response::Response,
};
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::RwLock, time::Duration};
use tokio::{process::Command, sync::Mutex};

#[derive(Default)]
pub(crate) struct Access {
    origin: RwLock<Option<String>>,
    change: Mutex<()>,
}

impl Access {
    pub fn origin(&self) -> Option<String> {
        self.origin.read().ok()?.clone()
    }
}

pub(crate) fn restore(state: &AppState) -> Result<()> {
    let db = state.database.lock().map_err(|_| Failure::storage())?;
    let origin = crate::files::one(&db.connection, "SELECT origin FROM machine_tailscale", [])?;
    *state
        .computer
        .tailscale
        .origin
        .write()
        .map_err(|_| Failure::storage())? =
        origin.and_then(|value| value["origin"].as_str().map(str::to_owned));
    Ok(())
}

pub(super) fn owner(state: &AppState, request: &Request) -> Result<()> {
    let local = crate::text_header(request.headers(), "host")
        .is_some_and(|host| state.origin == format!("http://{host}"))
        && request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| peer.0.ip().is_loopback());
    if !local
        || request.uri().query().is_some()
        || request.headers().keys().any(|header| {
            let name = header.as_str();
            matches!(name, "authorization" | "forwarded")
                || name.starts_with("x-forwarded-")
                || name.starts_with("tailscale-user-")
        })
    {
        return Err(error(403, "Open Machines from the local Minarbot address."));
    }
    crate::files::origin(state, request)
}

pub(super) fn dns_name(status: &Value) -> Option<String> {
    let name = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    if status["BackendState"] != "Running"
        || status["CurrentTailnet"]["MagicDNSEnabled"] == false
        || !name.ends_with(".ts.net")
        || !name.split('.').all(|label| {
            let dns_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
            label.len() <= 63
                && label.as_bytes().first().is_some_and(|b| dns_char(*b))
                && label.as_bytes().last().is_some_and(|b| dns_char(*b))
                && label.bytes().all(|b| dns_char(b) || b == b'-')
        })
    {
        return None;
    }
    if status["CertDomains"]
        .as_array()
        .is_some_and(|domains| !domains.iter().any(|domain| domain.as_str() == Some(name)))
    {
        return None;
    }
    Some(name.into())
}

async fn run(args: &[&str]) -> Result<std::process::Output> {
    let mut command = Command::new("tailscale");
    command.args(args);
    super::ssh::output(command, &[], Duration::from_secs(20)).await
}

async fn status(args: &[&str]) -> Result<Value> {
    let result = run(args).await?;
    if !result.status.success() {
        return Err(error(409, "Tailscale status is unavailable."));
    }
    serde_json::from_slice(&result.stdout)
        .map_err(|_| error(409, "Tailscale status is unavailable."))
}

async fn serve(target: &str) -> Result<()> {
    if !run(&["serve", "--bg", "--https=443", target])
        .await?
        .status
        .success()
    {
        return Err(error(
            409,
            "Tailscale Serve failed. Check HTTPS certificates and Tailscale operator permissions.",
        ));
    }
    Ok(())
}

fn served_at<'a>(config: &'a Value, name: &str) -> Option<&'a str> {
    config["Web"][format!("{name}:443")]["Handlers"]["/"]["Proxy"].as_str()
}

async fn off() -> Result<()> {
    if !run(&["serve", "--https=443", "off"])
        .await?
        .status
        .success()
    {
        return Err(error(409, "Could not turn off Tailscale Serve."));
    }
    Ok(())
}

async fn apply(state: &AppState, enabled: bool) -> Result<Value> {
    let _guard = state.computer.tailscale.change.lock().await;
    let stored = state.computer.tailscale.origin();
    if enabled {
        if let Some(origin) = stored.as_deref() {
            return crate::auth::pairing::issue_for(state, origin);
        }
        let name = dns_name(&status(&["status", "--json"]).await?).ok_or_else(|| {
            error(
                409,
                "Sign in to Tailscale and enable MagicDNS and HTTPS first.",
            )
        })?;
        let origin = format!("https://{name}");
        let config = status(&["serve", "status", "--json"]).await?;
        let address = format!("{name}:443");
        if config["AllowFunnel"][&address] == true {
            return Err(error(409, "Turn off Tailscale Funnel for port 443 first."));
        }
        let managed = match served_at(&config, &name) {
            Some(target) if target == state.origin => false,
            _ if config["TCP"]["443"].is_object() || config["Web"][&address].is_object() => {
                return Err(error(409, "Tailscale port 443 is already in use."))
            }
            _ => {
                serve(&state.origin).await?;
                true
            }
        };
        let saved = (|| {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            db.connection.execute(
                "INSERT INTO machine_tailscale VALUES(1,?,?)",
                rusqlite::params![origin, managed],
            )?;
            *state
                .computer
                .tailscale
                .origin
                .write()
                .map_err(|_| Failure::storage())? = Some(origin.clone());
            Ok::<_, Failure>(())
        })();
        if let Err(failure) = saved {
            if managed {
                let _ = off().await;
            }
            return Err(failure);
        }
        return crate::auth::pairing::issue_for(state, &origin);
    }
    if let Some(origin) = stored {
        let managed = {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            crate::files::one(&db.connection, "SELECT managed FROM machine_tailscale", [])?
                .is_some_and(|row| row["managed"] == 1)
        };
        if managed {
            let config = status(&["serve", "status", "--json"]).await?;
            let name = origin.trim_start_matches("https://");
            if served_at(&config, name) == Some(state.origin.as_str())
                && config["AllowFunnel"][format!("{name}:443")] != true
            {
                off().await?;
            }
        }
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection.execute("DELETE FROM machine_tailscale", [])?;
        *state
            .computer
            .tailscale
            .origin
            .write()
            .map_err(|_| Failure::storage())? = None;
    }
    Ok(json!({"enabled":false}))
}

pub(super) async fn handle(state: &AppState, request: Request) -> Result<Response> {
    owner(state, &request)?;
    let value = match *request.method() {
        Method::GET => {
            let origin = state.computer.tailscale.origin();
            let available = origin.is_some()
                || status(&["status", "--json"])
                    .await
                    .ok()
                    .as_ref()
                    .and_then(dns_name)
                    .is_some();
            json!({"enabled":origin.is_some(),"available":available,"origin":origin})
        }
        Method::POST => {
            crate::files::mutation(state, &request)?;
            let body = super::body(request, 64).await?;
            let enabled = body["enabled"]
                .as_bool()
                .filter(|_| crate::files::keys(&body, &["enabled"]))
                .ok_or_else(|| error(400, "Invalid Tailscale setting."))?;
            let pairing = apply(state, enabled).await?;
            json!({"enabled":enabled,"available":true,"origin":state.computer.tailscale.origin(),"pairing":enabled.then_some(pairing)})
        }
        _ => return Err(error(405, "Method not allowed.")),
    };
    Ok(crate::json_response(200, value))
}
