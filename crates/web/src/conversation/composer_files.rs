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

const TOO_MANY: &str = "Attach up to four files.";

/// Files the owner adds to the next message. Files that arrive while the composer cannot
/// take them, because a message is sending or another upload is running, wait here and
/// upload once it can, so a paste or drop during a send is kept.
#[derive(Clone, Copy)]
pub(super) struct Incoming {
    chat: Chat,
    held: RwSignal<Vec<web_sys::File>, LocalStorage>,
}

impl Incoming {
    pub(super) fn new(chat: Chat, uploading: RwSignal<bool>, file_names: Picks) -> Self {
        let held = RwSignal::new_local(Vec::new());
        Effect::new(move |_| {
            if held.with(Vec::is_empty) || chat.locked() || uploading.get() {
                return;
            }
            let files = held.try_update(std::mem::take).unwrap_or_default();
            if files.len() + chat.files.with_untracked(Vec::len) > MAX_FILES {
                chat.error.set(TOO_MANY.into());
                return;
            }
            upload(chat, files, uploading, file_names);
        });
        Self { chat, held }
    }

    /// Adds the files in `list`, up to four per message.
    pub(super) fn add(self, list: web_sys::FileList) {
        if self.chat.config.with_value(|config| config.archived) {
            return;
        }
        let selected: Vec<_> = (0..list.length())
            .filter_map(|index| list.get(index))
            .collect();
        if selected.is_empty() {
            return;
        }
        // The files of a message being sent leave with it.
        let sending =
            self.chat.busy.get_untracked() || self.chat.pending.with_untracked(Option::is_some);
        let attached = if sending {
            0
        } else {
            self.chat.files.with_untracked(Vec::len)
        };
        if selected.len() + attached + self.held.with_untracked(Vec::len) > MAX_FILES {
            self.chat.error.set(TOO_MANY.into());
            return;
        }
        self.held.update(|held| held.extend(selected));
    }
}

fn upload(chat: Chat, selected: Vec<web_sys::File>, uploading: RwSignal<bool>, file_names: Picks) {
    uploading.set(true);
    let path = format!("{}/files", chat.base());
    leptos::task::spawn_local(async move {
        for file in selected {
            let picked = Picked {
                name: file.name(),
                image: previewable(&file.type_()),
            };
            let result = super::transfer::upload(&path, &picked.name, &file).await;
            if chat.files.is_disposed() {
                return;
            }
            match result {
                Ok(id) => {
                    if protocol::id(&id) {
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
                    chat.error
                        .set(reason.unwrap_or_else(|| "Upload failed.".into()));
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
