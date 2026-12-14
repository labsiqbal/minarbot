//! Requests to Minarbot that always end: with an answer, or with an error
//! once the server or the link stops answering for longer than the kind of
//! request allows. A slow link is not a failure; silence is.
//!
//! Every answer also names the client build the server serves, so a tab
//! opened before an update learns about it (see `session`).

use std::{cell::Cell, rc::Rc};

use leptos::prelude::window;
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, AbortSignal, RequestInit, Response};

mod routes;

pub(crate) use routes::{BACKUP, DICTATION_SECONDS};

/// How long a kind of request may stay silent, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Limit {
    /// Until the answer starts: the server's work and one round trip.
    pub start: u32,
    /// Between two parts of the answer once it has started.
    pub idle: u32,
    /// Whether the limit follows how busy the server is, see `patience`.
    /// Limits of slow work (`routes`) do not.
    pub stretches: bool,
}

/// Reads, polls included, of routes the server answers from its database,
/// so ten seconds without a start means it or the link is stuck. Routes
/// that do slower work on purpose get their own limit from `routes`.
pub(crate) const READ: Limit = Limit {
    start: 10_000,
    idle: 15_000,
    stretches: true,
};

/// Changes, such as saving settings: the server stores them before it
/// answers, which can wait behind other writes.
pub(crate) const WRITE: Limit = Limit {
    start: 20_000,
    idle: 15_000,
    stretches: true,
};

/// Sending `bytes` of a file. The browser does not report upload progress,
/// so the start limit allows for a link of 128 kbit/s.
pub(crate) fn upload(bytes: f64) -> Limit {
    Limit {
        start: WRITE.start + (bytes / 16.0).min(f64::from(u32::MAX / 2)) as u32,
        ..WRITE
    }
}

/// Dictating a recording of `bytes`: sending it, then the time the server
/// allows dictation (`routes::DICTATION_SECONDS`).
pub(crate) fn dictation(bytes: f64) -> Limit {
    Limit {
        start: upload(bytes).start.saturating_add(DICTATION_SECONDS * 1000),
        stretches: false,
        ..WRITE
    }
}

/// Why a request ended without an answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Lost {
    /// The connection failed, or the caller gave up on the request.
    Connection,
    /// Nothing arrived within the request's limit.
    Late,
}

/// The message for a request that ended without an answer.
pub(crate) fn message(lost: Lost) -> &'static str {
    match lost {
        Lost::Connection => "Minarbot connection lost. Try again.",
        Lost::Late => "Minarbot did not answer in time. Try again.",
    }
}

/// A finished answer: its status and whole body.
pub(crate) struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Answer {
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

thread_local! {
    /// Changes on their way to the server: a reload now could lose one.
    static WRITES: Cell<u32> = const { Cell::new(0) };
    /// How many times its limit each plain read or write may take, see
    /// `patience`.
    static PATIENCE: Cell<u32> = const { Cell::new(1) };
}

/// The most a request's limit is stretched on a slow server.
const MOST_PATIENCE: u32 = 4;

/// The next stretch of the plain limits (`READ`, `WRITE`, `upload`) after
/// such a request ended. One that ran out of time doubles it, so a server
/// that is busy but working still answers the retry; an answer that started
/// within the plain limit returns it to one, so a stuck link is noticed
/// quickly again. Requests with a limit of their own (`routes`) neither
/// stretch nor are stretched: one slow piece of work leaves the limits of
/// every other request alone.
fn patience(current: u32, late: bool, started_in_limit: bool) -> u32 {
    if late {
        current.saturating_mul(2).min(MOST_PATIENCE)
    } else if started_in_limit {
        1
    } else {
        current
    }
}

impl Limit {
    fn stretched(self, by: u32) -> Self {
        if !self.stretches {
            return self;
        }
        Self {
            start: self.start.saturating_mul(by),
            idle: self.idle.saturating_mul(by),
            ..self
        }
    }

    /// The longer of the caller's limit and the route's own, which never
    /// stretches.
    fn at_least(self, route: Option<Self>) -> Self {
        match route {
            Some(route) => Self {
                start: self.start.max(route.start),
                idle: self.idle.max(route.idle),
                stretches: false,
            },
            None => self,
        }
    }
}

/// The route's own limit, for work the server does slowly on purpose.
fn route_limit(request: &web_sys::Request) -> Option<Limit> {
    let url = web_sys::Url::new(&request.url()).ok()?;
    routes::of(&request.method(), &url.pathname(), &url.search())
}

/// Whether a change is on its way to the server.
pub(crate) fn writing() -> bool {
    WRITES.get() > 0
}

struct Writing;

impl Writing {
    fn start(method: &str) -> Option<Self> {
        (!matches!(method, "GET" | "HEAD")).then(|| {
            WRITES.set(WRITES.get() + 1);
            Self
        })
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITES.set(WRITES.get().saturating_sub(1));
    }
}

/// Aborts its request when its time runs out or when the caller's signal
/// aborts, whichever comes first.
struct Deadline {
    controller: AbortController,
    late: Rc<Cell<bool>>,
    stretches: bool,
    timer: Cell<i32>,
    fire: Closure<dyn FnMut()>,
    outer: Option<(AbortSignal, Closure<dyn FnMut()>)>,
}

impl Deadline {
    fn new(outer: Option<&AbortSignal>, stretches: bool) -> Option<Self> {
        let controller = AbortController::new().ok()?;
        let late = Rc::new(Cell::new(false));
        let fire = {
            let (controller, late) = (controller.clone(), late.clone());
            Closure::<dyn FnMut()>::new(move || {
                late.set(true);
                controller.abort();
            })
        };
        let outer = outer.map(|signal| {
            let inner = controller.clone();
            let abort = Closure::<dyn FnMut()>::new(move || inner.abort());
            if signal.aborted() {
                controller.abort();
            }
            let _ =
                signal.add_event_listener_with_callback("abort", abort.as_ref().unchecked_ref());
            (signal.clone(), abort)
        });
        Some(Self {
            controller,
            late,
            stretches,
            timer: Cell::new(0),
            fire,
            outer,
        })
    }

    /// Restarts the time left at `milliseconds`.
    fn arm(&self, milliseconds: u32) {
        let window = window();
        window.clear_timeout_with_handle(self.timer.get());
        let timer = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                self.fire.as_ref().unchecked_ref(),
                i32::try_from(milliseconds).unwrap_or(i32::MAX),
            )
            .unwrap_or_default();
        self.timer.set(timer);
    }

    /// Why the request ended, noting a late plain one in `PATIENCE`.
    fn ended(&self) -> Lost {
        if self.late.get() {
            if self.stretches {
                PATIENCE.set(patience(PATIENCE.get(), true, false));
            }
            Lost::Late
        } else {
            Lost::Connection
        }
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        window().clear_timeout_with_handle(self.timer.get());
        if let Some((signal, abort)) = &self.outer {
            let _ =
                signal.remove_event_listener_with_callback("abort", abort.as_ref().unchecked_ref());
        }
    }
}

