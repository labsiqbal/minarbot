//! The Dev Computer rows of an agent's Computer settings.

use super::*;
use crate::connection_ui::{query, ErrorNotice, Switch};

const PROTECT_MAIN: &str = "https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets";

fn valid(value: &Value) -> bool {
    revision(&value["revision"], 0)
        && (fields(value, &["id", "revision", "enabled"]) && value["enabled"].is_boolean()
            || fields(value, &["id", "revision", "deleteStorage", "confirmed"])
                && value["deleteStorage"] == true
                && value["confirmed"] == true)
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
        format!("minarbot-dev-computer:{agent}"),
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
        {move || status.data.with(|data| data.as_ref().map(|value| {
            let enabled = value["enabled"] == true;
            let image = match value["image"]["state"].as_str() {
                Some("preparing") => Some("Preparing image, this takes several minutes".to_owned()),
                Some("failed") => value["image"]["message"].as_str().map(str::to_owned),
                _ => None,
            }.filter(|_| enabled);
            let used = value["storage"]["bytes"].as_u64().unwrap_or_default();
            let storage = format!("{}{}", if value["storage"]["complete"] == false { "Over " } else { "" }, size(used));
            let free = value["storage"]["freeBytes"].as_u64().map(|free| format!("{} free", size(free)));
            view! {
                <Card>
                    <Row title=text("Dev Computer") meta=content(move || view! {
                        <Show when=move || journal.busy.get()><span class="k-progress" role="status"><span class="k-spinner" aria-hidden="true"></span>"Saving..."</span></Show>
                        {image.map(|image| view! { <span role="status">{image}</span> })}
                        <span>"Shell, build tools and Git. Each project keeps its own files and browser profile. "</span>
                        <a class="k-link" href=PROTECT_MAIN target="_blank" rel="noopener noreferrer">"Protect main on GitHub"</a>
                    }) trailing=content(move || view! {
                        <Switch label="Dev Computer" checked=Signal::derive(move || journal.pending.with(|value| value.as_ref().and_then(|value| value["enabled"].as_bool()).unwrap_or(enabled)))
                          disabled=locked change=Callback::new(move |enabled| apply(json!({"enabled":enabled}))) />
                    }) />
                    {(enabled || used > 0).then(|| view! {
                        <Row title=text("Dev Computer storage") meta=content(move || view! {
                            <span>{storage}</span>{free.map(|free| view! { <span>{free}</span> })}
                        }) trailing=content(move || view! {
                            <Button label="Delete" aria="Delete Dev Computer storage" size="sm" variant="danger" disabled=Signal::derive(move || locked.get() || used == 0)
                              click=Callback::new(move |()| ask(Some(confirm), "Delete Dev Computer storage?",
                                "This stops the Computer and deletes this agent’s repositories, installed tools and browser profiles across all projects. You’ll lose any work you haven’t pushed.",
                                "Delete storage", true, move || apply(json!({"deleteStorage":true,"confirmed":true})))) />
                        }) />
                    })}
                </Card>
            }
        }))}
        <ErrorNotice error=status.error.into() retry=status.reload />
        <Recovery journal confirm title="Couldn't confirm the change" retry=Callback::new(move |()| send(Value::Null)) refresh=status.reload />
    }
}
