use super::sync::{self, Answer};
use super::*;

impl sync::Row for Turn {
    fn id(&self) -> &str {
        &self.id
    }
    fn seq(&self) -> u64 {
        self.seq
    }
    fn kept(&self) -> bool {
        self.history_page == Some(0)
    }
}

/// What the conversation stream and the page reads share while a
/// conversation is open.
#[derive(Clone, Copy)]
pub(super) struct Feed {
    /// The cursor `chat.latest` was read at; `None` reads the page whole.
    cursor: StoredValue<Option<String>>,
    /// The stream is open and announces every change: no read waits on a
    /// timer.
    live: StoredValue<bool>,
    /// Reads for the screen as it is now.
    reader: StoredValue<Option<Reader>>,
}

impl Feed {
    pub(super) fn new() -> Self {
        Self {
            cursor: StoredValue::new(None),
            live: StoredValue::new(false),
            reader: StoredValue::new(None),
        }
    }

    /// The stream announced the conversation at `cursor`: read what the page
    /// misses.
    fn announced(self, cursor: &str) {
        let behind = self
            .cursor
            .try_with_value(|applied| sync::behind(applied.as_deref(), cursor));
        if behind == Some(true) {
            self.wake();
        }
    }

    fn connected(self, live: bool) {
        if self
            .live
            .try_update_value(|was| std::mem::replace(was, live))
            == Some(true)
            && !live
        {
            // Changes are no longer announced: reads go back to a timer.
            self.wake();
        }
    }

    fn wake(self) {
        if let Some(Some(reader)) = self.reader.try_get_value() {
            reader.wake();
        }
    }
}

#[derive(Default)]
struct Reading {
    busy: bool,
    /// A change arrived during the read in flight.
    again: bool,
    failures: u32,
    /// Counts reads, so a timer set before a read does not start another.
    ticket: u64,
}

impl Reading {
    /// Marks a read in flight, or records that another must follow it once
    /// the current read finishes.
    fn begin(&mut self) -> bool {
        if self.busy {
            self.again = true;
            false
        } else {
            self.busy = true;
            self.ticket += 1;
            true
        }
    }

    /// Finishes the in-flight read and returns `(run_again, ticket, failures)`.
    fn finish(&mut self, ok: bool) -> (bool, u64, u32) {
        self.busy = false;
        self.failures = if ok { 0 } else { (self.failures + 1).min(5) };
        (std::mem::take(&mut self.again), self.ticket, self.failures)
    }
}

/// Runs one turns-then-dispatch read cycle so active runs are never read
/// before the turns page they accompany, and drops stale-epoch results.
async fn read_cycle<Turns, TurnsFut, Dispatch, DispatchFut>(
    current: impl Fn() -> bool,
    read_turns: Turns,
    read_dispatch: Dispatch,
) -> Result<bool, ()>
where
    Turns: FnOnce() -> TurnsFut,
    TurnsFut: std::future::Future<Output = Result<(bool, bool), ()>>,
    Dispatch: FnOnce() -> DispatchFut,
    DispatchFut: std::future::Future<Output = Result<bool, ()>>,
{
    let (working, latest_ok) = read_turns().await?;
    if !current() {
        return Ok(false);
    }
    let active = read_dispatch().await?;
    if !current() {
        return Ok(false);
    }
    if !latest_ok {
        return Err(());
    }
    Ok(working || active)
}

/// Reads the conversation for one screen state (`epoch` of `generation`).
#[derive(Clone, Copy)]
pub(super) struct Reader {
    chat: Chat,
    snapshots: StoredValue<HashMap<String, Partial>>,
    feed: Feed,
    generation: RwSignal<u64>,
    epoch: u64,
    abort: StoredValue<Option<web_sys::AbortController>, LocalStorage>,
    reading: StoredValue<Reading>,
}

/// Reads the conversation now and again on each change the stream
/// announces. While the stream is down, and after a failed read, reads
/// follow a timer.
pub(super) fn polling(
    chat: Chat,
    snapshots: StoredValue<HashMap<String, Partial>>,
    feed: Feed,
    generation: RwSignal<u64>,
    epoch: u64,
    abort: StoredValue<Option<web_sys::AbortController>, LocalStorage>,
) {
    let reader = Reader {
        chat,
        snapshots,
        feed,
        generation,
        epoch,
        abort,
        reading: StoredValue::new(Reading::default()),
    };
    feed.reader.set_value(Some(reader));
    reader.wake();
}

