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

async fn serve(port: u16, target: &str) -> Result<()> {
    let result = run(&["serve", "--bg", &format!("--https={port}"), target]).await?;
    if !result.status.success() {
        let reason = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
        if reason.contains("access denied") || reason.contains("permission denied") {
            return Err(error(409, format!(
                "Tailscale needs administrator permission. Run this on this machine, then try again.\nsudo tailscale serve --bg --https={port} {target}"
            )));
        }
        return Err(error(
            409,
            "Tailscale Serve failed. Check HTTPS certificates and Tailscale operator permissions.",
        ));
    }
    Ok(())
}

fn served_at<'a>(config: &'a Value, name: &str, port: u16) -> Option<&'a str> {
    config["Web"][format!("{name}:{port}")]["Handlers"]["/"]["Proxy"].as_str()
}

async fn off(port: u16) -> Result<()> {
    if !run(&["serve", &format!("--https={port}"), "off"])
        .await?
        .status
        .success()
    {
        return Err(error(409, "Could not turn off Tailscale Serve."));
    }
    Ok(())
}

/// The Tailscale Serve port for Minarbot, and whether Minarbot adds it: a
/// port that already serves Minarbot, else 443, else Minarbot's own local
/// port, since another app often holds 443.
fn port(config: &Value, name: &str, target: &str) -> Result<(u16, bool)> {
    let existing = config["Web"]
        .as_object()
        .into_iter()
        .flatten()
        .find_map(|(address, web)| {
            let port = address
                .strip_prefix(name)?
                .strip_prefix(':')?
                .parse()
                .ok()?;
            (web["Handlers"]["/"]["Proxy"] == target).then_some(port)
        });
    let free = |port: u16| {
        !config["TCP"][port.to_string()].is_object()
            && !config["Web"][format!("{name}:{port}")].is_object()
    };
    let local = url::Url::parse(target).ok().and_then(|url| url.port());
    let (port, managed) = match existing {
        Some(port) => (port, false),
        None if free(443) => (443, true),
        None => match local.filter(|port| free(*port)) {
            Some(port) => (port, true),
            None => {
                let holder = served_at(config, name, 443).unwrap_or("another service");
                return Err(error(409, format!("Tailscale port 443 already serves {holder}, and Minarbot's port is in use too. Free one of them in Tailscale Serve.")));
            }
        },
    };
    if config["AllowFunnel"][format!("{name}:{port}")] == true {
        return Err(error(
            409,
            format!("Turn off Tailscale Funnel for port {port} first."),
        ));
    }
    Ok((port, managed))
}

/// The host name and HTTPS port of a saved Tailscale origin.
fn address(origin: &str) -> Option<(String, u16)> {
    let url = url::Url::parse(origin).ok()?;
    Some((url.host_str()?.to_owned(), url.port().unwrap_or(443)))
}

async fn apply(state: &AppState, enabled: bool) -> Result<()> {
    let stored = state.computer.tailscale.origin();
    if enabled {
        if stored.is_some() {
            return Ok(());
        }
        let name = dns_name(&status(&["status", "--json"]).await?).ok_or_else(|| {
            error(
                409,
                "Sign in to Tailscale and enable MagicDNS and HTTPS first.",
            )
        })?;
        let config = status(&["serve", "status", "--json"]).await?;
        let (port, managed) = port(&config, &name, &state.origin)?;
        if managed {
            serve(port, &state.origin).await?;
        }
        let origin = if port == 443 {
            format!("https://{name}")
        } else {
            format!("https://{name}:{port}")
        };
        let saved = (|| {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            db.connection.execute(
                "INSERT INTO machine_tailscale VALUES(1,?,?)",
                rusqlite::params![origin, managed],
            )?;
            db.connection.execute(
                "INSERT OR IGNORE INTO browser_pairing_settings VALUES(1,1)",
                [],
            )?;
            state.events.publish("browser-pairing".to_owned());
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
                let _ = off(port).await;
            }
            return Err(failure);
        }
        return Ok(());
    }
    if let Some(origin) = stored {
        let managed = {
            let db = state.database.lock().map_err(|_| Failure::storage())?;
            crate::files::one(&db.connection, "SELECT managed FROM machine_tailscale", [])?
                .is_some_and(|row| row["managed"] == 1)
        };
        if let Some((name, port)) = address(&origin).filter(|_| managed) {
            let config = status(&["serve", "status", "--json"]).await?;
            if served_at(&config, &name, port) == Some(state.origin.as_str())
                && config["AllowFunnel"][format!("{name}:{port}")] != true
            {
                off(port).await?;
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
    Ok(())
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
                .filter(|_| crate::files::keys(&body, &["enabled", "browserCode"]))
                .ok_or_else(|| error(400, "Invalid Tailscale setting."))?;
            let browser_code = match body.get("browserCode") {
                None => true,
                Some(Value::Bool(value)) => *value,
                _ => return Err(error(400, "Invalid Tailscale setting.")),
            };
            let _guard = state.computer.tailscale.change.lock().await;
            apply(state, enabled).await?;
            let origin = state.computer.tailscale.origin();
            let pairing = if enabled && browser_code {
                Some(crate::auth::pairing::issue_for(
                    state,
                    origin.as_deref().ok_or_else(Failure::storage)?,
                )?)
            } else {
                None
            };
            json!({"enabled":enabled,"available":true,"origin":origin,"pairing":pairing})
        }
        _ => return Err(error(405, "Method not allowed.")),
    };
    Ok(crate::json_response(200, value))
}
