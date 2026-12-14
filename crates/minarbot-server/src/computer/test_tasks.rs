//! Tasks that Computer tests start the way the server does.

use crate::{supervisor::spawn, AppState};
use tokio::task::JoinHandle;

/// Every Computer maintenance loop, and the startup setup when it applies.
pub(crate) fn maintenance(state: &AppState) -> Vec<JoinHandle<()>> {
    let fixture = "test fixture";
    [
        spawn(fixture, super::remote::worker(state.clone())),
        spawn(fixture, super::reap_browsers(state.clone())),
        spawn(fixture, super::hub::maintenance(state.clone())),
        spawn(fixture, super::machine_health(state.clone())),
        spawn(fixture, super::desktops(state.clone())),
    ]
    .into_iter()
    .chain(super::begin_setup(state))
    .collect()
}

/// Serves `router` on `listener` until the test ends.
pub(crate) fn serve(
    listener: tokio::net::TcpListener,
    router: axum::Router,
) -> JoinHandle<std::io::Result<()>> {
    spawn("test fixture", async move {
        axum::serve(listener, router).await
    })
}