impl Reader {
    fn current(self) -> bool {
        self.generation.try_get_untracked() == Some(self.epoch)
    }

    fn wake(self) {
        if !self.current() || document().hidden() {
            return;
        }
        let start = self.reading.try_update_value(Reading::begin);
        if start == Some(true) {
            leptos::task::spawn_local(self.run());
        }
    }

    async fn run(self) {
        let read = self.read().await;
        if !self.current() {
            return;
        }
        let Some((again, ticket, failures)) = self
            .reading
            .try_update_value(|reading| reading.finish(read.is_ok()))
        else {
            return;
        };
        if again {
            self.wake();
            return;
        }
        let delay = match read {
            Err(()) => Duration::from_millis(crate::connection_ui::backoff(1200, failures)),
            // The stream announces the next change.
            Ok(_) if self.feed.live.try_get_value() == Some(true) => return,
            Ok(true) => Duration::from_millis(400),
            Ok(false) => Duration::from_millis(1200),
        };
        set_timeout(
            move || {
                if self.reading.try_with_value(|reading| reading.ticket) == Some(ticket) {
                    self.wake();
                }
            },
            delay,
        );
    }

    /// The latest page, from the cursor it was last read at.
    async fn latest(self, signal: Option<&web_sys::AbortSignal>) -> Result<Vec<Turn>, ApiError> {
        let after = self
            .feed
            .cursor
            .try_get_value()
            .flatten()
            .unwrap_or_default();
        let path = format!("{}/turns?after={after}", self.chat.base());
        let answer = get_with_signal::<Answer<Turn>>(&path, signal).await?;
        let (rows, cursor) = self
            .chat
            .latest
            .with_untracked(|latest| sync::apply(latest, answer));
        if self.current() {
            self.feed.cursor.set_value(cursor);
            if self.chat.latest.with_untracked(|old| *old != rows) {
                self.chat.latest.set(rows.clone());
                self.chat.changed.update(|count| *count += 1);
            }
        }
        Ok(rows)
    }

    /// Reads the active runs after the turns page so `chat.active` is never
    /// older than the page shown with it.
    async fn dispatch(self, signal: Option<&web_sys::AbortSignal>) -> Result<bool, ()> {
        let path = format!("{}/dispatch", self.chat.base());
        let result = get_with_signal::<Vec<Dispatch>>(&path, signal).await;
        if !self.current() {
            return Ok(false);
        }
        let Ok(active) = result else {
            return Err(());
        };
        let running = !active.is_empty();
        if self.chat.active.with_untracked(|old| *old != active) {
            self.chat.active.set(active);
        }
        Ok(running)
    }

