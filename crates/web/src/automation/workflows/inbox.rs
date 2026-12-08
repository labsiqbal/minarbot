use super::*;

pub(super) fn inbox(back: Callback<()>) -> impl IntoView {
    use web_sys::{Notification, NotificationOptions, NotificationPermission};

    const PATH: &str = "/api/workflow-notifications";
    let cursors = RwSignal::new(Vec::<i64>::new());
    let first_page = move || cursors.with(Vec::is_empty);
    let query = ui::query::<Value>(move || {
        cursors.with_untracked(|cursors| match cursors.last() {
            Some(before) => format!("{PATH}?before={before}"),
            None => PATH.into(),
        })
    });
    let result = RwSignal::new(None::<(String, String, String)>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let available =
        js_sys::Reflect::has(window().as_ref(), &"Notification".into()).unwrap_or(false);
    let permission = RwSignal::new(available.then(Notification::permission));
    let notifications = RwSignal::new(false);
    let newest = ui::query::<Value>(move || {
        if notifications.get_untracked() && !cursors.with_untracked(Vec::is_empty) {
            PATH.into()
        } else {
            String::new()
        }
    });
    let refresh = Callback::new(move |_| {
        query.reload.run(());
        newest.reload.run(());
    });
    query.poll(5000, || true);
    newest.poll(5000, || true);
    let seen = RwSignal::new(None::<i64>);
    Effect::new(move |_| {
        let data = if first_page() {
            query.data.get()
        } else {
            newest.data.get()
        };
        let Some(data) = data else {
            return;
        };
        let items = rows(&data["notifications"]);
        let sequence = items.first().map_or(0, |item| number(&item["seq"]));
        let last = seen.get_untracked();
        seen.set(Some(sequence));
        if !notifications.get_untracked()
            || Notification::permission() != NotificationPermission::Granted
            || last.is_none_or(|last| {
                !items
                    .iter()
                    .any(|item| number(&item["seq"]) > last && !enabled(&item["read"]))
            })
        {
            return;
        }
        let muted = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|storage| {
                storage
                    .get_item("minarbot:workflow-notifications-muted")
                    .ok()
                    .flatten()
            })
            .as_deref()
            == Some("1");
        if muted {
            return;
        }
        let options = NotificationOptions::new();
        options.set_body("Open the Minarbot inbox to read results.");
        options.set_tag("minarbot-workflow-results");
        if Notification::new_with_options("Workflow results available", &options).is_err() {
            notifications.set(false);
            error.set(
                "Browser notifications are unavailable. Results remain saved in the inbox.".into(),
            );
        }
    });
    let toggle_notifications = move || {
        if notifications.get_untracked() {
            notifications.set(false);
            return;
        }
        let Ok(request) = Notification::request_permission() else {
            error.set(
                "Notification permission could not be requested. Check browser settings.".into(),
            );
            return;
        };
        spawn_local(async move {
            if wasm_bindgen_futures::JsFuture::from(request).await.is_err() {
                error.try_set(
                    "Notification permission could not be requested. Check browser settings."
                        .into(),
                );
                return;
            }
            let value = Notification::permission();
            permission.try_set(Some(value));
            notifications.try_set(value == NotificationPermission::Granted);
        });
    };
    let next = move || {
        query.data.with(|value| {
            value
                .as_ref()
                .and_then(|value| value["next_before"].as_i64())
        })
    };
    let page = move |older| {
        if older {
            if let Some(before) = next() {
                cursors.update(|cursors| cursors.push(before));
            }
        } else {
            cursors.update(|cursors| {
                cursors.pop();
            });
        }
        query.data.set(None);
        refresh.run(());
    };
    let open = move |run: String, name: String| {
        if busy.get_untracked() || !valid_id(&run) {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let response = async {
                let data = api::read::<Value>(&format!("/api/workflow-runs/{run}")).await?;
                api::command::<Value>(
                    &format!("/api/workflow-notifications/{run}/read"),
                    json!({}),
                )
                .await?;
                Ok::<_, String>(text(&data["last"]).to_owned())
            }
            .await;
            if busy.try_get_untracked().is_none() {
                return;
            }
            busy.set(false);
            match response {
                Ok(text) => {
                    result.set(Some((run, name, text)));
                    query.reload.run(());
                }
                Err(message) => error.set(message),
            }
        });
    };
    view! {
        <div class="k-page bs-root">
            {move || {
                let title = result.with(|result| result.as_ref().map_or_else(|| "Workflow inbox".to_owned(), |(_,name,_)| name.clone()));
                let reading = result.with(Option::is_some);
                view! {
                    {if reading {
                        view! { <ui::BackLink label="Workflow inbox" click=Callback::new(move |()| result.set(None)) /> }
                    } else {
                        view! { <ui::BackLink label="Workflows" click=back /> }
                    }}
                    <PageHead title actions=kit::content(move || view! {
                        <Show when=move || !result.with(Option::is_some)>
                            <button type="button" class="k-icon-btn" aria-label="Reload inbox" on:click=move |_| refresh.run(())>{kit::icon(kit::icons().refresh)}</button>
                        </Show>
                    }) />
                }
            }}
            <ReadError query />
            {kit::error(error)}
            {move || match result.get() {
                Some((run,_,text))=>result_markdown(if text.is_empty() {"Workflow completed without result text.".into()} else {text},&run).into_any(),
                None=>match query.data.get() {
                    Some(page)=>{
                        let unread = number(&page["unread"]);
                        let unread_title = if unread == 1 {
                            "1 unread result".to_owned()
                        } else {
                            format!("{unread} unread results")
                        };
                        view! {
                        <section class="k-section"><h2 class="k-section__title">{unread_title}</h2>
                            {if rows(&page["notifications"]).is_empty() {kit::empty("No results on this page yet",String::new()).into_any()} else {
                                view! { <kit::Card>{rows(&page["notifications"]).iter().map(|item| {
                                    let run=text(&item["run"]).to_owned();
                                    let name=text(&item["name"]).to_owned();
                                    let title=name.clone();
                                    let label=if enabled(&item["read"]) {"Read"} else {"Unread"};
                                    let time=date_text(&item["created"]);
                                    view! { <ui::Row title click=Callback::new(move |_| open(run.clone(),name.clone())) disabled=Signal::derive(move || busy.get())
                                        meta=kit::content(move || view! { <span>{time}</span>{kit::badge("neutral",label)} }) /> }
                                }).collect_view()}</kit::Card> }.into_any()
                            }}
                        </section>
                    }.into_any()
                    },
                    None=>kit::skeleton(3,"Loading inbox...").into_any(),
                }
            }}
            <Show when=move || result.with(Option::is_none)>
                <kit::Alert actions=kit::content(move || view! {
                    <kit::Button label=Signal::derive(move || if notifications.get() { "Turn off browser notifications" } else { "Enable browser notifications" })
                        disabled=Signal::derive(move || matches!(permission.get(), None | Some(NotificationPermission::Denied))) on_click=toggle_notifications />
                })>"Browser notifications cover new results while this inbox is open."</kit::Alert>
                <Show when=move || permission.get().is_none()><kit::Alert>"This browser does not support notifications."</kit::Alert></Show>
                <Show when=move || permission.get()==Some(NotificationPermission::Denied)><kit::Alert>"Notifications are blocked. Change site permissions in browser settings."</kit::Alert></Show>
                <div class="k-pager" hidden=move || first_page() && next().is_none()>
                    <button type="button" class="k-icon-btn" aria-label="Newer results" disabled=move || first_page() || busy.get()
                        on:click=move |_| page(false)>{kit::icon(kit::icons().left)}</button>
                    <button type="button" class="k-icon-btn" aria-label="Older results" disabled=move || next().is_none() || busy.get()
                        on:click=move |_| page(true)>{kit::icon(kit::icons().right)}</button>
                </div>
            </Show>
        </div>
    }
}
