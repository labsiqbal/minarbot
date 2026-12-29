//! Live views over the paired link: a WebSocket the owner's browser opens
//! here continues, byte for byte, on the paired machine that runs the desktop
//! or browser. That machine checks every frame as it does for its own pages.

use super::access::{Forwarded, FORWARD_HEADER};
use crate::computer::{error, Result};
use crate::{auth::pairing::BrowserAccess, web::Failure, AppState};
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderName, StatusCode},
    response::Response,
};
use hyper_util::rt::TokioIo;
use std::time::Duration;

const HANDSHAKE: Duration = Duration::from_secs(20);
const REQUEST_HEADERS: [HeaderName; 3] = [
    header::SEC_WEBSOCKET_KEY,
    header::SEC_WEBSOCKET_VERSION,
    header::SEC_WEBSOCKET_PROTOCOL,
];
const RESPONSE_HEADERS: [HeaderName; 2] =
    [header::SEC_WEBSOCKET_ACCEPT, header::SEC_WEBSOCKET_PROTOCOL];

pub(super) struct Target {
    pub(super) client: reqwest::Client,
    pub(super) url: String,
    /// What the paired machine issued to this one.
    pub(super) token: String,
    /// The pairing's token here; the socket ends when it does.
    pub(super) grant: Forwarded,
}

pub(super) fn requested(request: &Request) -> bool {
    crate::text_header(request.headers(), "upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// Opens `target` and joins it to the browser's connection. `None` when the
/// machine could not be reached.
pub(super) async fn relay(
    s: &AppState,
    mut request: Request,
    target: Target,
) -> Result<Option<Response>> {
    let mut outbound = target
        .client
        .get(target.url)
        .bearer_auth(&target.token)
        .header(FORWARD_HEADER, "1")
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket");
    for name in REQUEST_HEADERS {
        if let Some(value) = request.headers().get(&name) {
            outbound = outbound.header(name, value.clone());
        }
    }
    let Ok(Ok(answer)) = tokio::time::timeout(HANDSHAKE, outbound.send()).await else {
        return Ok(None);
    };
    if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
        let status = match answer.status().as_u16() {
            status @ 400..=599 => status,
            _ => 502,
        };
        return Err(error(status, "The paired machine did not open this view."));
    }
    let mut builder = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket");
    for name in RESPONSE_HEADERS {
        if let Some(value) = answer.headers().get(&name) {
            builder = builder.header(name, value.clone());
        }
    }
    let browser = BrowserAccess::of(&request);
    let pairing = BrowserAccess::to(target.grant);
    let upgrade = hyper::upgrade::on(&mut request);
    let state = s.clone();
    crate::supervisor::spawn("live view of a paired machine", async move {
        let (Ok(near), Ok(mut far)) = tokio::join!(upgrade, answer.upgrade()) else {
            return;
        };
        let joined = async move {
            let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(near), &mut far).await;
        };
        let paired = BrowserAccess::hold(Some(pairing), state.clone(), joined);
        BrowserAccess::hold(browser, state, paired).await;
    });
    builder
        .body(Body::empty())
        .map(Some)
        .map_err(|_| Failure::storage())
}
