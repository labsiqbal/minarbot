//! Composer attachments: uploads, the names and image flags the composer
//! shows, and the thumbnail tiles above the message box.

use super::*;

/// A composer attachment as the composer shows it.
#[derive(Clone)]
pub(super) struct Picked {
    name: String,
    /// The server can show an image preview (PNG, JPEG or WebP).
    image: bool,
}

pub(super) type Picks = RwSignal<HashMap<String, Picked>>;

fn previewable(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/webp")
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = MinarbotConversation, catch)]
    async fn upload(
        path: &str,
        file: web_sys::File,
    ) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>;
}

pub(super) fn files(
    chat: Chat,
    selected: web_sys::FileList,
    uploading: RwSignal<bool>,
    file_names: Picks,
) {
    upload_files(
        chat,
        (0..selected.length())
            .filter_map(|index| selected.get(index))
            .collect(),
        uploading,
        file_names,
    );
}

pub(super) fn upload_files(
    chat: Chat,
    selected: Vec<web_sys::File>,
    uploading: RwSignal<bool>,
    file_names: Picks,
) {
    if chat.locked() || uploading.get_untracked() {
        return;
    }
    let length = selected.len();
    if length + chat.files.with_untracked(Vec::len) > MAX_FILES {
        chat.error.set("Attach up to four files.".into());
        return;
    }
    if length == 0 {
        return;
    }
    uploading.set(true);
    let path = format!("{}/files", chat.base());
    leptos::task::spawn_local(async move {
        for file in selected {
            let picked = Picked {
                name: file.name(),
                image: previewable(&file.type_()),
            };
            let result = upload(&path, file).await;
            if chat.files.is_disposed() {
                return;
            }
            match result {
                Ok(value) => {
                    if let Some(id) = value.as_string().filter(|id| protocol::id(id)) {
                        let mut files = chat.files.get_untracked();
                        if !files.contains(&id) {
                            file_names.update(|names| {
                                names.insert(id.clone(), picked);
                            });
                            files.push(id);
                            chat.attach(files);
                        }
                    }
                }
                Err(reason) => {
                    chat.error.set(
                        reason
                            .as_string()
                            .unwrap_or_else(|| "Upload failed.".into()),
                    );
                    break;
                }
            }
        }
        uploading.set(false);
    });
}

/// Names and image flags for the composer's attachments, loaded from the
/// conversation's file list when an attachment was not picked here.
pub(super) fn names(chat: Chat, attachments: Memo<Vec<String>>) -> Picks {
    let file_names: Picks = RwSignal::new(HashMap::new());
    Effect::new(move |_| {
        if attachments.with(|ids| {
            file_names.with_untracked(|names| ids.iter().all(|id| names.contains_key(id)))
        }) {
            return;
        }
        let path = format!("{}/files", chat.base());
        leptos::task::spawn_local(async move {
            if let Ok(list) = get::<Vec<FileRef>>(&path).await {
                file_names.try_update(|names| {
                    names.extend(list.into_iter().map(|file| {
                        let picked = Picked {
                            name: file.name,
                            image: file.image,
                        };
                        (file.id, picked)
                    }))
                });
            }
        });
    });
    file_names
}

pub(super) fn tiles(
    chat: Chat,
    attachments: Memo<Vec<String>>,
    file_names: Picks,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let attachment_icons = StoredValue::new((icons.file.clone(), icons.close.clone()));
    view! {
                    <div class="composer-attachments" role="group" aria-label="Composer attachments" hidden=move || attachments.with(Vec::is_empty)>
                        {move || attachments.get().into_iter().map(|id| {
                            let picked = file_names.with(|names| names.get(&id).cloned());
                            let image = picked.as_ref().is_some_and(|picked| picked.image);
                            let title = picked.map_or_else(|| "Attachment".into(), |picked| picked.name);
                            let failed = RwSignal::new(false);
                            let source = format!("{}/files/{id}?preview=image", chat.base());
                            let (file_icon, close_icon) = attachment_icons.get_value();
                            let shown = title.clone();
                            let remove_label = format!("Remove {title}");
                            view! {
                                <span class="composer-attachment" class:is-image=move || image && !failed.get() title=title.clone()>
                                    {move || if image && !failed.get() {
                                        view! { <img class="composer-attachment__image" src=source.clone() alt=shown.clone() on:error=move |_| failed.set(true) /> }.into_any()
                                    } else {
                                        view! {
                                            <span class="composer-attachment__icon appearance-icon" aria-hidden="true" inner_html=file_icon.clone()></span>
                                            <span class="composer-attachment__name">{shown.clone()}</span>
                                        }.into_any()
                                    }}
                                    <button type="button" class="composer-attachment__remove" disabled=move || chat.locked()
                                        aria-label=remove_label on:click=move |_| {
                                            let mut files = chat.files.get_untracked();
                                            files.retain(|file| *file != id); chat.attach(files);
                                        }><span class="appearance-icon" aria-hidden="true" inner_html=close_icon></span></button>
                                </span>
                            }
                        }).collect_view()}
                    </div>
    }
}
