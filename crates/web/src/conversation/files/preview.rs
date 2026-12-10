use super::{loading, retry, url, watch, Preview};
use crate::conversation::*;
use serde_json::json;

#[derive(Clone, PartialEq, Deserialize)]
struct Metadata {
    name: String,
    image: bool,
}

#[derive(Clone, PartialEq, Deserialize)]
struct TextPage {
    text: String,
    digest: Option<String>,
    next_offset: Option<u64>,
}

pub(super) fn is_html(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".html") || name.ends_with(".htm")
}

pub(super) fn inline(chat: Chat, file: Preview, close: Callback<()>) -> impl IntoView {
    let path = StoredValue::new(file.path.clone());
    let title = NodeRef::<leptos::html::Span>::new();
    request_animation_frame(move || {
        if let Some(title) = title.get_untracked() {
            let _ = title.focus();
        }
    });
    let metadata = RwSignal::new(None::<Result<Metadata, String>>);
    let refresh = RwSignal::new(0_u32);
    let workspace = file.path.contains("/workspace/file?");
    let extension = file.name.to_ascii_lowercase();
    let hint = Metadata {
        name: file.name.clone(),
        image: [".png", ".jpg", ".jpeg", ".webp"]
            .iter()
            .any(|suffix| extension.ends_with(suffix)),
    };
    if !workspace && !file.transcribe {
        watch(
            move || url(&path.get_value(), &[("metadata", "1")]),
            refresh,
            metadata,
        );
    }
    let preview = Memo::new(move |_| metadata.get().unwrap_or_else(|| Ok(hint.clone())));
    let original = file
        .path
        .replace("/workspace/file?", "/workspace/download?");
    let name = StoredValue::new(file.name);
    let label = move || {
        metadata.with(|value| {
            value
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .map_or_else(|| name.get_value(), |value| value.name.clone())
        })
    };
    let download_title = "Download original file";
    let icons = use_context::<Icons>().unwrap_or_default();
    view! {
        <div class="right-panel__preview-shell"><section class="k-section right-panel__preview-section">
            <div class="k-section__head">
                <h2 class="k-section__title"><span class="right-panel__preview-head">
                    <button type="button" class="k-icon-btn" aria-label="Close file" title="Back to files" on:click=move |_| close.run(())>
                        <span class="appearance-icon" inner_html=icons.back></span></button>
                    <span node_ref=title tabindex="-1" class="right-panel__path">{label}</span>
                </span></h2>
                <div class="k-section__actions"><a href=original download=label class="k-icon-btn" aria-label="Download original"
                    title=download_title><span class="appearance-icon" inner_html=icons.download></span></a></div>
            </div>
            {if file.transcribe {
                transcribe(path.get_value().replace("/panel/files/", "/files/")).into_any()
            } else {
                (move || match preview.get() {
                    Err(error) => retry(error, refresh).into_any(),
                    Ok(meta) if meta.image => image_preview(path.get_value(), meta.name).into_any(),
                    Ok(meta) if is_html(&meta.name) => html_preview(Some(chat), path.get_value(), meta.name).into_any(),
                    Ok(meta) => text_preview(path.get_value(), meta.name, false).into_any(),
                }).into_any()
            }}
        </section></div>
    }
}

