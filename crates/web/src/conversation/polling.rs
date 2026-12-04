use super::*;

pub(super) fn polling(
    chat: Chat,
    snapshots: StoredValue<HashMap<String, Partial>>,
    generation: RwSignal<u64>,
    epoch: u64,
    abort: StoredValue<Option<web_sys::AbortController>, LocalStorage>,
    dispatch: DispatchPoll,
    mut failures: u32,
) {
    let DispatchPoll {
        busy: dispatch_busy,
        retry: dispatch_retry,
    } = dispatch;
    let current = move || generation.try_get_untracked() == Some(epoch);
    if !current() || document().hidden() {
        return;
    }
    let base = chat.base();
    let focus = chat.focus.get_untracked();
    let before = chat.history.with_untracked(|pages| pages.last().copied());
    let finding = chat.finding.get_untracked();
    let path = if protocol::id(&focus) {
        format!("{base}/turns?focus={focus}")
    } else if let Some(before) = before {
        format!("{base}/turns?before={before}")
    } else {
        format!("{base}/turns")
    };
    let signal =
        abort.with_value(|controller| controller.as_ref().map(web_sys::AbortController::signal));
    let (retry_at, dispatch_failures) = dispatch_retry.get_untracked();
    if !dispatch_busy.get_untracked() && js_sys::Date::now() >= retry_at {
        dispatch_busy.set(true);
        let dispatch_signal = signal.clone();
        let dispatch_path = format!("{base}/dispatch");
        leptos::task::spawn_local(async move {
            let result =
                get_with_signal::<Vec<Dispatch>>(&dispatch_path, dispatch_signal.as_ref()).await;
            if current() {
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
    leptos::task::spawn_local(async move {
        let result = get_with_signal::<Vec<Turn>>(&path, signal.as_ref()).await;
        if !current() {
            return;
        }
        let mut delay = Duration::from_millis(1200);
        let result = if let Ok(page) = &result {
            let history_mode = !focus.is_empty() || before.is_some();
            if history_mode {
                if let Ok(latest) =
                    get_with_signal::<Vec<Turn>>(&format!("{base}/turns"), signal.as_ref()).await
                {
                    if !current() {
                        return;
                    }
                    if chat.latest.with_untracked(|old| *old != latest) {
                        chat.latest.set(latest);
                    }
                }
                result
            } else {
                if chat.latest.with_untracked(|old| old != page) {
                    chat.latest.set(page.clone());
                }
                if chat.optimistic.with_untracked(|pending| {
                    pending
                        .iter()
                        .any(|turn| page.iter().any(|row| row.id == turn.id))
                }) {
                    chat.optimistic.update(|pending| {
                        pending.retain(|turn| !page.iter().any(|row| row.id == turn.id))
                    });
                }
                if chat.searched.get_untracked() {
                    let previous = chat
                        .turns
                        .with_untracked(|rows| rows.clone().unwrap_or_default());
                    Ok(history::merge(previous, page.clone()))
                } else if finding {
                    history::all_turns(&base, page.clone(), current, signal.as_ref()).await
                } else {
                    result
                }
            }
        } else {
            result
        };
        if !current() {
            return;
        }
        if finding && result.is_ok() {
            chat.searched.set(true);
        }
        {
            match result {
                Ok(mut rows) => {
                    failures = 0;
                    snapshots.update_value(|snapshots| {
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
                            .is_some_and(|command| rows.iter().any(|turn| turn.id == command.id))
                    {
                        let _ = remove(&chat.key("mcp-app-send"));
                    }
                    if rows.iter().any(Turn::active) || chat.pending.with_untracked(Option::is_some)
                    {
                        delay = Duration::from_millis(400);
                    }
                    if chat.turns.with_untracked(|old| old.as_ref() != Some(&rows)) {
                        chat.turns.set(Some(rows));
                    }
                    chat.read_error.set(String::new());
                }
                Err(error) => {
                    chat.read_error.set(error.message);
                    failures = (failures + 1).min(5);
                    delay = Duration::from_millis(crate::connection_ui::backoff(1200, failures));
                }
            }
        }
        set_timeout(
            move || {
                polling(
                    chat, snapshots, generation, epoch, abort, dispatch, failures,
                )
            },
            delay,
        );
    });
}

pub(super) fn subscribe(chat: Chat, snapshots: StoredValue<HashMap<String, Partial>>) {
    let Ok(source) = EventSource::new(&format!("{}/turns/stream", chat.base())) else {
        return;
    };
    let callback = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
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
        if !chat.focus.get_untracked().is_empty()
            || chat.finding.get_untracked()
            || !chat.history.with_untracked(Vec::is_empty)
        {
            return;
        }
        if chat.turns.with_untracked(|rows| {
            rows.as_ref().is_some_and(|rows| {
                rows.iter().any(|turn| {
                    turn.id == id
                        && turn.status == "running"
                        && turn.partial.as_ref() != Some(&partial)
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
    });
    source.set_onmessage(Some(callback.as_ref().unchecked_ref()));
    let handle = StoredValue::new_local((source, callback));
    on_cleanup(move || {
        handle.with_value(|(source, _)| {
            source.set_onmessage(None);
            source.close();
        })
    });
}
