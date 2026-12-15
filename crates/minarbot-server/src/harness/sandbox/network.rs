//! The network of a Sandboxed agent, seen from the server.
//!
//! The sandbox has a network namespace of its own, with only a loopback
//! interface. Two Unix sockets the server serves are mounted into it, and the
//! supervisor inside relays a loopback port to each (see [`super::supervisor`]):
//!
//! - the filtering proxy the Computer desktop uses, which reaches the public
//!   internet and nothing on this machine or its private networks;
//! - this turn's own Minarbot endpoint, which answers only `/mcp` with the
//!   turn's token and the turn's provider meter. Nothing else of the server is
//!   reachable from the sandbox.

use crate::{computer::proxy, web::Failure, AppState};
use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
    http::{header, HeaderValue},
    response::Response,
};
use std::{
    fs::{self, DirBuilder},
    net::SocketAddr,
    os::{fd::AsRawFd, unix::fs::DirBuilderExt, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use subtle::ConstantTimeEq;
use tokio::{
    net::UnixListener,
    sync::{watch, Semaphore},
};

/// Where the filtering proxy's socket is mounted inside the sandbox.
pub(crate) const PROXY_SOCKET: &str = "/run/minarbot/proxy.sock";
/// Where this turn's Minarbot endpoint is mounted inside the sandbox.
pub(crate) const MINARBOT_SOCKET: &str = "/run/minarbot/minarbot.sock";
/// The loopback port inside the sandbox that relays to the proxy.
pub(crate) const PROXY_PORT: u16 = 3128;
/// The loopback port inside the sandbox that relays to Minarbot.
pub(crate) const MINARBOT_PORT: u16 = 3129;
/// Minarbot's address as the engine inside the sandbox sees it.
pub(crate) const ORIGIN: &str = "http://127.0.0.1:3129";

/// The environment that sends every program in the sandbox through the
/// proxy, except for its own loopback: the relay to Minarbot and servers the
/// agent starts. Node's built-in `fetch` reads these only with
/// `NODE_USE_ENV_PROXY`.
pub(crate) fn environment() -> Vec<(&'static str, String)> {
    let proxy = format!("http://127.0.0.1:{PROXY_PORT}");
    let local = "localhost,127.0.0.1,::1".to_owned();
    let mut values = Vec::new();
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        values.push((name, proxy.clone()));
    }
    values.push(("NO_PROXY", local.clone()));
    values.push(("no_proxy", local));
    values.push(("NODE_USE_ENV_PROXY", "1".to_owned()));
    values
}

/// A URL of the server as the sandbox reaches it: `url`'s path on [`ORIGIN`].
pub(crate) fn inside(url: &str) -> String {
    let path = url::Url::parse(url)
        .map(|url| url.path().to_owned())
        .unwrap_or_default();
    format!("{ORIGIN}{path}")
}

/// The two sockets of one Sandboxed launch. Dropping it stops both and
/// removes them.
pub(crate) struct Network {
    directory: PathBuf,
    stop: watch::Sender<bool>,
}

impl Network {
    /// Serves the proxy and the Minarbot endpoint of turn `turn`, whose MCP
    /// token is `token`, in a new private folder under `root`.
    pub(crate) fn start(state: &AppState, root: &Path, turn: &str, token: &str) -> Result<Self> {
        // A server that stopped without removing it sweeps it at its next start.
        let directory = root.join(format!(
            "{}{}",
            crate::harness::config::NETWORK_PREFIX,
            uuid::Uuid::new_v4()
        ));
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| Failure::storage())?;
        let (stop, stopped) = watch::channel(false);
        let network = Self { directory, stop };
        let (proxy, minarbot) = network.listen().map_err(|_| Failure::storage())?;
        proxy::serve(proxy, None, stopped.clone());
        serve(
            minarbot,
            Endpoint {
                state: state.clone(),
                meter: format!("/api/hub-meter/{turn}/"),
                token: token.to_owned(),
            },
            stopped,
        );
        Ok(network)
    }

    fn listen(&self) -> std::io::Result<(UnixListener, UnixListener)> {
        // A socket path is at most 107 bytes; the folder's descriptor keeps
        // it short however deep the data folder is.
        let folder = fs::File::open(&self.directory)?;
        let bind = |name: &str| {
            let listener =
                UnixListener::bind(format!("/proc/self/fd/{}/{name}", folder.as_raw_fd()))?;
            fs::set_permissions(self.directory.join(name), fs::Permissions::from_mode(0o600))?;
            Ok::<_, std::io::Error>(listener)
        };
        Ok((bind("proxy.sock")?, bind("minarbot.sock")?))
    }

    /// Each socket on the host and where it is mounted in the sandbox.
    pub(crate) fn mounts(&self) -> [(PathBuf, &'static str); 2] {
        [
            (self.directory.join("proxy.sock"), PROXY_SOCKET),
            (self.directory.join("minarbot.sock"), MINARBOT_SOCKET),
        ]
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        let _ = fs::remove_dir_all(&self.directory);
    }
}

type Result<T> = std::result::Result<T, Failure>;

/// What one turn's Minarbot endpoint answers.
#[derive(Clone)]
struct Endpoint {
    state: AppState,
    /// The path prefix of this turn's provider meter.
    meter: String,
    token: String,
}

impl Endpoint {
    async fn answer(&self, mut request: Request) -> Response {
        let path = request.uri().path().to_owned();
        let failure = |failure: Failure| crate::local_error(failure.status, &failure.message);
        if path == "/mcp" {
            let bearer = request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .unwrap_or("");
            if self.token.is_empty() || !bool::from(bearer.as_bytes().ct_eq(self.token.as_bytes()))
            {
                return crate::local_error(401, "MCP authorization failed.");
            }
            // The socket is the turn's own: requests carry the server's
            // address, as a local engine's do.
            let host = url::Url::parse(&self.state.origin)
                .ok()
                .and_then(|origin| {
                    let host = origin.host_str()?.to_owned();
                    Some(
                        origin
                            .port()
                            .map_or(host.clone(), |port| format!("{host}:{port}")),
                    )
                })
                .and_then(|host| HeaderValue::from_str(&host).ok());
            let headers = request.headers_mut();
            headers.remove(header::ORIGIN);
            if let Some(host) = host {
                headers.insert(header::HOST, host);
            }
            return crate::mcp::server::rpc(&self.state, request)
                .await
                .unwrap_or_else(failure);
        }
        if path.starts_with(&self.meter) {
            // The meter serves local engines only; the sandbox is one.
            request
                .extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 0))));
            return crate::hub::meter::forward(&self.state, request)
                .await
                .unwrap_or_else(failure);
        }
        crate::local_error(404, "Not found.")
    }
}

fn serve(listener: UnixListener, endpoint: Endpoint, mut stop: watch::Receiver<bool>) {
    crate::supervisor::spawn("sandbox endpoint", async move {
        let endpoint = Arc::new(endpoint);
        let slots = Arc::new(Semaphore::new(64));
        loop {
            let socket = tokio::select! {
                _ = stop.changed() => break,
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => socket,
                    Err(_) => break,
                },
            };
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let endpoint = endpoint.clone();
            let mut stopped = stop.clone();
            crate::supervisor::spawn("sandbox endpoint", async move {
                let _slot = slot;
                let service = hyper::service::service_fn(move |request: hyper::Request<_>| {
                    let endpoint = endpoint.clone();
                    async move {
                        Ok::<_, std::convert::Infallible>(
                            endpoint.answer(request.map(Body::new)).await,
                        )
                    }
                });
                let connection = hyper::server::conn::http1::Builder::new()
                    .max_buf_size(16384)
                    .serve_connection(hyper_util::rt::TokioIo::new(socket), service);
                tokio::select! {
                    _ = stopped.changed() => {},
                    _ = connection => {},
                }
            });
        }
    });
}
