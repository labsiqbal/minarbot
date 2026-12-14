//! The server's long-lived services: the turn scheduler, automation, push,
//! maintenance and the rest. Each runs as a loop that should never end. One
//! that panics is started again after a short pause; one that keeps
//! panicking stops the server with an error, so the launcher starts a fresh
//! process instead of the server running on without it.

use super::{
    activity::{Activity, ACTIVITY},
    caught,
};
use std::{future::Future, time::Duration};
use tokio::{sync::watch, task::JoinHandle, time::Instant};

/// When a panicking service is restarted, and when the server gives up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    /// The pause before the first restart; it doubles for each further panic.
    pub(crate) pause: Duration,
    /// Panics in a row after which the server stops.
    pub(crate) limit: u32,
    /// A run at least this long ends the row: the next panic counts as the first.
    pub(crate) healthy: Duration,
}

impl Default for Policy {
    /// A panic that one rare input causes costs a restart one second later. A
    /// panic that repeats on every pass panics five times in about fifteen
    /// seconds (pauses of 1, 2, 4 and 8 s), and the server then exits. A
    /// fresh process rereads the database and settles running work, which
    /// clears a fault that lives in memory; one that lives in the data
    /// repeats, and the log names the service each time. Restarts that far
    /// apart stay below the launcher's and systemd's restart limits.
    fn default() -> Self {
        Self {
            pause: Duration::from_secs(1),
            limit: 5,
            healthy: Duration::from_secs(600),
        }
    }
}

/// The running services. Start each one here; `main` stops them all.
pub(crate) struct Services {
    policy: Policy,
    tasks: Vec<JoinHandle<()>>,
    failed: watch::Sender<Option<&'static str>>,
}

impl Services {
    pub(crate) fn new(policy: Policy) -> Self {
        Self {
            policy,
            tasks: Vec::new(),
            failed: watch::Sender::new(None),
        }
    }

    /// Starts `run` as the service `name`, and starts it again from `run`
    /// when it panics. A service whose future returns has finished its work
    /// (it is not configured, for example) and is not restarted.
    pub(crate) fn start<F, R>(&mut self, name: &'static str, mut run: R)
    where
        R: FnMut() -> F + Send + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        let policy = self.policy;
        let failed = self.failed.clone();
        let task = async move {
            let mut panics = 0;
            loop {
                let started = Instant::now();
                if caught(async { run().await }).await.is_some() {
                    return;
                }
                if started.elapsed() >= policy.healthy {
                    panics = 0;
                }
                panics += 1;
                if panics >= policy.limit {
                    eprintln!(
                        "Minarbot: {name} panicked {panics} times in a row. Stopping the server so it starts again."
                    );
                    failed.send_replace(Some(name));
                    return;
                }
                let pause = policy.pause * 2u32.saturating_pow(panics - 1);
                eprintln!("Minarbot: restarting {name} in {} s.", pause.as_secs_f32());
                tokio::time::sleep(pause).await;
            }
        };
        #[allow(clippy::disallowed_methods)]
        self.tasks.push(tokio::spawn(
            ACTIVITY.scope(Activity::Task(name, None), task),
        ));
    }

    /// Waits until a service has given up, and returns its name.
    pub(crate) fn failure(&self) -> impl Future<Output = &'static str> + Send + 'static {
        let mut failed = self.failed.subscribe();
        async move {
            loop {
                if let Some(name) = *failed.borrow_and_update() {
                    return name;
                }
                if failed.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        }
    }

    /// The service that gave up, if one did.
    pub(crate) fn failed(&self) -> Option<&'static str> {
        *self.failed.borrow()
    }

    /// Stops every service.
    pub(crate) fn stop(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