/// Sends `request` and reads its whole answer within `limit`, or the
/// route's own limit when that is longer (`routes`). `outer` aborts it
/// early, as leaving a screen does.
pub(crate) async fn send(
    request: impl Into<web_sys::Request>,
    limit: Limit,
    outer: Option<&AbortSignal>,
) -> Result<Answer, Lost> {
    let request: web_sys::Request = request.into();
    let _writing = Writing::start(&request.method());
    let base = limit.at_least(route_limit(&request));
    let limit = base.stretched(PATIENCE.get());
    let deadline = Deadline::new(outer, base.stretches).ok_or(Lost::Connection)?;
    let init = RequestInit::new();
    init.set_signal(Some(&deadline.controller.signal()));
    let request = web_sys::Request::new_with_request_and_init(&request, &init)
        .map_err(|_| Lost::Connection)?;
    deadline.arm(limit.start);
    let began = js_sys::Date::now();
    let response = JsFuture::from(window().fetch_with_request(&request))
        .await
        .ok()
        .and_then(|value| value.dyn_into::<Response>().ok())
        .ok_or_else(|| deadline.ended())?;
    if base.stretches {
        let started_in_limit = js_sys::Date::now() - began <= f64::from(base.start);
        PATIENCE.set(patience(PATIENCE.get(), false, started_in_limit));
    }
    let headers = response.headers();
    if let Ok(Some(build)) = headers.get("minarbot-client") {
        crate::session::server_build(&build);
    }
    let mut body = Vec::new();
    if let Some(stream) = response.body() {
        let reader = stream
            .get_reader()
            .dyn_into::<web_sys::ReadableStreamDefaultReader>()
            .map_err(|_| Lost::Connection)?;
        loop {
            deadline.arm(limit.idle);
            let part = JsFuture::from(reader.read())
                .await
                .map_err(|_| deadline.ended())?;
            if js_sys::Reflect::get(&part, &JsValue::from_str("done"))
                .ok()
                .and_then(|done| done.as_bool())
                .unwrap_or(true)
            {
                break;
            }
            let value = js_sys::Reflect::get(&part, &JsValue::from_str("value"))
                .map_err(|_| Lost::Connection)?;
            body.extend(js_sys::Uint8Array::new(&value).to_vec());
        }
    }
    Ok(Answer {
        status: response.status(),
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_request_stretches_the_next_limits_until_answers_come_quickly() {
        let mut current = 1;
        for expected in [2, 4, 4] {
            current = patience(current, true, false);
            assert_eq!(current, expected);
        }
        assert_eq!(patience(current, false, false), 4);
        assert_eq!(patience(current, false, true), 1);
        assert_eq!(
            READ.stretched(current),
            Limit {
                start: 40_000,
                idle: 60_000,
                stretches: true
            }
        );
    }

    #[test]
    fn a_slow_route_keeps_its_own_limit_and_never_stretches() {
        let route = Some(routes::GIT);
        assert_eq!(READ.at_least(route), routes::GIT);
        assert_eq!(routes::GIT.stretched(MOST_PATIENCE), routes::GIT);
        assert_eq!(WRITE.at_least(None), WRITE);
        let big = upload(16_000_000.0);
        assert_eq!(big.at_least(Some(routes::SEND)).start, big.start);
        assert!(!big.at_least(Some(routes::SEND)).stretches);
        assert_eq!(dictation(0.0).start, WRITE.start + DICTATION_SECONDS * 1000);
    }
}
