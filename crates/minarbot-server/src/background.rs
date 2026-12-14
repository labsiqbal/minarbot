//! Every long-lived service of the server, started in one place so each runs
//! under the supervisor: a panic restarts it, and one that keeps panicking
//! stops the server.

use crate::{supervisor::Services, AppState};
use std::time::Duration;

/// Starts the services. `scheduler` is the turn scheduler's read connection,
/// opened beforehand so a server that cannot open it does not start.
pub(crate) fn start(state: &AppState, scheduler: Option<crate::turns::Reader>) -> Services {
    let mut services = Services::new(Default::default());
    if let Some(reader) = scheduler {
        let state = state.clone();
        services.start("turn scheduler", move || {
            crate::turns::schedule_loop(state.clone(), reader.clone())
        });
    }
    if state.auth.is_none()
        && (!state.config.harness.test_mode || state.config.test_memory_extraction)
    {
        let state = state.clone();
        services.start("memory worker", move || {
            crate::turns::memory_worker::run(state.clone())
        });
    }
    start_each(&mut services, state, "automation", crate::automation::run);
    start_each(&mut services, state, "push delivery", crate::push::run);
    start_each(
        &mut services,
        state,
        "remote agents",
        crate::computer::remote::worker,
    );
    start_each(
        &mut services,
        state,
        "Browser panel reaper",
        crate::computer::reap_browsers,
    );
    start_each(
        &mut services,
        state,
        "hub connection",
        crate::computer::hub::maintenance,
    );
    start_each(
        &mut services,
        state,
        "machine health",
        crate::computer::machine_health,
    );
    start_each(&mut services, state, "computers", crate::computer::desktops);
    start_each(
        &mut services,
        state,
        "conversation maintenance",
        crate::data::maintenance,
    );
    start_each(
        &mut services,
        state,
        "project indexing",
        crate::mcp::codegraph::run,
    );
    start_each(
        &mut services,
        state,
        "update trial",
        crate::updates::watch_trial,
    );
    start_each(
        &mut services,
        state,
        "mail delivery",
        crate::connectors::mail::run,
    );
    start_each(&mut services, state, "device maintenance", maintain_devices);
    services
}

fn start_each<R, F>(services: &mut Services, state: &AppState, name: &'static str, run: R)
where
    R: Fn(AppState) -> F + Send + 'static,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let state = state.clone();
    services.start(name, move || run(state.clone()));
}

/// Retries hosted logouts and settles paired devices every 30 seconds.
async fn maintain_devices(state: AppState) {
    let mut timer = tokio::time::interval(Duration::from_secs(30));
    loop {
        timer.tick().await;
        if let Some(auth) = &state.auth {
            let _ = auth.retry_logouts(&state.database).await;
        }
        let _ = crate::computer::devices::maintain(&state);
    }
}
