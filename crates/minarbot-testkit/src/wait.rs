//! Polling waits with informative timeouts.
//!
//! Every wait has a label and, for [`until_value`], reports the last observed
//! value on timeout, so a failing test says what it saw instead of only
//! "timed out".

use crate::{server::WAIT, Error, Result};
use std::{fmt::Debug, future::Future, time::Duration};
use tokio::time::{sleep, Instant};

/// Shortest pause between two checks of a kit wait.
pub const INTERVAL: Duration = Duration::from_millis(15);

/// Pause after a check that took `check`: at least [`INTERVAL`], and at least
/// as long as the check itself. A check that reads the server (a turn list)
/// holds its database while it runs, so polling back to back would give the
/// test most of the server's time and starve the work it waits for.
fn pause(check: Duration) -> Duration {
    check.max(INTERVAL)
}

/// Poll `check` until it returns `Some`, for up to [`WAIT`].
pub async fn until<T, F, Fut>(label: impl Into<String>, check: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<T>>>,
{
    until_within(label, WAIT, check).await
}

/// Poll `check` until it returns `Some`, for up to `limit`.
pub async fn until_within<T, F, Fut>(
    label: impl Into<String>,
    limit: Duration,
    mut check: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<T>>>,
{
    let label = label.into();
    let deadline = Instant::now() + limit;
    loop {
        let started = Instant::now();
        if let Some(value) = check().await? {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out after {limit:?} waiting for {label}").into());
        }
        sleep(pause(started.elapsed())).await;
    }
}

/// Poll `read` until `done(&value)` holds; the timeout error shows the last value.
pub async fn until_value<T, F, Fut, P>(label: impl Into<String>, mut read: F, done: P) -> Result<T>
where
    T: Debug,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
    P: Fn(&T) -> bool,
{
    let label = label.into();
    let deadline = Instant::now() + WAIT;
    loop {
        let started = Instant::now();
        let value = read().await?;
        if done(&value) {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(Error::from(format!(
                "timed out after {WAIT:?} waiting for {label}; last value: {value:?}"
            )));
        }
        sleep(pause(started.elapsed())).await;
    }
}

/// Require `check` to stay `false` for `period` (absence of an effect).
pub async fn never<F, Fut>(label: impl Into<String>, period: Duration, mut check: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let label = label.into();
    let deadline = Instant::now() + period;
    while Instant::now() < deadline {
        if check().await? {
            return Err(format!("unexpected: {label}").into());
        }
        sleep(INTERVAL).await;
    }
    Ok(())
}
