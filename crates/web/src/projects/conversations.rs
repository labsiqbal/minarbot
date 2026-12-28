use super::{Commands, Project, Thread};
use crate::{
    api,
    connection_ui::{self as ui, Menu, MenuItem, Select, UiAction},
};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct FolderListing {
    path: String,
    parent: Option<String>,
    folders: Vec<FolderEntry>,
}

#[derive(Deserialize)]
struct FolderEntry {
    name: String,
    path: String,
}

pub(super) fn folder_browser(on_select: Callback<String>, open: RwSignal<bool>) -> impl IntoView {
    folder_browser_on(crate::machine_scope::current(), on_select, open)
}

pub(crate) fn folder_browser_on(
    machine: Option<String>,
    on_select: Callback<String>,
    open: RwSignal<bool>,
) -> impl IntoView {
    let listing = RwSignal::new(None::<Result<FolderListing, String>>);
    let machine = StoredValue::new(machine);
    let container = NodeRef::<leptos::html::Section>::new();
    request_animation_frame(move || {
        if let Some(el) = container.get_untracked() {
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
            el.scroll_into_view_with_scroll_into_view_options(&options);
        }
    });
    let read = move |folder: Option<String>| {
        listing.set(None);
        let base =
            crate::machine_scope::api_on(machine.get_value().as_deref(), "/api/project-folders");
        leptos::task::spawn_local(async move {
            let mut url = base;
            if let Some(folder) = folder {
                if let Ok(query) = web_sys::UrlSearchParams::new() {
                    query.set("path", &folder);
                    url.push('?');
                    url.push_str(&query.to_string().as_string().unwrap_or_default());
                }
            }
            listing.try_set(Some(api::read(&url).await));
        });
    };
    read(None);
    view! {
        <section class="project-browser" node_ref=container aria-label="Choose existing folder">
            <div class="k-row-actions">
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=move || listing.with(|value| !matches!(value, Some(Ok(data)) if data.parent.is_some()))
                    on:click=move |_| read(listing.with_untracked(|value| value.as_ref().and_then(|value| value.as_ref().ok()).and_then(|data| data.parent.clone())))>"Parent folder"</button>
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=move || listing.with(|value| !matches!(value, Some(Ok(data)) if data.parent.is_some()))
                    on:click=move |_| {
                        if let Some(folder) = listing.with_untracked(|value| value.as_ref().and_then(|value| value.as_ref().ok()).map(|data| data.path.clone())) {
                            on_select.run(folder);
                            open.set(false);
                        }
                    }>"Use this folder"</button>
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| open.set(false)>"Close browser"</button>
            </div>
            {move || listing.with(|listing| match listing {
                None => view! { <p role="status">"Loading folders..."</p> }.into_any(),
                Some(Err(error)) => view! { <p role="alert">{error.clone()}</p> }.into_any(),
                Some(Ok(data)) => view! {
                    <p class="project-path">{data.path.clone()}</p>
                    <div class="k-card">{data.folders.iter().map(|entry| {
                        let folder = entry.path.clone();
                        view! { <button type="button" class="k-row k-row--button" on:click=move |_| read(Some(folder.clone()))>{entry.name.clone()}</button> }
                    }).collect_view()}</div>
                    {data.folders.is_empty().then(|| view! { <p class="k-field__hint">"No available subfolders."</p> })}
                }.into_any(),
            })}
        </section>
    }
}

#[derive(Clone, Deserialize)]
struct ThreadDetail {
    id: String,
    name: String,
    #[serde(default)]
    archived: u8,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    active: bool,
}

fn folder_label(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(path)
}

fn new_id() -> Option<String> {
    js_sys::Reflect::get(&window(), &"crypto".into())
        .ok()
        .and_then(|crypto| {
            let method = js_sys::Reflect::get(&crypto, &"randomUUID".into()).ok()?;
            let func = js_sys::Function::from(method);
            func.call0(&crypto).ok()?.as_string()
        })
}

