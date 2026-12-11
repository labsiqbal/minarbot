//! Send-to-agent capture handoff and Computer-unavailable Browser fallback.

use super::{available_computer, BrowserCmd, BrowserTabs};
use crate::conversation::{
    files, history,
    panels::{computer_panel, ComputerStatus},
    post, protocol, results, transfer, Chat, MAX_FILES,
};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CapturedPage {
    pub url: String,
    pub title: String,
    pub text: String,
    pub screenshot_b64: Option<String>,
}

pub(super) fn trigger_send_to_agent(chat: Chat, tabs: BrowserTabs) {
    let url = tabs.active_url();
    if url.is_empty() {
        return;
    }
    if tabs.live_mounted.get_untracked() {
        tabs.sending.set(true);
        tabs.notice.set(None);
        tabs.push_cmd(BrowserCmd::CapturePage {
            include_screenshot: true,
        });
    } else {
        let title = tabs
            .tabs
            .with_untracked(|items| {
                let key = tabs.active_key.get_untracked();
                items
                    .iter()
                    .find(|t| t.key == key)
                    .map(|t| t.title.clone())
                    .unwrap_or_default()
            });
        apply_capture(
            chat,
            tabs,
            CapturedPage {
                url,
                title,
                text: String::new(),
                screenshot_b64: None,
            },
        );
    }
}

pub(super) fn apply_capture(chat: Chat, tabs: BrowserTabs, page: CapturedPage) {
    let existing = chat.draft.get_untracked();
    let mut block = String::from("Shared from Browser panel (no cookies/session):\n");
    block.push_str(&format!("URL: {}\n", page.url));
    if !page.title.trim().is_empty() {
        block.push_str(&format!("Title: {}\n", page.title.trim()));
    }
    let trimmed_text = page.text.trim();
    if !trimmed_text.is_empty() {
        let excerpt: String = trimmed_text.chars().take(4000).collect();
        block.push_str("\nPage text:\n");
        block.push_str(&excerpt);
        if trimmed_text.chars().count() > 4000 {
            block.push_str("\n…");
        }
    }
    let next_draft = if existing.trim().is_empty() {
        block
    } else {
        format!("{}\n\n{block}", existing.trim_end())
    };
    chat.draft(next_draft);
    request_animation_frame(move || history::focus_element(".composer__input"));

    let Some(b64) = page.screenshot_b64.filter(|s| !s.is_empty()) else {
        tabs.sending.set(false);
        tabs.notice
            .set(Some("Sent page URL & text to composer (no cookies shared).".into()));
        return;
    };
    if chat.locked() || chat.files.with_untracked(Vec::len) >= MAX_FILES {
        tabs.sending.set(false);
        tabs.notice
            .set(Some("Sent page URL & text to composer (no cookies shared).".into()));
        return;
    }
    let Some(file) = jpeg_file_from_base64(&b64, "browser-snapshot.jpg") else {
        tabs.sending.set(false);
        tabs.notice
            .set(Some("Sent page URL & text to composer (no cookies shared).".into()));
        return;
    };
    let path = format!("{}/files", chat.base());
    leptos::task::spawn_local(async move {
        let uploaded = transfer::upload(&path, "browser-snapshot.jpg", &file).await;
        if chat.files.is_disposed() {
            return;
        }
        if let Ok(id) = uploaded {
            if protocol::id(&id) {
                let mut files = chat.files.get_untracked();
                if !files.contains(&id) && files.len() < MAX_FILES {
                    files.push(id);
                    chat.attach(files);
                }
            }
            let _ = tabs.notice.try_set(Some(
                "Sent URL, page text & screenshot to composer (no cookies shared).".into(),
            ));
        } else {
            let _ = tabs.notice.try_set(Some(
                "Sent page URL & text to composer (screenshot upload skipped).".into(),
            ));
        }
        let _ = tabs.sending.try_set(false);
    });
}

fn jpeg_file_from_base64(b64: &str, name: &str) -> Option<web_sys::File> {
    let raw = window().atob(b64).ok()?;
    let bytes: Vec<u8> = raw.bytes().collect();
    let array = js_sys::Uint8Array::from(bytes.as_slice());
    let parts = js_sys::Array::of1(&array.into());
    let opts = web_sys::FilePropertyBag::new();
    opts.set_type("image/jpeg");
    web_sys::File::new_with_u8_array_sequence_and_options(&parts, name, &opts)
        .ok()
        .or_else(|| {
            let blob_opts = web_sys::BlobPropertyBag::new();
            blob_opts.set_type("image/jpeg");
            let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &blob_opts)
                .ok()?;
            blob.dyn_into::<web_sys::File>().ok()
        })
}

pub(super) fn fallback_to_browser_panel(chat: Chat, url: String, title: String) {
    let name = if title.is_empty() { url.clone() } else { title };
    chat.tab.set("browser");
    results::open(
        chat,
        results::ResultTarget {
            view: results::Kind::Url,
            path: url,
            name,
            agent: None,
        },
    );
    chat.url_open_seq.update(|n| *n = n.wrapping_add(1));
}

pub(in crate::conversation) fn result_preview(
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
    let agent = available_computer(computer, status);
    let opened = RwSignal::new(None::<Result<(), String>>);
    let comp_url = StoredValue::new(target.path);
    let comp_title = StoredValue::new(title.clone());
    let fell_back = StoredValue::new(false);
    Effect::new(move |_| {
        let ready_status = status.with(Option::is_some);
        if agent.get().is_none()
            && (computer.get().is_none() || ready_status)
            && !fell_back.get_value()
        {
            fell_back.set_value(true);
            fallback_to_browser_panel(chat, comp_url.get_value(), comp_title.get_value());
            return;
        }
        let Some(agent) = agent.get() else {
            return;
        };
        let path = comp_url.get_value();
        let endpoint = format!("/api/agents/{agent}/computer/open-url");
        opened.set(None);
        leptos::task::spawn_local(async move {
            let result = post::<Value>(&endpoint, &json!({"url":path}).to_string()).await;
            opened.try_set(Some(result.map(|_| ()).map_err(|error| error.message)));
        });
    });

    view! {
        <div class="right-panel__body k-stack">
            <div class="right-panel__preview-head">
                {files::back(chat, "Back to files")}
                <span class="right-panel__path">{title}</span>
            </div>
            <div class="k-stack">
                {move || match (agent.get(), opened.get()) {
                    (None, _) if computer.get().is_some() && status.with(Option::is_none) => view! { <p role="status">"Checking Computer…"</p> }.into_any(),
                    (None, _) => view! { <p role="status">"Opening in Browser panel (Computer not set up)…"</p> }.into_any(),
                    (Some(_), None) => view! { <p role="status">"Opening page in Computer..."</p> }.into_any(),
                    (Some(_), Some(Err(message))) => view! {
                        <div class="k-stack">
                            <p role="status">{message}</p>
                            <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                                on:click=move |_| fallback_to_browser_panel(chat, comp_url.get_value(), comp_title.get_value())>
                                "Open in Browser panel"
                            </button>
                        </div>
                    }.into_any(),
                    (Some(agent), Some(Ok(()))) => computer_panel(agent, chat.config.with_value(|config| config.agent.as_ref().map_or_else(|| config.name.clone(), |agent| agent.name.clone())), false, Some(comp_url.get_value())).into_any(),
                }}
            </div>
        </div>
    }
}
