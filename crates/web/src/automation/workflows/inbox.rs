use super::*;
use std::collections::BTreeMap;

pub(super) fn inbox(fleet: Fleet, back: Callback<()>) -> impl IntoView {
    use web_sys::{Notification, NotificationOptions, NotificationPermission};

    const PATH: &str = "/api/workflow-notifications";
    let list = fleet.list("notifications", "next_before", |_, before| {
        Some(match before {
            Some(before) => format!("{PATH}?before={before}"),
            None => PATH.into(),
        })
    });
    let query = list.query;
    let result = RwSignal::new(None::<(Option<String>, String, String, String)>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let available =
        js_sys::Reflect::has(window().as_ref(), &"Notification".into()).unwrap_or(false);
    let permission = RwSignal::new(available.then(Notification::permission));
    let notifications = RwSignal::new(false);
    let newest = fleet
        .list("notifications", "next_before", move |_, _| {
            (notifications.get_untracked() && !untrack(move || list.first())).then(|| PATH.into())
        })
        .query;
    let refresh = Callback::new(move |_| {
        query.reload.run(());
        newest.reload.run(());
    });
    query.poll(5000, || true);
    newest.poll(5000, || true);
    // The newest result seen of each machine.
    let seen = RwSignal::new(BTreeMap::<Option<String>, i64>::new());
    Effect::new(move |_| {
        let data = if list.first() {
            query.data.get()
        } else {
            newest.data.get()
        };
        let Some(data) = data else {
            return;
        };
        let mut arrived = false;
        seen.update_untracked(|seen| {
            let before = seen.clone();
            for item in rows(&data["notifications"]) {
                let machine = machine_of(item);
                let sequence = number(&item["seq"]);
                arrived |= !enabled(&item["read"])
                    && before.get(&machine).is_some_and(|last| sequence > *last);
                let last = seen.entry(machine).or_default();
                *last = sequence.max(*last);
            }
            // The first result of a machine that had none is new as well.
            for place in fleet.places.get_untracked() {
                seen.entry(place.machine).or_default();
            }
        });
        if !arrived
            || !notifications.get_untracked()
            || Notification::permission() != NotificationPermission::Granted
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
    let open = move |machine: Option<String>, run: String, name: String| {
        if busy.get_untracked() || !valid_id(&run) {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let response = async {
                let on = |path: String| machine_scope::api_on(machine.as_deref(), &path);
                let run_url = on(format!("/api/workflow-runs/{run}"));
                let data = api::read::<Value>(&run_url).await?;
                let read_url = on(format!("/api/workflow-notifications/{run}/read"));
                api::command::<Value>(&read_url, json!({})).await?;
                Ok::<_, String>(text(&data["last"]).to_owned())
            }
            .await;
            if busy.try_get_untracked().is_none() {
                return;
            }
            busy.set(false);
            match response {
                Ok(text) => {
                    result.set(Some((machine, run, name, text)));
                    query.reload.run(());
                }
                Err(message) => error.set(message),
            }
        });
    };
    view! {
        <div class="k-page bs-root">
            {move || {
                let title = result.with(|result| result.as_ref().map_or_else(|| "Workflow inbox".to_owned(), |(_,_,name,_)| name.clone()));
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
            <Missing fleet list />
            {kit::error(error)}
            {move || match result.get() {
                Some((machine,run,_,text))=>result_on(machine.as_deref(),if text.is_empty() {"Workflow completed without result text.".into()} else {text},&run).into_any(),
                None=>match query.data.get() {
                    Some(page)=>{
                        let unread = number(&page["unread"]);
                        let unread_title = if unread == 1 {
                            "1 unread result".to_owned()
                        } else {
                            format!("{unread} unread results")
                        };
                        let mut items = rows(&page["notifications"]).to_vec();
                        items.sort_by(|a, b| text(&b["created"]).cmp(text(&a["created"])));
                        view! {
                        <section class="k-section"><h2 class="k-section__title">{unread_title}</h2>
                            {if items.is_empty() {kit::empty("No results on this page yet",String::new()).into_any()} else {
                                view! { <kit::Card>{items.iter().map(|item| {
                                    let run=text(&item["run"]).to_owned();
                                    let name=text(&item["name"]).to_owned();
                                    let machine=machine_of(item);
                                    let title=fleet.named(&name,machine.as_deref());
                                    let label=if enabled(&item["read"]) {"Read"} else {"Unread"};
                                    let time=date_text(&item["created"]);
                                    view! { <ui::Row title click=Callback::new(move |_| open(machine.clone(),run.clone(),name.clone())) disabled=Signal::derive(move || busy.get())
                                        meta=kit::content(move || view! { <span>{time}</span>{kit::badge("neutral",label)} }) /> }
                                }).collect_view()}</kit::Card> }.into_any()
                            }}
                        </section>
                    }.into_any()
                    },
                    None if fleet.places.with(Vec::is_empty)=>().into_any(),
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
                <Pager list previous="Newer results" next="Older results" busy />
            </Show>
        </div>
    }
}
