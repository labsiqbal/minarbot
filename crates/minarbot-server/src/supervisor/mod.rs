//! Every task the server starts goes through here, so that a panic costs only
//! the request or item it hit, is logged once with what the server was doing,
//! and a long-lived service that panics is started again.
//!
//! Panics unwind. The database and the other shared locks stay usable after
//! one (`crate::sync`, `crate::db::Shared`), so stopping the whole process
//! would end every running turn of every conversation for one bad input.
#![allow(clippy::disallowed_methods)]

mod activity;
mod http;
mod services;
#[cfg(test)]
mod tests;

pub(crate) use activity::install_hook;
pub(crate) use http::CatchPanicsLayer;
pub(crate) use services::Services;

use activity::{Activity, ACTIVITY};
use futures_util::FutureExt;
use std::{future::Future, panic::AssertUnwindSafe};
use tokio::task::JoinHandle;

/// What a person sees when a panic ended their request or task.
pub(crate) const INTERNAL_ERROR: &str = "Minarbot ran into an internal error.";

/// Spawns a task that does one job and ends: a request's follow-up, a
/// connection, a download. A panic in it is logged as `what`; whoever awaits
/// the handle gets it as a `JoinError`. A job whose item must not stay
/// unfinished catches the panic with [`caught`]. Long-lived loops run as
/// [`Services`] instead, which restart them.
pub(crate) fn spawn<F>(what: &'static str, future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    launch(
        &tokio::runtime::Handle::current(),
        Activity::Task(what, None),
        future,
    )
}

/// [`spawn`] for a job about one item, such as a turn, named in the log.
pub(crate) fn spawn_for<F>(what: &'static str, item: String, future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    launch(
        &tokio::runtime::Handle::current(),
        Activity::Task(what, Some(item)),
        future,
    )
}

/// [`spawn`] on an explicit runtime.
pub(crate) fn spawn_on<F>(
    runtime: &tokio::runtime::Handle,
    what: &'static str,
    future: F,
) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    launch(runtime, Activity::Task(what, None), future)
}

/// Futures larger than this are boxed before they are wrapped, as Tokio does
/// for the futures it spawns: wrapping one moves it, and in a debug build each
/// move of a large future costs its size in stack.
const BOX_ABOVE: usize = 2048;

fn launch<F>(
    runtime: &tokio::runtime::Handle,
    activity: Activity,
    future: F,
) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if std::mem::size_of::<F>() > BOX_ABOVE {
        runtime.spawn(ACTIVITY.scope(activity, Box::pin(future)))
    } else {
        runtime.spawn(ACTIVITY.scope(activity, future))
    }
}

/// Runs blocking work on Tokio's blocking pool, logged as `what` if it panics.
pub(crate) fn spawn_blocking<F, R>(what: &'static str, work: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    tokio::task::spawn_blocking(move || ACTIVITY.sync_scope(Activity::Task(what, None), work))
}

/// Starts an operating-system thread named `what`, which a panic log names.
pub(crate) fn thread<F, T>(
    what: &'static str,
    work: F,
) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name(what.to_owned())
        .spawn(move || ACTIVITY.sync_scope(Activity::Task(what, None), work))
}

/// Runs `future` and returns `None` if it panicked. The panic hook has
/// already logged the panic; the caller ends its item as failed and frees
/// what the item held. The future is boxed here, where it is made, so a large
/// one, such as a turn, is not copied through the stack each time a wrapper
/// moves it.
pub(crate) fn caught<F: Future>(future: F) -> impl Future<Output = Option<F::Output>> {
    AssertUnwindSafe(Box::pin(future))
        .catch_unwind()
        .map(Result::ok)
}

/// Runs `work` here and now and returns `None` if it panicked, as [`caught`]
/// does for a future. For synchronous work about one item, such as one due
/// routine, that must fail alone instead of ending the loop around it.
pub(crate) fn caught_sync<R>(work: impl FnOnce() -> R) -> Option<R> {
    std::panic::catch_unwind(AssertUnwindSafe(work)).ok()
}
