//! Answers a request whose handler panicked with a 500 in the server's usual
//! JSON error shape. The connection and every other request carry on.

use super::{
    activity::{Activity, ACTIVITY},
    INTERNAL_ERROR,
};
use axum::{
    extract::Request,
    http::{header, HeaderValue},
    response::Response,
};
use futures_util::future::{self, CatchUnwind, Either, FutureExt, Map, Ready};
use serde_json::json;
use std::{
    convert::Infallible,
    panic::AssertUnwindSafe,
    task::{Context, Poll},
};
use tokio::task::futures::TaskLocalFuture;

type Answer = fn(std::thread::Result<Result<Response, Infallible>>) -> Result<Response, Infallible>;
type Caught<F> = Map<TaskLocalFuture<Activity, CatchUnwind<AssertUnwindSafe<F>>>, Answer>;

/// The outermost layer of the router. It costs a catch per request and no
/// allocation: the method and URI it keeps for the log share the request's.
#[derive(Clone, Copy)]
pub(crate) struct CatchPanicsLayer {
    canonical: bool,
}

impl CatchPanicsLayer {
    pub(crate) fn new(canonical: bool) -> Self {
        Self { canonical }
    }
}

impl<S> tower_layer::Layer<S> for CatchPanicsLayer {
    type Service = CatchPanics<S>;

    fn layer(&self, inner: S) -> CatchPanics<S> {
        CatchPanics {
            inner,
            answer: if self.canonical { canonical } else { local },
        }
    }
}

#[derive(Clone)]
pub(crate) struct CatchPanics<S> {
    inner: S,
    answer: Answer,
}

impl<S> tower_service::Service<Request> for CatchPanics<S>
where
    S: tower_service::Service<Request, Response = Response, Error = Infallible>,
{
    type Response = Response;
    type Error = Infallible;
    type Future = Either<Caught<S::Future>, Ready<Result<Response, Infallible>>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let activity = Activity::Request(request.method().clone(), request.uri().clone());
        let inner = &mut self.inner;
        match std::panic::catch_unwind(AssertUnwindSafe(|| inner.call(request))) {
            Ok(future) => Either::Left(
                ACTIVITY
                    .scope(activity, AssertUnwindSafe(future).catch_unwind())
                    .map(self.answer),
            ),
            Err(panic) => Either::Right(future::ready((self.answer)(Err(panic)))),
        }
    }
}

fn local(
    outcome: std::thread::Result<Result<Response, Infallible>>,
) -> Result<Response, Infallible> {
    outcome.unwrap_or_else(|_| {
        let mut response = crate::local_error(500, INTERNAL_ERROR);
        crate::security_headers(&mut response);
        Ok(response)
    })
}

fn canonical(
    outcome: std::thread::Result<Result<Response, Infallible>>,
) -> Result<Response, Infallible> {
    outcome.unwrap_or_else(|_| {
        // The request ID is read inside the handler that panicked, so the
        // answer carries none, as other errors raised before it is read.
        let mut response = crate::json_response(
            500,
            json!({"ok":false,"error":{"code":"internal_error","message":INTERNAL_ERROR,"retryable":false,"requestId":""}}),
        );
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert("x-minarbot-protocol", HeaderValue::from_static("1"));
        Ok(response)
    })
}
