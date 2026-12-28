//! The network of a Sandboxed agent, seen from the server.
//!
//! On Linux the sandbox has a network namespace of its own, with only a
//! loopback interface. Two Unix sockets the server serves are mounted into it,
//! and the supervisor inside relays fixed loopback ports 3128 and 3129 to each
//! (see [`super::supervisor`]).
//!
//! On macOS there is no network namespace, so the server binds two ephemeral
//! loopback TCP listeners (`127.0.0.1:0`) per Sandboxed turn before generating
//! the Seatbelt profile, which permits `network-outbound` to only those two
//! TCP ports:
//!
//! - the filtering proxy the Computer desktop uses, which reaches the public
//!   internet and refuses loopback, private ranges, `.local` and tailnet names;
//! - this turn's own Minarbot endpoint, which answers only `/mcp` with the
//!   turn's bearer token and the turn's provider meter. Nothing else of the
//!   server is reachable from the sandbox.

use crate::{computer::proxy, web::Failure, AppState};
use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
    http::{header, HeaderValue},
    response::Response,
};
#[cfg(not(target_os = "macos"))]
use std::{
    fs::{self, DirBuilder},
    os::{fd::AsRawFd, unix::fs::DirBuilderExt, unix::fs::PermissionsExt},
    path::PathBuf,
};
use std::{net::SocketAddr, path::Path, sync::Arc};
use subtle::ConstantTimeEq;
#[cfg(target_os = "macos")]
use tokio::net::TcpListener;
#[cfg(not(target_os = "macos"))]
use tokio::net::UnixListener;
use tokio::sync::{watch, Semaphore};

/// Where the filtering proxy's socket is mounted inside the Linux sandbox.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) const PROXY_SOCKET: &str = "/run/minarbot/proxy.sock";
/// Where this turn's Minarbot endpoint is mounted inside the Linux sandbox.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) const MINARBOT_SOCKET: &str = "/run/minarbot/minarbot.sock";
/// The loopback port inside the Linux sandbox that relays to the proxy.
pub(crate) const PROXY_PORT: u16 = 3128;
/// The loopback port inside the Linux sandbox that relays to Minarbot.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) const MINARBOT_PORT: u16 = 3129;

/// Proxy and bypass environment variables pointing external HTTP(S) traffic at
/// `proxy_port` while keeping loopback requests (this turn's Minarbot endpoint)
/// direct. Node's built-in `fetch` reads these only with `NODE_USE_ENV_PROXY`.
pub(crate) fn environment_for_proxy(proxy_port: u16) -> Vec<(&'static str, String)> {
    let proxy = format!("http://127.0.0.1:{proxy_port}");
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

/// The Linux in-sandbox supervisor environment targeting the fixed relay port.
pub(crate) fn environment() -> Vec<(&'static str, String)> {
    environment_for_proxy(PROXY_PORT)
}

/// Rewrites `url`'s path onto `origin`.
pub(crate) fn inside_origin(origin: &str, url: &str) -> String {
    let path = url::Url::parse(url)
        .map(|url| url.path().to_owned())
        .unwrap_or_default();
    format!("{origin}{path}")
}

/// The two endpoints of one Sandboxed turn. Dropping it stops both listeners
/// and cleans up any host socket directory.
pub(crate) struct Network {
    #[cfg(not(target_os = "macos"))]
    directory: PathBuf,
    #[allow(dead_code)]
    proxy_port: u16,
    minarbot_port: u16,
    stop: watch::Sender<bool>,
}

impl Network {
    /// Serves the filtering proxy and the Minarbot endpoint of turn `turn`,
    /// whose MCP bearer token is `token`.
    pub(crate) fn start(state: &AppState, root: &Path, turn: &str, token: &str) -> Result<Self> {
        let fixture = state.computer.proxy_target.clone();
        let endpoint = Endpoint {
            state: state.clone(),
            meter: format!("/api/hub-meter/{turn}/"),
            token: token.to_owned(),
        };
        let (stop, stopped) = watch::channel(false);

        #[cfg(target_os = "macos")]
        {
            let _ = root;
            let (proxy_listener, proxy_port) = bind_loopback_tcp()?;
            let (minarbot_listener, minarbot_port) = bind_loopback_tcp()?;
            proxy::serve_tcp(
                proxy_listener,
                proxy::Policy {
                    fixture,
                    ..Default::default()
                },
                stopped.clone(),
            );
            serve_tcp(minarbot_listener, endpoint, stopped);
            Ok(Self {
                proxy_port,
                minarbot_port,
                stop,
            })
        }

        #[cfg(not(target_os = "macos"))]
        {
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
            let network = Self {
                directory,
                proxy_port: PROXY_PORT,
                minarbot_port: MINARBOT_PORT,
                stop,
            };
            let (proxy, minarbot) = network.listen().map_err(|_| Failure::storage())?;
            proxy::serve(proxy, fixture, stopped.clone());
            serve_unix(minarbot, endpoint, stopped);
            Ok(network)
        }
    }

    #[cfg(not(target_os = "macos"))]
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

    /// Each socket on the host and where it is mounted in the Linux sandbox.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn mounts(&self) -> [(PathBuf, &'static str); 2] {
        [
            (self.directory.join("proxy.sock"), PROXY_SOCKET),
            (self.directory.join("minarbot.sock"), MINARBOT_SOCKET),
        ]
    }

    /// The loopback port serving this turn's filtering HTTP(S) proxy.
    #[allow(dead_code)]
    pub(crate) fn proxy_port(&self) -> u16 {
        self.proxy_port
    }

    /// The loopback port serving this turn's Minarbot endpoint (`/mcp` and meter).
    #[allow(dead_code)]
    pub(crate) fn minarbot_port(&self) -> u16 {
        self.minarbot_port
    }

    /// Minarbot's origin as the engine inside this sandbox reaches it.
    pub(crate) fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.minarbot_port)
    }

    /// Rewrites a server URL onto this turn's sandbox Minarbot origin.
    pub(crate) fn inside(&self, url: &str) -> String {
        inside_origin(&self.origin(), url)
    }

    /// Proxy and bypass environment variables for this turn's sandbox.
    #[allow(dead_code)]
    pub(crate) fn environment(&self) -> Vec<(&'static str, String)> {
        environment_for_proxy(self.proxy_port)
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

#[cfg(target_os = "macos")]
fn bind_loopback_tcp() -> Result<(TcpListener, u16)> {
    let std_listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|_| Failure::storage())?;
    std_listener
        .set_nonblocking(true)
        .map_err(|_| Failure::storage())?;
    let port = std_listener
        .local_addr()
        .map_err(|_| Failure::storage())?
        .port();
    let listener = TcpListener::from_std(std_listener).map_err(|_| Failure::storage())?;
    Ok((listener, port))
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
            // The endpoint is the turn's own: requests carry the server's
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

#[cfg(not(target_os = "macos"))]
fn serve_unix(listener: UnixListener, endpoint: Endpoint, mut stop: watch::Receiver<bool>) {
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
            serve_connection(socket, &endpoint, &slots, &stop);
        }
    });
}