pub(super) fn section(
    project: StoredValue<Project>,
    commands: Commands,
    folder: RwSignal<String>,
    locked: impl Fn() -> bool + Copy + Send + Sync + 'static,
    member_name: impl Fn(&str) -> String + Copy + Send + Sync + 'static,
    on_new: Callback<()>,
) -> impl IntoView {
    let show_archived = RwSignal::new(false);
    let machine = StoredValue::new(crate::machine_scope::current());
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let editing = RwSignal::new(None::<(ThreadDetail, &'static str)>);
    let new_name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());

    let start_action = Callback::new(move |(thread_id, action): (String, &'static str)| {
        if busy.get_untracked() || locked() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        let url = crate::machine_scope::api_on(
            machine.get_value().as_deref(),
            &format!("/api/threads/{thread_id}"),
        );
        leptos::task::spawn_local(async move {
            let result = api::read::<ThreadDetail>(&url).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match result {
                Ok(detail) => {
                    if detail.active && action == "delete" {
                        error
                            .set("Stop unfinished turns before deleting this conversation.".into());
                        return;
                    }
                    new_name.set(detail.name.clone());
                    editing.set(Some((detail, action)));
                    if let Some(dialog) = dialog.get_untracked() {
                        let _ = dialog.show_modal();
                    }
                }
                Err(reason) => error.set(reason),
            }
        });
    });

    let submit_action = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let Some((detail, action)) = editing.get_untracked() else {
            return;
        };
        let Some(request_id) = new_id() else {
            error.set("Could not create a request ID.".into());
            return;
        };
        let name = new_name.get_untracked();
        let operation = if action == "delete" { "delete" } else { "edit" };
        let body = if action == "delete" {
            json!({ "id": request_id, "revision": detail.revision })
        } else {
            json!({
                "id": request_id,
                "revision": detail.revision,
                "name": name.trim(),
                "archived": action == "archive" || (action == "rename" && detail.archived != 0),
            })
        };
        let endpoint = crate::machine_scope::api_on(
            machine.get_value().as_deref(),
            &format!("/api/threads/{}/{operation}", detail.id),
        );
        busy.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            let result = api::command::<Value>(&endpoint, body).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match result {
                Ok(_) => {
                    if let Some(dialog) = dialog.get_untracked() {
                        dialog.close();
                    }
                    editing.set(None);
                    commands.version.update(|version| *version += 1);
                    if let Ok(event) = web_sys::Event::new("minarbot:projects-changed") {
                        let _ = window().dispatch_event(&event);
                    }
                }
                Err(reason) => error.set(reason),
            }
        });
    };

    let has_archived = project.with_value(|project| project.threads.iter().any(|t| t.archived));
    let render_row = move |thread: &Thread| {
        let archived = thread.archived;
        let needs_you =
            crate::shell::needs_you(machine.get_value(), thread.id.clone(), thread.needs_you);
        let mut meta = member_name(&thread.agent);
        if let Some(dir) = thread.folder.as_deref().filter(|dir| !dir.is_empty()) {
            meta.push_str(" · ");
            meta.push_str(folder_label(dir));
        }
        let thread_id = thread.id.clone();
        let menu_label = format!("Actions for {}", thread.name);
        let rename_id = thread_id.clone();
        let archive_id = thread_id.clone();
        let delete_id = thread_id.clone();
        let items = vec![
            MenuItem::new(
                "Rename",
                UiAction::new(move |()| start_action.run((rename_id.clone(), "rename"))),
            ),
            MenuItem::new(
                if archived { "Restore" } else { "Archive" },
                UiAction::new(move |()| {
                    start_action.run((
                        archive_id.clone(),
                        if archived { "restore" } else { "archive" },
                    ))
                }),
            ),
            MenuItem::new(
                "Delete",
                UiAction::new(move |()| start_action.run((delete_id.clone(), "delete"))),
            )
            .danger(),
        ];
        let thread_href = crate::machine_scope::page_on(
            machine.get_value().as_deref(),
            &format!("/agents/{}/conversations/{}", thread.agent, thread.id),
        );
        view! {
            <div class="k-row is-clickable" class:project-section--archived=archived>
                <a class="k-row__main" href=thread_href>
                    <span class="k-row__text">
                        <span class="k-row__title">{thread.name.clone()}</span>
                        <span class="k-row__meta">
                            <span>{meta}</span>
                            {archived.then(|| view! { <span class="k-badge is-neutral">"Archived"</span> })}
                        </span>
                    </span>
                    {move || needs_you.get().then(|| view! { <span class="k-badge is-warn">"Needs you"</span> })}
                </a>
                <div class="project-section__actions">
                    <Menu label=menu_label items=items disabled=move || locked() || busy.get() />
                </div>
            </div>
        }
    };

    view! {
        <section class="k-section">
            <div class="k-section__head">
                <h2 class="k-section__title">"Conversations"</h2>
                <div class="k-section__actions">
                    {has_archived.then(|| view! {
                        <label class="k-inline project-archived-toggle">
                            <input type="checkbox" id="project-show-archived-threads" name="show_archived_threads"
                                prop:checked=show_archived
                                on:change=move |event| show_archived.set(event_target_checked(&event)) />
                            <span>"Show archived"</span>
                        </label>
                    })}
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked on:click=move |_| on_new.run(())>
                        <crate::connection_ui::Icon name="plus" />"New conversation"
                    </button>
                </div>
            </div>
            <p class="k-field__hint">"1-on-1 project threads with a single agent using this project's folders and apps (unlike multi-agent Sections above)."</p>
            <Show when=move || !error.with(String::is_empty)>
                <ui::Alert>{error}</ui::Alert>
            </Show>
            {project.with_value(|row| (row.folders.len() > 1).then(|| view! {
                <Select name="project-conversation-folder" label="Conversation folder" value=folder.into()
                    options=Signal::stored(row.folders.iter().map(|path| (path.clone(), path.clone())).collect())
                    change=Callback::new(move |path| folder.set(path)) />
            }))}
            {move || {
                let include_archived = show_archived.get();
                project.with_value(|project| {
                    let visible: Vec<_> = project
                        .threads
                        .iter()
                        .filter(|thread| !thread.archived || include_archived)
                        .collect();
                    if visible.is_empty() {
                        view! { <p class="k-field__hint">{if has_archived { "No active conversations" } else { "No conversations" }}</p> }.into_any()
                    } else {
                        view! { <div class="k-card">{visible.into_iter().map(render_row).collect_view()}</div> }.into_any()
                    }
                })
            }}
            <dialog node_ref=dialog class="conversation-dialog" aria-labelledby="project-thread-action-title"
                on:cancel=move |event: web_sys::Event| { if busy.get_untracked() { event.prevent_default(); } }>
                <form class="k-stack" on:submit=submit_action>
                    <h3 id="project-thread-action-title" class="conversation-dialog__title">
                        {move || editing.with(|entry| entry.as_ref().map_or("Conversation", |(_, action)| match *action {
                            "delete" => "Delete conversation",
                            "archive" => "Archive conversation",
                            "restore" => "Restore conversation",
                            _ => "Rename conversation",
                        }))}
                    </h3>
                    <label class="k-field" hidden=move || editing.with(|entry| entry.as_ref().is_none_or(|(_, action)| *action != "rename"))>
                        <span class="k-field__label">"Conversation name"</span>
                        <input class="k-input" id="project-thread-rename" name="name" maxlength="80" required prop:value=new_name
                            on:input=move |event| new_name.set(event_target_value(&event)) />
                    </label>
                    <p class="conversation-dialog__desc" hidden=move || editing.with(|entry| entry.as_ref().is_none_or(|(_, action)| *action == "rename"))>
                        {move || editing.with(|entry| entry.as_ref().map(|(_, action)| match *action {
                            "delete" => "Delete this conversation and its history? This cannot be undone.",
                            "archive" => "Archive this conversation and stop unfinished work?",
                            "restore" => "Restore this conversation to active conversations?",
                            _ => "",
                        }))}
                    </p>
                    <Show when=move || !error.with(String::is_empty)>
                        <ui::Alert>{error}</ui::Alert>
                    </Show>
                    <div class="k-row-actions">
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=busy
                            on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { dialog.close(); } }>"Cancel"</button>
                        <button type="submit"
                            class=move || if editing.with(|e| e.as_ref().is_some_and(|(_, a)| *a == "delete")) {
                                "k-btn k-btn--sm k-btn--danger"
                            } else {
                                "k-btn k-btn--sm k-btn--primary"
                            }
                            disabled=busy>
                            {move || editing.with(|entry| entry.as_ref().map_or("Confirm", |(_, action)| match *action {
                                "delete" => "Delete",
                                "archive" => "Archive",
                                "restore" => "Restore",
                                _ => "Save",
                            }))}
                        </button>
                    </div>
                </form>
            </dialog>
        </section>
    }
}
