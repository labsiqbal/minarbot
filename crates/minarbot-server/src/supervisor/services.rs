//! The server's long-lived services: the turn scheduler, automation, push,
//! maintenance and the rest. Each runs as a loop that should never end. One
//! that panics is started again after a pause, however often it panics: the
//! server keeps answering meanwhile.

use super::{
    activity::{Activity, ACTIVITY},
    caught,
};
use std::{future::Future, time::Duration};
use tokio::{task::JoinHandle, time::Instant};

/// When a panicking service is restarted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    /// The pause before the first restart; it doubles for each further panic.
    pub(crate) pause: Duration,
    /// The longest pause between two restarts.
    pub(crate) longest: Duration,
    /// A run at least this long ends the row: the next panic counts as the first.
    pub(crate) healthy: Duration,
}

impl Default for Policy {
    /// A panic that one rare input causes costs a restart one second later. A
    /// panic that repeats on every pass comes from the data the service works
    /// through, and a fresh process would meet it again, so the server does
    /// not stop for it: every other service and every request carry on, the
    /// owner can still open and remove whatever causes it, and the service
    /// tries again once a minute and logs each panic.
    fn default() -> Self {
        Self {
            pause: Duration::from_secs(1),
            longest: Duration::from_secs(60),
            healthy: Duration::from_secs(600),
        }
    }
}

/// The running services. Start each one here; `main` stops them all.
pub(crate) struct Services {
    policy: Policy,
    tasks: Vec<JoinHandle<()>>,
}

impl Services {
    pub(crate) fn new(policy: Policy) -> Self {
        Self {
            policy,
            tasks: Vec::new(),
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
        let task = async move {
            let mut panics: u32 = 0;
            loop {
                let started = Instant::now();
                if caught(async { run().await }).await.is_some() {
                    return;
                }
                if started.elapsed() >= policy.healthy {
                    panics = 0;
                }
                let pause = policy
                    .pause
                    .saturating_mul(2u32.saturating_pow(panics))
                    .min(policy.longest);
                panics = panics.saturating_add(1);
                eprintln!("Minarbot: restarting {name} in {} s.", pause.as_secs_f32());
                tokio::time::sleep(pause).await;
            }
        };
        #[allow(clippy::disallowed_methods)]
        self.tasks.push(tokio::spawn(
            ACTIVITY.scope(Activity::Task(name, None), task),
        ));
    }

    /// Stops every service.
    pub(crate) fn stop(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
