//! What an agent's Computer keeps from the projects it develops.

use super::*;
use crate::connection_ui::{query, ErrorNotice};

fn valid(value: &Value) -> bool {
    revision(&value["revision"], 0)
        && fields(value, &["id", "revision", "deleteStorage", "confirmed"])
        && value["deleteStorage"] == true
        && value["confirmed"] == true
}

fn size(bytes: u64) -> String {
    let mib = bytes as f64 / 1_048_576.0;
    if mib < 1024.0 {
        format!("{} MiB", mib.ceil())
    } else {
        format!("{:.1} GiB", mib / 1024.0)
    }
}

/// `changed` reloads the Computer settings, which share the revision.
pub(super) fn rows(agent: String, changed: Callback<()>) -> impl IntoView {
    let key = resources::machine_key(
        format!("minarbot-computer-storage:{agent}"),
        crate::machine_scope::current().as_deref(),
    );
    let journal = Journal::new(key, 512, valid);
    let endpoint = StoredValue::new(crate::machine_scope::api(&format!(
        "/api/agents/{agent}/computer/dev"
    )));
    let status = query::<Value>(move || endpoint.get_value());
    let confirm = use_context::<Confirm>().unwrap_or_else(|| RwSignal::new(None));
    let locked = Signal::derive(move || journal.locked() || status.data.with(Option::is_none));
    let send = move |body: Value| {
        journal.run(
            body,
            |command| (endpoint.get_value(), command.clone()),
            true,
            move |result| {
                status.invalidate();
                status.data.set(Some(result));
                changed.run(());
            },
        );
    };
    // The other Computer settings move the revision too, so read it first.
    let apply = move |mut body: Value| {
        spawn_local(async move {
            match crate::api::read::<Value>(&endpoint.get_value()).await {
                Ok(current) => {
                    body["revision"] = current["revision"].clone();
                    send(body);
                }
                Err(message) => {
                    let _ = journal.error.try_set(message);
                }
            }
        });
    };
    status.poll(5000, move || {
        !journal.busy.get_untracked()
            && status.data.with_untracked(|value| {
                value
                    .as_ref()
                    .is_some_and(|value| value["image"]["state"] == "preparing")
            })
    });
    view! {
        {move || status.data.with(|data| data.as_ref().and_then(|value| {
            let tools = match value["image"]["state"].as_str() {
                Some("preparing") => Some("Preparing, this takes several minutes".to_owned()),
                Some("failed") => value["image"]["message"].as_str().map(str::to_owned),
                _ => None,
            };
            let used = value["storage"]["bytes"].as_u64().unwrap_or_default();
            let storage = format!("{}{}", if value["storage"]["complete"] == false { "Over " } else { "" }, size(used));
            let free = value["storage"]["freeBytes"].as_u64().map(|free| format!("{} free", size(free)));
            (tools.is_some() || used > 0).then(|| view! {
                <Card>
                    {tools.map(|tools| view! {
                        <Row title=text("Development tools") meta=content(move || view! { <span role="status">{tools}</span> }) />
                    })}
                    {(used > 0).then(|| view! {
                        <Row title=text("Computer storage") meta=content(move || view! {
                            <Show when=move || journal.busy.get()><span class="k-progress" role="status"><span class="k-spinner" aria-hidden="true"></span>"Deleting..."</span></Show>
                            <span>{storage}</span>{free.map(|free| view! { <span>{free}</span> })}
                        }) trailing=content(move || view! {
                            <Button label="Delete" aria="Delete Computer storage" size="sm" variant="danger" disabled=locked
                              click=Callback::new(move |()| ask(Some(confirm), "Delete Computer storage?",
                                "This stops the Computer and deletes this agent’s repositories, installed tools and browser profiles across all projects. You’ll lose any work you haven’t pushed.",
                                "Delete storage", true, move || apply(json!({"deleteStorage":true,"confirmed":true})))) />
                        }) />
                    })}
                </Card>
            })
        }))}
        <ErrorNotice error=status.error.into() retry=status.reload />
        <Recovery journal confirm title="Couldn't confirm the change" retry=Callback::new(move |()| send(Value::Null)) refresh=status.reload />
    }
}