#[cfg(target_os = "macos")]
fn serve_tcp(listener: TcpListener, endpoint: Endpoint, mut stop: watch::Receiver<bool>) {
    crate::supervisor::spawn("sandbox endpoint", async move {
        let endpoint = Arc::new(endpoint);
        let slots = Arc::new(Semaphore::new(64));
        loop {
            let socket = tokio::select! {
                _ = stop.changed() => break,
                accepted = listener.accept() => match accepted {
                    Ok((socket, peer)) if peer.ip().is_loopback() => socket,
                    Ok(_) => continue,
                    Err(_) => break,
                },
            };
            serve_connection(socket, &endpoint, &slots, &stop);
        }
    });
}

fn serve_connection<S>(
    socket: S,
    endpoint: &Arc<Endpoint>,
    slots: &Arc<Semaphore>,
    stop: &watch::Receiver<bool>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let Ok(slot) = slots.clone().try_acquire_owned() else {
        return;
    };
    let endpoint = endpoint.clone();
    let mut stopped = stop.clone();
    crate::supervisor::spawn("sandbox endpoint", async move {
        let _slot = slot;
        let service = hyper::service::service_fn(move |request: hyper::Request<_>| {
            let endpoint = endpoint.clone();
            async move {
                Ok::<_, std::convert::Infallible>(endpoint.answer(request.map(Body::new)).await)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_ports_produce_exact_origin_and_proxy_environment() {
        let origin = "http://127.0.0.1:49291";
        assert_eq!(
            inside_origin(origin, "http://127.0.0.1:4317/mcp"),
            "http://127.0.0.1:49291/mcp"
        );
        assert_eq!(
            inside_origin(origin, "http://127.0.0.1:4317/api/hub-meter/t1/sec"),
            "http://127.0.0.1:49291/api/hub-meter/t1/sec"
        );

        let env: std::collections::HashMap<_, _> =
            environment_for_proxy(49290).into_iter().collect();
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            assert_eq!(
                env.get(key).map(String::as_str),
                Some("http://127.0.0.1:49290")
            );
        }
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("localhost,127.0.0.1,::1")
        );
        assert_eq!(
            env.get("no_proxy").map(String::as_str),
            Some("localhost,127.0.0.1,::1")
        );
        assert_eq!(env.get("NODE_USE_ENV_PROXY").map(String::as_str), Some("1"));
    }
}
