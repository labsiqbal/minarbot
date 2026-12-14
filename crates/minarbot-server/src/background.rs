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
        "database upkeep",
        crate::data::retention::run,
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

#[cfg(test)]
mod tests {
    use crate::AppState;
    use serde_json::json;
    use std::{
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc,
        },
        time::Duration,
    };

    static STATEMENTS: AtomicU64 = AtomicU64::new(0);
    const STATEMENT_STARTS: rusqlite::trace::TraceEventCodes =
        rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT;

    fn count(_: rusqlite::trace::TraceEvent<'_>) {
        STATEMENTS.fetch_add(1, Ordering::Relaxed);
    }

    /// What an idle local server may do in `IDLE`: the scheduler's timer
    /// pass once a second, a few housekeeping reads, and no announced change.
    const IDLE: Duration = Duration::from_secs(10);
    const PASSES: u64 = 11;
    const STATEMENTS_BUDGET: u64 = 400;
    /// Announcements, start-up included, past which the services are
    /// waking each other.
    const FLOOD: usize = 100;

    /// Runs every background service of a local server, as `main` starts
    /// them, on tokio's paused clock: ten seconds pass in a moment and each
    /// timer fires exactly when due, so the counts do not depend on the host.
    #[tokio::test(start_paused = true)]
    async fn an_idle_server_stays_within_its_budget() -> crate::db::Result<()> {
        let directory =
            std::env::temp_dir().join(format!("minarbot-idle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let config: crate::Config = serde_json::from_value(
            json!({"database": directory.join("idle.sqlite"), "fixedClock": 1_795_334_400_000_i64}),
        )?;
        let mut database = crate::db::open(&config.database, false, 0)?;
        crate::initialize_local(&database)?;
        // History an idle server has no reason to walk.
        database.connection.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES('agent','Agent','model','');
             WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<200)
             INSERT INTO turns(id,agent,text,reply,status,created)
               SELECT 'turn-'||i,'agent','Ask','Answer',CASE WHEN i%20=0 THEN 'interrupted' ELSE 'done' END,'2026-12-01' FROM n;",
        )?;
        database
            .connection
            .trace_v2(STATEMENT_STARTS, Some(count))?;
        let database = Arc::new(crate::db::Shared::new(database));
        let events = crate::events::Hub::new();
        events.watch(&database)?;
        let state = AppState {
            computer: Arc::new(crate::computer::Manager::new(&config)?),
            database,
            config: Arc::new(config),
            origin: "http://127.0.0.1".into(),
            auth: None,
            events,
            turns: crate::turns::Runtime::new()?,
            trial_pending: Default::default(),
        };
        let reader = crate::turns::scheduler_reader(&state)
            .map_err(|failure| failure.message)?
            .ok_or("a local server schedules turns")?;
        reader.lock().trace_v2(STATEMENT_STARTS, Some(count))?;
        let mut changes = state.events.subscribe();
        let mut flood = state.events.subscribe();
        let services = super::start(&state, Some(reader));
        let measured = async {
            // Let start-up work settle, then count.
            tokio::time::sleep(Duration::from_secs(3)).await;
            while changes.try_recv().is_ok() {}
            let passes = state.turns.passes.load(Ordering::Relaxed);
            let statements = STATEMENTS.load(Ordering::Relaxed);
            tokio::time::sleep(IDLE).await;
            let passes = state.turns.passes.load(Ordering::Relaxed) - passes;
            let statements = STATEMENTS.load(Ordering::Relaxed) - statements;
            let mut announced = 0;
            while let Ok(scope) = changes.try_recv() {
                announced += usize::from(scope == "database");
            }
            (announced, passes, statements)
        };
        // A service that answers its own announcement never lets the paused
        // clock move on, so the timers above would wait forever: fail on the
        // flood instead.
        let flooded = async {
            let mut announced = 0;
            while let Ok(scope) = flood.recv().await {
                announced += usize::from(scope == "database");
                if announced > FLOOD {
                    return;
                }
            }
            std::future::pending::<()>().await;
        };
        let outcome = tokio::select! {
            counts = measured => Some(counts),
            () = flooded => None,
        };
        services.stop();
        drop(state);
        std::fs::remove_dir_all(directory)?;
        let (announced, passes, statements) =
            outcome.ok_or("an idle server keeps announcing its own changes")?;
        assert_eq!(announced, 0, "an idle server announced changes");
        assert!(passes <= PASSES, "{passes} scheduler passes in {IDLE:?}");
        assert!(
            statements <= STATEMENTS_BUDGET,
            "{statements} statements in {IDLE:?}"
        );
        Ok(())
    }
}