fn image_preview(path: String, name: String) -> impl IntoView {
    let refresh = RwSignal::new(0_u32);
    let failed = RwSignal::new(false);
    let path = url(&path, &[("preview", "image")]);
    view! {
        <div class="right-panel__image-host">
            {move || {
                refresh.track();
                failed.set(false);
                view! { <img class="right-panel__image" src=path.clone() alt=name.clone() on:error=move |_| failed.set(true) /> }
            }}
            {move || failed.get().then(|| retry("Image preview could not load. Download the original file.".into(), refresh))}
        </div>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlViewMode {
    Preview,
    Sanitized,
    Source,
}

fn workspace_rel_path(file_url: &str) -> Option<String> {
    let query = file_url.split_once('?')?.1;
    let params = web_sys::UrlSearchParams::new_with_str(query).ok()?;
    params.get("path").filter(|p| !p.trim().is_empty())
}

pub(super) fn html_preview(chat: Option<Chat>, path: String, name: String) -> impl IntoView {
    let data = RwSignal::new(None::<Result<Value, String>>);
    let refresh = RwSignal::new(0_u32);
    let mode = RwSignal::new(HtmlViewMode::Preview);
    let opening_browser = RwSignal::new(false);
    let browser_error = RwSignal::new(String::new());
    let is_workspace = path.contains("/workspace/file?");
    let open_target = chat
        .filter(|c| is_workspace && c.machine().is_none())
        .and_then(|c| workspace_rel_path(&path).map(|rel| (c, rel)));
    let html_check = url(&path, &[("preview", "html")]);
    let interactive_check = url(&path, &[("preview", "interactive_meta")]);
    let sanitized_render = url(&path, &[("preview", "render")]);
    let interactive_render = if is_workspace {
        sanitized_render.clone()
    } else {
        url(&path, &[("preview", "interactive")])
    };
    let source_path = StoredValue::new(path);
    let file_name = StoredValue::new(name.clone());
    watch(
        move || match mode.get() {
            HtmlViewMode::Source => String::new(),
            HtmlViewMode::Preview if !is_workspace => interactive_check.clone(),
            HtmlViewMode::Preview | HtmlViewMode::Sanitized => html_check.clone(),
        },
        refresh,
        data,
    );
    let label = format!("Preview {name}");
    let icons = use_context::<Icons>().unwrap_or_default();
    view! {
        <div class="k-stack bs-root right-panel__html-host">
            <div class="right-panel__html-toolbar">
                <div class="right-panel__segmented" role="group" aria-label="HTML view mode">
                    <button type="button" class="k-btn k-btn--sm"
                        class:k-btn--primary=move || mode.get() == HtmlViewMode::Preview
                        class:k-btn--secondary=move || mode.get() != HtmlViewMode::Preview
                        aria-pressed=move || (mode.get() == HtmlViewMode::Preview).to_string()
                        on:click=move |_| mode.set(HtmlViewMode::Preview)>"Preview"</button>
                    {(!is_workspace).then(|| view! {
                        <button type="button" class="k-btn k-btn--sm"
                            class:k-btn--primary=move || mode.get() == HtmlViewMode::Sanitized
                            class:k-btn--secondary=move || mode.get() != HtmlViewMode::Sanitized
                            aria-pressed=move || (mode.get() == HtmlViewMode::Sanitized).to_string()
                            on:click=move |_| mode.set(HtmlViewMode::Sanitized)>"Sanitized"</button>
                    })}
                    <button type="button" class="k-btn k-btn--sm"
                        class:k-btn--primary=move || mode.get() == HtmlViewMode::Source
                        class:k-btn--secondary=move || mode.get() != HtmlViewMode::Source
                        aria-pressed=move || (mode.get() == HtmlViewMode::Source).to_string()
                        on:click=move |_| mode.set(HtmlViewMode::Source)>"Source"</button>
                </div>
                {open_target.map(|(chat, rel_path)| {
                    let globe = icons.globe.clone();
                    view! {
                        <button
                            type="button"
                            class="k-btn k-btn--sm k-btn--primary"
                            title="Serve locally and open in Browser panel (supports Three.js, CDN & ES modules)"
                            disabled=move || opening_browser.get()
                            on:click=move |_| {
                                if opening_browser.get_untracked() {
                                    return;
                                }
                                opening_browser.set(true);
                                browser_error.set(String::new());
                                let endpoint = format!("{}/panel/workspace/open-browser", chat.base());
                                let body = json!({ "path": rel_path });
                                let title = file_name.get_value();
                                leptos::task::spawn_local(async move {
                                    let res = crate::api::post::<Value>(&endpoint, &body).await;
                                    let _ = opening_browser.try_set(false);
                                    match res {
                                        Ok(val) => {
                                            if let Some(live_url) = val["url"].as_str().filter(|s| !s.is_empty()) {
                                                let _ = results::open(
                                                    chat,
                                                    results::ResultTarget {
                                                        view: results::Kind::Url,
                                                        path: live_url.to_owned(),
                                                        name: title,
                                                        agent: None,
                                                    },
                                                );
                                            } else {
                                                let _ = browser_error.try_set("Preview server returned no URL.".into());
                                            }
                                        }
                                        Err(msg) => {
                                            let _ = browser_error.try_set(msg);
                                        }
                                    }
                                });
                            }
                        >
                            <span class="appearance-icon" inner_html=globe></span>
                            <span>{move || if opening_browser.get() { "Opening..." } else { "Open in Browser" }}</span>
                        </button>
                    }
                })}
                <button
                    type="button"
                    class="k-btn k-btn--sm k-btn--ghost right-panel__html-reload"
                    aria-label="Reload preview"
                    title="Reload preview"
                    on:click=move |_| refresh.update(|n| *n = n.wrapping_add(1))
                >
                    <svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"></path>
                        <path d="M21 3v5h-5"></path>
                        <path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"></path>
                        <path d="M8 16H3v5"></path>
                    </svg>
                    <span>"Reload"</span>
                </button>
            </div>
            {move || {
                let err = browser_error.get();
                (!err.is_empty()).then(|| view! {
                    <div class="k-alert is-error" role="alert">{err}</div>
                })
            }}
            <section class="k-stack right-panel__html-stage" aria-label=label>
                {move || match mode.get() {
                    HtmlViewMode::Source => {
                        let _ = refresh.get();
                        text_preview(source_path.get_value(), file_name.get_value(), true).into_any()
                    }
                    HtmlViewMode::Preview => match data.get() {
                        Some(Ok(_)) => {
                            let render_src = interactive_render.clone();
                            view! {
                                {move || {
                                    let _ = refresh.get();
                                    view! {
                                        <iframe
                                            title=format!("Visual preview {}", file_name.get_value())
                                            sandbox="allow-scripts"
                                            referrerpolicy="no-referrer"
                                            class="right-panel__preview right-panel__preview--workspace conversation-html-preview"
                                            src=render_src.clone()
                                        ></iframe>
                                    }
                                }}
                            }.into_any()
                        }
                        Some(Err(message)) => retry(message, refresh).into_any(),
                        None => view! { <p role="status">"Loading preview..."</p> }.into_any(),
                    },
                    HtmlViewMode::Sanitized => match data.get() {
                        Some(Ok(_)) => {
                            let render_src = sanitized_render.clone();
                            view! {
                                <p class="k-field__hint">"Sanitized preview — scripts, forms, and external assets are stripped. Switch to Preview for interactive sandbox or Source to read raw HTML."</p>
                                {move || {
                                    let _ = refresh.get();
                                    view! {
                                        <iframe
                                            title=format!("Visual preview {}", file_name.get_value())
                                            sandbox=""
                                            referrerpolicy="no-referrer"
                                            class="right-panel__preview conversation-html-preview"
                                            src=render_src.clone()
                                        ></iframe>
                                    }
                                }}
                            }.into_any()
                        }
                        Some(Err(message)) => retry(message, refresh).into_any(),
                        None => view! { <p role="status">"Loading preview..."</p> }.into_any(),
                    },
                }}
            </section>
        </div>
    }
}

fn text_preview(path: String, name: String, force_raw: bool) -> impl IntoView {
    let first = RwSignal::new(None::<Result<TextPage, String>>);
    let continuation = RwSignal::new(None::<TextPage>);
    let refresh = RwSignal::new(0_u32);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let endpoint = StoredValue::new(url(&path, &[("preview", "text")]));
    watch(move || endpoint.get_value(), refresh, first);
    Effect::new(move |_| {
        first.track();
        continuation.set(None);
        error.set(String::new());
    });
    let more = move |_| {
        if busy.get_untracked() {
            return;
        }
        let previous = continuation
            .get_untracked()
            .or_else(|| first.get_untracked().and_then(Result::ok));
        let Some(previous) = previous else {
            return;
        };
        let Some((offset, digest)) = previous.next_offset.zip(previous.digest.as_deref()) else {
            return;
        };
        let url = url(
            &endpoint.get_value(),
            &[("offset", &offset.to_string()), ("digest", digest)],
        );
        let current = first.get_untracked();
        error.set(String::new());
        busy.set(true);
        leptos::task::spawn_local(async move {
            let response = get::<TextPage>(&url).await;
            if busy.is_disposed() {
                return;
            }
            if first.get_untracked() == current {
                match response {
                    Ok(mut page) => {
                        page.text.insert_str(0, &previous.text);
                        continuation.set(Some(page));
                    }
                    Err(reason) => error.set(reason.message),
                }
            }
            busy.set(false);
        });
    };
    let markdown = !force_raw
        && [".md", ".mdown"]
            .iter()
            .any(|ext| name.to_ascii_lowercase().ends_with(ext));
    let pdf = !force_raw && name.to_ascii_lowercase().ends_with(".pdf");
    let scope = path
        .split("/panel/")
        .next()
        .filter(|prefix| prefix.len() < path.len())
        .or_else(|| path.split("/files/").next())
        .unwrap_or_default()
        .to_owned();
    view! {
        <div class="right-panel__text-host">
            {move || match first.get() {
                Some(Ok(page)) => {
                    let text = continuation.get().unwrap_or(page).text;
                    if markdown {
                        view! { <div class="right-panel__markdown-host">{super::super::body(text, scope.clone())}</div> }.into_any()
                    } else {
                        view! {
                            {pdf.then(|| view! { <p class="k-field__hint">"Extracted PDF text. Layout, images and scanned pages are not included."</p> })}
                            <pre class="k-code conversation-preview-code" role="region" tabindex="0" aria-label=format!("Contents of {name}")>{if text.is_empty() { "(Empty file)".into() } else { text }}</pre>
                        }.into_any()
                    }
                }
                Some(Err(message)) => retry(message, refresh).into_any(),
                None => loading("Loading preview...").into_any(),
            }}
            <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy on:click=more
                hidden=move || continuation.get().or_else(|| first.get().and_then(Result::ok)).is_none_or(|page| page.next_offset.is_none())>"Load more text"</button>
        </div>
    }
}

fn transcribe(path: String) -> impl IntoView {
    let open = RwSignal::new(false);
    view! {
        <details class="k-collapsible conversation-disclosure" on:toggle=move |event| {
            if let Some(details) = event.target().and_then(|target| target.dyn_into::<web_sys::HtmlDetailsElement>().ok()) { open.set(details.open()); }
        }>
            <summary class="k-collapsible__trigger">"Transcribe"</summary>
            {move || open.get().then(|| transcription_controls(path.clone()))}
        </details>
    }
}

fn transcription_controls(path: String) -> impl IntoView {
    let data = RwSignal::new(None::<Result<Value, String>>);
    let refresh = RwSignal::new(0_u32);
    let busy = RwSignal::new(false);
    let consent = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let base = StoredValue::new(path);
    let endpoint = StoredValue::new(format!("{}?transcription=1", base.get_value()));
    watch(move || endpoint.get_value(), refresh, data);
    let command = move |cancel: bool| {
        if busy.get_untracked() {
            return;
        }
        let Some(Ok(info)) = data.get_untracked() else {
            return;
        };
        let operation = &info["operation"];
        let state = operation["status"].as_str();
        let payload = if cancel {
            let Some(id) = operation["id"]
                .as_str()
                .filter(|_| state == Some("pending"))
            else {
                return;
            };
            json!({"action":"cancel","id":id})
        } else {
            if !consent.get_untracked()
                || !info["format"].is_string()
                || !operation.is_null() && !matches!(state, Some("uncertain" | "cancelled"))
            {
                return;
            }
            let Some(provider) = info["provider"]["id"].as_str() else {
                return;
            };
            let Some(id) = uuid() else {
                return;
            };
            let mut payload = json!({"id":id,"provider":provider,"consent":true});
            if let Some(prior) = operation["id"].as_str() {
                payload["retryOf"] = json!(prior);
            }
            payload
        };
        let endpoint = endpoint.get_value();
        consent.set(false);
        error.set(String::new());
        busy.set(true);
        leptos::task::spawn_local(async move {
            match post::<Value>(&endpoint, &payload.to_string()).await {
                Ok(operation) => {
                    let mut info = info;
                    info["operation"] = operation;
                    data.try_set(Some(Ok(info)));
                }
                Err(_) => {
                    data.try_set(None);
                    error.try_set(if cancel { "Cancellation is unconfirmed. Reload status before trying again." }
                        else { "Delivery is unconfirmed. Reload status; do not resend until status is known." }.into());
                }
            }
            busy.try_set(false);
        });
    };
    let reload = move |_| {
        consent.set(false);
        error.set(String::new());
        refresh.update(|n| *n = n.wrapping_add(1));
    };
    view! { <section class="k-stack bs-root set4-transcription">
        <div class="set4-transcription__head"><span class="k-field__hint">"File transcription"</span>
            <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=busy on:click=reload>"Reload transcription status"</button></div>
        <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
        {move || match data.get() {
            None if error.with(String::is_empty) => loading("Loading transcription...").into_any(),
            None => ().into_any(),
            Some(Err(error)) => retry(error, refresh).into_any(),
            Some(Ok(value)) => {
                let operation = &value["operation"];
                let status = operation["status"].as_str();
                let waiting = status == Some("pending");
                let ready = value["provider"]["id"].is_string() && value["format"].is_string() && (operation.is_null() || matches!(status, Some("uncertain" | "cancelled")));
                let provider = value["provider"]["origin"].as_str().unwrap_or_default();
                let model = value["provider"]["model"].as_str().unwrap_or_default();
                let video = matches!(value["format"].as_str(), Some("mp4" | "webm"));
                let download = operation["result"]["id"].as_str().zip(operation["result"]["name"].as_str()).filter(|(id, _)| protocol::id(id)).and_then(|(id, name)| {
                    let path = base.get_value();
                    Some((format!("{}/{id}", path.rsplit_once('/')?.0), name.to_owned()))
                });
                let notice = match status {
                    Some("pending") => Some("Processing. Closing keeps transcription running."),
                    Some("cancelled") => Some("Cancelled in Minarbot. Provider may still process or bill this request. New attempts may incur another charge."),
                    Some("uncertain") => Some("The previous result is uncertain. Check the provider before retrying. A new request may incur another charge."),
                    _ => None,
                };
                view! {
                    {value["provider"].is_null().then(|| view! { <p class="k-field__hint">"Transcription unavailable. No provider configured."</p> })}
                    {value["format"].is_null().then(|| view! { <p class="k-field__hint">"Unsupported file. WAV, MP3, FLAC, OGG, WebM or M4A/MP4, up to 10 MiB."</p> })}
                    {video.then(|| view! { <p class="k-field__hint">"Whole file is sent, including any video. Provider must support its format and codec."</p> })}
                    {notice.map(|notice| view! { <p role="status">{notice}</p> })}
                    {waiting.then(|| view! { <button class="k-btn k-btn--sm k-btn--secondary" type="button" disabled=busy on:click=move |_| command(true)>"Cancel transcription"</button> })}
                    {download.map(|(href, name)| view! { <a class="k-link" href=href download=name>"Download transcript"</a> })}
                    {ready.then(|| view! {
                        <p class="k-field__hint">{format!("{provider} · {model} · Cost unknown")}</p>
                        <label class="k-inline"><input type="checkbox" disabled=busy prop:checked=consent on:change=move |event| consent.set(event_target_checked(&event)) />
                            {format!("Send this file to {provider}{}{}.", if video { " (including any video)" } else { "" },
                                if operation.is_null() { "" } else { " and accept a possible additional charge" })}
                        </label>
                        <button type="button" class="k-btn k-btn--sm k-btn--primary" disabled=move || busy.get() || !consent.get()
                            on:click=move |_| command(false)>"Transcribe"</button>
                    })}
                }.into_any()
            }
        }}
    </section> }
}
