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

/// Reads the conversation for one screen state (`epoch` of `generation`).
#[derive(Clone, Copy)]
pub(super) struct Reader {
    chat: Chat,
    snapshots: StoredValue<HashMap<String, Partial>>,
    feed: Feed,
    generation: RwSignal<u64>,
    epoch: u64,
    abort: StoredValue<Option<web_sys::AbortController>, LocalStorage>,
    dispatch: DispatchPoll,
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
    dispatch: DispatchPoll,
) {
    let reader = Reader {
        chat,
        snapshots,
        feed,
        generation,
        epoch,
        abort,
        dispatch,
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
        let start = self.reading.try_update_value(|reading| {
            if reading.busy {
                reading.again = true;
                false
            } else {
                reading.busy = true;
                reading.ticket += 1;
                true
            }
        });
        if start == Some(true) {
            leptos::task::spawn_local(self.run());
        }
    }

    async fn run(self) {
        let read = self.read().await;
        if !self.current() {
            return;
        }
        let Some((again, ticket, failures)) = self.reading.try_update_value(|reading| {
            reading.busy = false;
            reading.failures = match read {
                Ok(_) => 0,
                Err(()) => (reading.failures + 1).min(5),
            };
            (
                std::mem::take(&mut reading.again),
                reading.ticket,
                reading.failures,
            )
        }) else {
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

    fn dispatch(self, signal: Option<web_sys::AbortSignal>) {
        let DispatchPoll {
            busy: dispatch_busy,
            retry: dispatch_retry,
        } = self.dispatch;
        let (retry_at, dispatch_failures) = dispatch_retry.get_untracked();
        if dispatch_busy.get_untracked() || js_sys::Date::now() < retry_at {
            return;
        }
        dispatch_busy.set(true);
        let path = format!("{}/dispatch", self.chat.base());
        let chat = self.chat;
        leptos::task::spawn_local(async move {
            let result = get_with_signal::<Vec<Dispatch>>(&path, signal.as_ref()).await;
            if self.current() {
                dispatch_busy.set(false);
                if let Ok(active) = result {
                    dispatch_retry.set((0.0, 0));
                    if chat.active.with_untracked(|old| *old != active) {
                        chat.active.set(active);
                    }
                } else {
                    let count = (dispatch_failures + 1).min(5);
                    let delay = crate::connection_ui::backoff(1200, count);
                    dispatch_retry.set((js_sys::Date::now() + delay as f64, count));
                }
            }
        });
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
        self.dispatch(signal.clone());
        let result = if protocol::id(&focus) || before.is_some() {
            let path = if protocol::id(&focus) {
                format!("{base}/turns?focus={focus}")
            } else {
                format!("{base}/turns?before={}", before.unwrap_or_default())
            };
            let page = get_with_signal::<Vec<Turn>>(&path, signal.as_ref()).await;
            if page.is_ok() && self.current() {
                // The latest page still decides what is new and running.
                let _ = self.latest(signal.as_ref()).await;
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
            return Ok(false);
        }
        match result {
            Ok(mut rows) => {
                self.snapshots.update_value(|snapshots| {
                    for turn in &mut rows {
                        if turn.status == "running" {
                            if let Some(incoming) = snapshots.get(&turn.id) {
                                turn.partial =
                                    Some(protocol::newest(turn.partial.take(), incoming.clone()));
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
                            protocol::restore(&raw, chat.config.with_value(|config| config.channel))
                        })
                        .is_some_and(|command| rows.iter().any(|turn| turn.id == command.id))
                {
                    let _ = remove(&chat.key("mcp-app-send"));
                }
                let working =
                    rows.iter().any(Turn::active) || chat.pending.with_untracked(Option::is_some);
                if chat.turns.with_untracked(|old| old.as_ref() != Some(&rows)) {
                    chat.turns.set(Some(rows));
                }
                chat.read_error.set(String::new());
                Ok(working)
            }
            Err(error) => {
                chat.read_error.set(error.message);
                Err(())
            }
        }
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