    /// One read of what the screen shows. `Ok(true)` while a turn works.
    async fn read(self) -> Result<bool, ()> {
        let chat = self.chat;
        let base = chat.base();
        let focus = chat.focus.get_untracked();
        let before = chat.history.with_untracked(|pages| pages.last().copied());
        let signal = self
            .abort
            .with_value(|controller| controller.as_ref().map(web_sys::AbortController::signal));
        read_cycle(
            || self.current(),
            || async {
                let mut latest_ok = true;
                let result = if protocol::id(&focus) || before.is_some() {
                    let path = if protocol::id(&focus) {
                        format!("{base}/turns?focus={focus}")
                    } else {
                        format!("{base}/turns?before={}", before.unwrap_or_default())
                    };
                    let page = get_with_signal::<Vec<Turn>>(&path, signal.as_ref()).await;
                    if page.is_ok() && self.current() {
                        // The latest page still decides what is new and running.
                        latest_ok = self.latest(signal.as_ref()).await.is_ok();
                    }
                    page
                } else {
                    let page = self.latest(signal.as_ref()).await;
                    if let Ok(page) = &page {
                        if chat.optimistic.with_untracked(|pending| {
                            pending
                                .iter()
                                .any(|turn| page.iter().any(|row| row.id == turn.id))
                        }) {
                            chat.optimistic.update(|pending| {
                                pending.retain(|turn| !page.iter().any(|row| row.id == turn.id))
                            });
                        }
                    }
                    page
                };
                if !self.current() {
                    return Ok((false, true));
                }
                match result {
                    Ok(mut rows) => {
                        self.snapshots.update_value(|snapshots| {
                            for turn in &mut rows {
                                if turn.status == "running" {
                                    if let Some(incoming) = snapshots.get(&turn.id) {
                                        turn.partial = Some(protocol::newest(
                                            turn.partial.take(),
                                            incoming.clone(),
                                        ));
                                    }
                                } else if turn.status != "queued" {
                                    snapshots.remove(&turn.id);
                                }
                            }
                        });
                        if !chat.busy.get_untracked()
                            && chat.pending.with_untracked(|pending| {
                                pending.as_ref().is_some_and(|pending| {
                                    rows.iter().any(|turn| turn.id == pending.command.id)
                                })
                            })
                        {
                            chat.finish();
                        }
                        if !chat.busy.get_untracked()
                            && saved(&chat.key("mcp-app-send"))
                                .and_then(|raw| {
                                    protocol::restore(
                                        &raw,
                                        chat.config.with_value(|config| config.channel),
                                    )
                                })
                                .is_some_and(|command| {
                                    rows.iter().any(|turn| turn.id == command.id)
                                })
                        {
                            let _ = remove(&chat.key("mcp-app-send"));
                        }
                        let working = rows.iter().any(Turn::active)
                            || chat.pending.with_untracked(Option::is_some);
                        if chat.turns.with_untracked(|old| old.as_ref() != Some(&rows)) {
                            chat.turns.set(Some(rows));
                        }
                        chat.read_error.set(String::new());
                        Ok((working, latest_ok))
                    }
                    Err(error) => {
                        chat.read_error.set(error.message);
                        Err(())
                    }
                }
            },
            || self.dispatch(signal.as_ref()),
        )
        .await
    }
}

/// Listens to the conversation stream: it names the cursor the
/// conversation is at when it opens and after each change, and carries the
/// text of streaming replies. A reply whose frame went missing is read
/// whole by opening the stream again.
pub(super) fn subscribe(chat: Chat, snapshots: StoredValue<HashMap<String, Partial>>, feed: Feed) {
    let stream = Stream {
        chat,
        snapshots,
        feed,
        source: StoredValue::new_local(None),
        opened: StoredValue::new(f64::NEG_INFINITY),
    };
    stream.open();
    on_cleanup(move || stream.close());
}

type Listener = Closure<dyn FnMut(MessageEvent)>;

#[derive(Clone, Copy)]
struct Stream {
    chat: Chat,
    snapshots: StoredValue<HashMap<String, Partial>>,
    feed: Feed,
    #[allow(clippy::type_complexity)]
    source: StoredValue<Option<(EventSource, [Listener; 4], Closure<dyn FnMut()>)>, LocalStorage>,
    /// When the stream last opened.
    opened: StoredValue<f64>,
}

impl Stream {
    fn close(self) {
        if let Some(Some((source, _, _))) = self.source.try_update_value(Option::take) {
            source.set_onmessage(None);
            source.set_onerror(None);
            source.close();
        }
    }

    /// Opens the stream again, at most every two seconds.
    fn reopen(self) {
        let Some(opened) = self.opened.try_get_value() else {
            return;
        };
        self.feed.connected(false);
        let wait = (opened + 2000.0 - js_sys::Date::now()).max(0.0);
        set_timeout(
            move || {
                if self.opened.try_get_value() == Some(opened) {
                    self.open();
                }
            },
            Duration::from_millis(wait as u64),
        );
    }

