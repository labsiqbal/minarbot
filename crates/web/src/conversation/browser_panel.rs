use super::{
    panels::{computer_panel, ComputerStatus},
    *,
};
use serde_json::json;

fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let url = web_sys::Url::new(&candidate).ok()?;
    if !matches!(url.protocol().as_str(), "http:" | "https:")
        || !url.username().is_empty()
        || !url.password().is_empty()
    {
        return None;
    }
    Some(url.href())
}

fn is_external_origin(path: &str) -> bool {
    web_sys::Url::new(path)
        .ok()
        .is_some_and(|url| window().location().origin().ok().as_deref() != Some(&url.origin()))
}

fn available_computer(
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> Memo<Option<String>> {
    Memo::new(move |_| {
        computer.get().filter(|_| {
            status.with(|status| {
                status
                    .as_ref()
                    .and_then(|value| value.as_ref().ok())
                    .is_some_and(|value| value.available)
            })
        })
    })
}

pub(super) fn panel(
    chat: Chat,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let address = RwSignal::new(String::new());
    let error = RwSignal::new(Option::<String>::None);
    let reload_seq = RwSignal::new(0_u32);
    Effect::new(move |_| {
        if let Some(target) = chat
            .result
            .get()
            .filter(|target| target.view == results::Kind::Url)
        {
            address.set(target.path);
            error.set(None);
        }
    });
    let navigate = move |raw: String| {
        let Some(url) = normalize_url(&raw) else {
            error.set(Some("Enter a valid http:// or https:// URL.".to_owned()));
            return;
        };
        error.set(None);
        address.set(url.clone());
        reload_seq.update(|n| *n = n.wrapping_add(1));
        results::open(
            chat,
            results::ResultTarget {
                view: results::Kind::Url,
                path: url,
                name: String::new(),
                agent: None,
            },
        );
    };
    let active_target = Memo::new(move |_| {
        chat.result
            .get()
            .filter(|target| target.view == results::Kind::Url)
    });
    view! {
        <div class="right-panel__body k-stack">
            <form class="right-panel__browser-bar" on:submit=move |event| {
                event.prevent_default();
                navigate(address.get_untracked());
            }>
                <input
                    type="text"
                    inputmode="url"
                    class="k-input"
                    placeholder="https://example.com"
                    aria-label="Browser URL"
                    prop:value=address
                    on:input=move |event| {
                        error.set(None);
                        address.set(event_target_value(&event));
                    }
                />
                <button type="submit" class="k-btn k-btn--sm k-btn--primary">"Go"</button>
                {move || active_target.get().map(|target| view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                        on:click=move |_| reload_seq.update(|n| *n = n.wrapping_add(1))>"Reload"</button>
                    <a class="k-btn k-btn--sm k-btn--secondary" href=target.path target="_blank" rel="noopener noreferrer">
                        "Open in new tab"
                    </a>
                })}
            </form>
            {move || error.get().map(|msg| view! { <p class="right-panel__browser-notice" role="alert">{msg}</p> })}
            {move || match active_target.get() {
                Some(target) => view! {
                    <span class="right-panel__path" title=target.path.clone()>{target.path.clone()}</span>
                    {preview_body(chat, target, computer, status, reload_seq.get())}
                }.into_any(),
                None => view! {
                    <div class="right-panel__browser-empty">
                        <p>"Enter a URL above or click any link in the chat to preview it here."</p>
                    </div>
                }.into_any(),
            }}
        </div>
    }
}

pub(super) fn result_preview(
    chat: Chat,
    target: results::ResultTarget,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
) -> impl IntoView {
    let title = if target.name.is_empty() {
        target.path.clone()
    } else {
        target.name.clone()
    };
    let back_label = if target.view == results::Kind::Url {
        "Back"
    } else {
        "Back to files"
    };
    view! {
        <div class="right-panel__body k-stack">
            <div class="right-panel__preview-head">
                {files::back(chat, back_label)}
                <span class="right-panel__path">{title}</span>
            </div>
            {preview_body(chat, target, computer, status, 0)}
        </div>
    }
}

fn preview_body(
    chat: Chat,
    target: results::ResultTarget,
    computer: Memo<Option<String>>,
    status: RwSignal<Option<Result<ComputerStatus, String>>>,
    seq: u32,
) -> impl IntoView {
    let target = StoredValue::new(target);
    let path = target.with_value(|target| target.path.clone());
    let in_computer = target.with_value(|target| target.view == results::Kind::Computer);
    let agent = available_computer(computer, status);
    let opened = RwSignal::new(None::<Result<(), String>>);
    let frame = RwSignal::new(None::<bool>);
    let url = StoredValue::new(path.clone());
    let external = !in_computer && is_external_origin(&path);
    if in_computer {
        Effect::new(move |_| {
            let Some(agent) = agent.get() else {
                return;
            };
            let path = url.get_value();
            let endpoint = format!("/api/agents/{agent}/computer/open-url");
            opened.set(None);
            leptos::task::spawn_local(async move {
                let result = post::<Value>(&endpoint, &json!({"url":path}).to_string()).await;
                opened.try_set(Some(result.map(|_| ()).map_err(|error| error.message)));
            });
        });
    } else if !external {
        let path = url.get_value();
        leptos::task::spawn_local(async move {
            frame.try_set(Some(
                Request::get(&path)
                    .send()
                    .await
                    .is_ok_and(|response| response.ok()),
            ));
        });
    } else {
        frame.set(Some(true));
    }
    view! {
        <div class="k-stack" data-seq=seq>
            {external.then(|| view! {
                <p class="right-panel__browser-notice" role="note">
                    "Many external sites block embedded previews. If the frame below is blank, use Open in new tab or Open in Computer."
                </p>
            })}
            {move || if in_computer {
                match (agent.get(), opened.get()) {
                    (None, _) if computer.get().is_some() && status.with(Option::is_none) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (None, _) => files::empty("Computer unavailable").into_any(),
                    (Some(_), None) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (Some(_), Some(Err(message))) => view! { <p role="status">{message}</p> }.into_any(),
                    (Some(agent), Some(Ok(()))) => computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, Some(url.get_value())).into_any(),
                }
            } else {
                match frame.get() {
                    None => view! { <p role="status">"Loading preview..."</p> }.into_any(),
                    Some(false) => files::empty("Page not found").into_any(),
                    Some(true) => view! {
                        <iframe class="right-panel__preview" title="Browser preview" sandbox="" referrerpolicy="no-referrer"
                            src=url.get_value() on:error=move |_| frame.set(Some(false))></iframe>
                    }.into_any(),
                }
            }}
            {move || (!in_computer && agent.get().is_some()).then(|| view! {
                <button type="button" class="k-btn k-btn--md k-btn--secondary" on:click=move |_| {
                    let mut target = target.get_value();
                    target.view = results::Kind::Computer;
                    target.agent = agent.get_untracked();
                    results::open(chat, target);
                }>"Open in Computer"</button>
            })}
        </div>
    }
}
