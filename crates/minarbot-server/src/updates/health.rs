//! Lets the launcher prove that a started server can use its database.
//!
//! The launcher keeps an update only after this route writes a row through the server's
//! own database connection, reads it back and removes it. The route answers loopback
//! requests only, carries no secrets, and stays outside pairing and the update gate so
//! the launcher can call it while an update is being verified.
use crate::{json_response, AppState};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderValue, Method},
    response::Response,
    routing::any,
    Router,
};
use serde_json::json;
use std::net::SocketAddr;

/// Marks the answer as this route's own, so the launcher can tell it from an older
/// server's answer to an unknown path.
const HEADER: &str = "x-minarbot-launcher-health";
const PREFIX: &str = "launcher-health:";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/launcher/health", any(health))
}

/// Removes rows a check left behind when the server stopped halfway through it.
pub(crate) fn initialize(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM update_commands WHERE id LIKE ?",
        [format!("{PREFIX}%")],
    )?;
    Ok(())
}

async fn health(State(state): State<AppState>, request: Request) -> Response {
    if !direct_loopback(&request) {
        return crate::local_error(404, "Route not found.");
    }
    if request.method() != Method::GET {
        return mark(crate::local_error(405, "Use GET."));
    }
    let version = super::version();
    mark(match round_trip(&state) {
        Ok(()) => json_response(200, json!({"version":version,"database":"ok"})),
        Err(error) => json_response(503, json!({"version":version,"error":error})),
    })
}

fn direct_loopback(request: &Request) -> bool {
    let headers = request.headers();
    let loopback_host = crate::text_header(headers, "host")
        .and_then(|host| url::Url::parse(&format!("http://{host}")).ok())
        .is_some_and(|url| match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(name)) => name == "localhost",
            None => false,
        });
    loopback_host
        && request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| peer.0.ip().is_loopback())
        && !["origin", "forwarded", "x-forwarded-for", "x-forwarded-host"]
            .iter()
            .any(|name| headers.contains_key(*name))
}

fn round_trip(state: &AppState) -> Result<(), String> {
    let database = state
        .database
        .lock()
        .map_err(|_| "The database is unavailable.".to_owned())?;
    let db = &database.connection;
    let id = format!("{PREFIX}{}", uuid::Uuid::new_v4());
    let check = || -> rusqlite::Result<bool> {
        db.execute(
            "INSERT INTO update_commands(id,request,result) VALUES(?,'{}','{\"health\":true}')",
            [&id],
        )?;
        let read: String = db.query_row(
            "SELECT result FROM update_commands WHERE id=?",
            [&id],
            |row| row.get(0),
        )?;
        Ok(read == "{\"health\":true}")
    };
    let outcome = check();
    let removed = db.execute("DELETE FROM update_commands WHERE id=?", [&id]);
    match (outcome, removed) {
        (Ok(true), Ok(_)) => Ok(()),
        (Ok(false), _) => Err("The database returned a different value.".into()),
        (Err(error), _) | (_, Err(error)) => Err(error.to_string()),
    }
}

fn mark(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(HEADER, HeaderValue::from_static("1"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