    fn open(self) {
        self.close();
        let Ok(source) = EventSource::new(&format!("{}/turns/stream", self.chat.base())) else {
            return;
        };
        self.opened.set_value(js_sys::Date::now());
        let Self {
            chat,
            snapshots,
            feed,
            ..
        } = self;
        let hello = Listener::new(move |event: MessageEvent| {
            #[derive(Deserialize)]
            struct Hello {
                cursor: String,
                client: Option<String>,
            }
            let Some(hello) = event
                .data()
                .as_string()
                .and_then(|raw| serde_json::from_str::<Hello>(&raw).ok())
            else {
                return;
            };
            if let Some(client) = &hello.client {
                crate::session::server_build(client);
            }
            // A server that keeps no change notes cannot announce them.
            feed.connected(!hello.cursor.is_empty());
            if !hello.cursor.is_empty() {
                feed.announced(&hello.cursor);
            }
        });
        let changed = Listener::new(move |event: MessageEvent| {
            if let Some(cursor) = event.data().as_string() {
                feed.announced(&cursor);
            }
        });
        let delta = Listener::new(move |event: MessageEvent| {
            let Some(delta) = event
                .data()
                .as_string()
                .and_then(|raw| protocol::parse_delta(&raw))
            else {
                return;
            };
            let id = delta.id.clone();
            let continued = snapshots
                .try_update_value(|entries| {
                    let continued = protocol::extend(entries.get(&id), delta);
                    if let protocol::Continued::Text(partial) = &continued {
                        entries.insert(id.clone(), partial.clone());
                    }
                    continued
                })
                .unwrap_or(protocol::Continued::Stale);
            match continued {
                protocol::Continued::Text(partial) => show(chat, &id, partial),
                protocol::Continued::Stale => (),
                protocol::Continued::Gap => self.reopen(),
            }
        });
        let message = Listener::new(move |event: MessageEvent| {
            let Some(snapshot) = event
                .data()
                .as_string()
                .and_then(|raw| protocol::parse_snapshot(&raw))
            else {
                return;
            };
            let id = snapshot.id;
            let Some(partial) = snapshots.try_update_value(|entries| {
                let partial = protocol::newest(entries.remove(&id), snapshot.partial);
                entries.insert(id.clone(), partial.clone());
                partial
            }) else {
                return;
            };
            show(chat, &id, partial);
        });
        let error = Closure::<dyn FnMut()>::new(move || {
            // The browser opens the stream again by itself; until it names
            // the cursor again, reads follow a timer.
            feed.connected(false);
        });
        for (name, listener) in [("hello", &hello), ("changed", &changed), ("delta", &delta)] {
            let _ =
                source.add_event_listener_with_callback(name, listener.as_ref().unchecked_ref());
        }
        source.set_onmessage(Some(message.as_ref().unchecked_ref()));
        source.set_onerror(Some(error.as_ref().unchecked_ref()));
        self.source
            .set_value(Some((source, [hello, changed, delta, message], error)));
    }
}

/// Shows a streaming reply's text on its turn.
fn show(chat: Chat, id: &str, partial: Partial) {
    if !chat.focus.get_untracked().is_empty()
        || chat.finding.get_untracked()
        || !chat.history.with_untracked(Vec::is_empty)
    {
        return;
    }
    if chat.turns.with_untracked(|rows| {
        rows.as_ref().is_some_and(|rows| {
            rows.iter().any(|turn| {
                turn.id == id && turn.status == "running" && turn.partial.as_ref() != Some(&partial)
            })
        })
    }) {
        chat.turns.update(|rows| {
            if let Some(turn) = rows
                .as_mut()
                .and_then(|rows| rows.iter_mut().find(|turn| turn.id == id))
            {
                turn.partial = Some(protocol::newest(turn.partial.take(), partial));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{read_cycle, Reading};
    use std::{
        cell::{Cell, RefCell},
        future::Future,
        pin::Pin,
        rc::Rc,
        task::{Context, Poll, Waker},
    };

    struct Gate<T> {
        value: Rc<RefCell<Option<T>>>,
    }

    impl<T> Gate<T> {
        fn pair() -> (Self, Rc<RefCell<Option<T>>>) {
            let value = Rc::new(RefCell::new(None));
            (
                Self {
                    value: Rc::clone(&value),
                },
                value,
            )
        }
    }

    impl<T> Future for Gate<T> {
        type Output = T;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            match self.value.borrow_mut().take() {
                Some(value) => Poll::Ready(value),
                None => Poll::Pending,
            }
        }
    }

    fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        future.poll(&mut cx)
    }

    #[test]
    fn dispatch_waits_for_turns_to_finish_before_starting() -> Result<(), String> {
        let events = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let (turns_gate, release_turns) = Gate::pair();
        let (dispatch_gate, release_dispatch) = Gate::pair();
        let events_turns = Rc::clone(&events);
        let events_dispatch = Rc::clone(&events);

        let mut cycle = Box::pin(read_cycle(
            || true,
            move || {
                events_turns.borrow_mut().push("turns:start");
                async move {
                    let result = turns_gate.await;
                    events_turns.borrow_mut().push("turns:end");
                    result
                }
            },
            move || {
                events_dispatch.borrow_mut().push("dispatch:start");
                async move {
                    let result = dispatch_gate.await;
                    events_dispatch.borrow_mut().push("dispatch:end");
                    result
                }
            },
        ));

        if !poll_once(cycle.as_mut()).is_pending() {
            return Err("cycle resolved before turns completed".into());
        }
        assert_eq!(*events.borrow(), vec!["turns:start"]);

        *release_turns.borrow_mut() = Some(Ok((false, true)));
        if !poll_once(cycle.as_mut()).is_pending() {
            return Err("cycle resolved before dispatch completed".into());
        }
        assert_eq!(
            *events.borrow(),
            vec!["turns:start", "turns:end", "dispatch:start"]
        );

        *release_dispatch.borrow_mut() = Some(Ok(false));
        assert_eq!(poll_once(cycle.as_mut()), Poll::Ready(Ok(false)));
        assert_eq!(
            *events.borrow(),
            vec!["turns:start", "turns:end", "dispatch:start", "dispatch:end"]
        );
        Ok(())
    }

    #[test]
    fn wake_during_held_dispatch_queues_a_followup_cycle_instead_of_overlapping(
    ) -> Result<(), String> {
        let mut reading = Reading::default();
        assert!(reading.begin());

        let (dispatch_gate, release_dispatch) = Gate::pair();
        let mut cycle = Box::pin(read_cycle(
            || true,
            || async { Ok((true, true)) },
            move || dispatch_gate,
        ));
        if !poll_once(cycle.as_mut()).is_pending() {
            return Err("cycle resolved while dispatch was held".into());
        }

        // A change arriving while dispatch is still in flight does not start a
        // parallel read cycle that could finish ahead of the held dispatch.
        assert!(!reading.begin());

        // Delivering the stale running dispatch response finishes the cycle
        // and schedules an immediate follow-up turns-then-dispatch cycle.
        *release_dispatch.borrow_mut() = Some(Ok(true));
        assert_eq!(poll_once(cycle.as_mut()), Poll::Ready(Ok(true)));
        let (again, ticket, failures) = reading.finish(true);
        assert!(again);
        assert_eq!(ticket, 1);
        assert_eq!(failures, 0);

        assert!(reading.begin());
        let mut followup = Box::pin(read_cycle(
            || true,
            || async { Ok((false, true)) },
            || async { Ok(false) },
        ));
        assert_eq!(poll_once(followup.as_mut()), Poll::Ready(Ok(false)));
        let (again, ticket, failures) = reading.finish(true);
        assert!(!again);
        assert_eq!(ticket, 2);
        assert_eq!(failures, 0);
        Ok(())
    }

    #[test]
    fn stale_epoch_or_turns_error_skips_dispatch_and_dispatch_error_retries() -> Result<(), String>
    {
        let dispatch_called = Rc::new(Cell::new(false));
        let called = Rc::clone(&dispatch_called);
        let mut failed_turns = Box::pin(read_cycle(
            || true,
            || async { Err(()) },
            move || {
                called.set(true);
                async { Ok(false) }
            },
        ));
        assert_eq!(poll_once(failed_turns.as_mut()), Poll::Ready(Err(())));
        assert!(!dispatch_called.get());

        let alive = Rc::new(Cell::new(true));
        let alive_check = Rc::clone(&alive);
        let (turns_gate, release_turns) = Gate::pair();
        let called = Rc::clone(&dispatch_called);
        let mut stale = Box::pin(read_cycle(
            move || alive_check.get(),
            move || turns_gate,
            move || {
                called.set(true);
                async { Ok(true) }
            },
        ));
        if !poll_once(stale.as_mut()).is_pending() {
            return Err("stale cycle resolved early".into());
        }
        alive.set(false);
        *release_turns.borrow_mut() = Some(Ok((true, true)));
        assert_eq!(poll_once(stale.as_mut()), Poll::Ready(Ok(false)));
        assert!(!dispatch_called.get());

        let mut dispatch_failed = Box::pin(read_cycle(
            || true,
            || async { Ok((false, true)) },
            || async { Err(()) },
        ));
        assert_eq!(poll_once(dispatch_failed.as_mut()), Poll::Ready(Err(())));

        let mut reading = Reading::default();
        for expected in [1, 2, 3, 4, 5, 5] {
            assert!(reading.begin());
            let (again, _, failures) = reading.finish(false);
            assert!(!again);
            assert_eq!(failures, expected);
        }
        Ok(())
    }
}
