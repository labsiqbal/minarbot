use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PopupTarget {
    pub agent: String,
    pub name: String,
    pub url: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct ComputerPopup {
    pub target: RwSignal<Option<PopupTarget>>,
    pub closed_seq: RwSignal<u32>,
}

impl ComputerPopup {
    pub(super) fn new() -> Self {
        Self {
            target: RwSignal::new(None),
            closed_seq: RwSignal::new(0),
        }
    }

    pub(super) fn open(self, agent: String, name: String, url: Option<String>) {
        self.target.set(Some(PopupTarget { agent, name, url }));
    }

    pub(super) fn close(self) {
        if self.target.get_untracked().is_some() {
            self.target.set(None);
            self.closed_seq.update(|n| *n = n.wrapping_add(1));
        }
    }

    pub(super) fn is_open_for(self, agent: &str) -> bool {
        self.target
            .with(|target| target.as_ref().is_some_and(|t| t.agent == agent))
    }
}

pub(super) fn modal(popup: ComputerPopup) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();

    Effect::new(move |_| {
        let open = popup.target.with(Option::is_some);
        let Some(el) = dialog.get() else {
            return;
        };
        if open && !el.open() {
            let connected = el.is_connected();
            let show = move || {
                if popup.target.try_with_untracked(Option::is_some) != Some(true)
                    || !el.is_connected()
                    || el.open()
                {
                    return;
                }
                let _ = el.show_modal();
            };
            if connected {
                show();
            } else {
                request_animation_frame(show);
            }
        } else if !open && el.open() {
            el.close();
        }
    });

    on_cleanup(move || {
        if let Some(Some(el)) = dialog.try_get_untracked() {
            if el.open() {
                el.close();
            }
        }
    });

    let label = move || {
        popup.target.with(|target| {
            target.as_ref().map_or_else(
                || "Computer".to_owned(),
                |t| format!("{}'s computer", t.name),
            )
        })
    };

    view! {
        <dialog
            class="k-dialog conversation-kit-dialog computer-popup-dialog"
            node_ref=dialog
            aria-label=label
            on:click=move |event: web_sys::MouseEvent| {
                if let Some(el) = dialog.get_untracked() {
                    let target: Option<web_sys::EventTarget> = event.target();
                    let self_target: web_sys::EventTarget = el.into();
                    if target.as_ref() == Some(&self_target) {
                        popup.close();
                    }
                }
            }
            on:cancel=move |event: web_sys::Event| {
                let Some(el) = dialog.get_untracked() else {
                    return;
                };
                let self_target: web_sys::EventTarget = el.clone().into();
                if event.target().as_ref() != Some(&self_target) {
                    return;
                }
                let controlling_canvas = document().active_element().is_some_and(|active| {
                    el.query_selector(".computer-viewer__screen.is-controlled .computer-viewer__canvas")
                        .ok()
                        .flatten()
                        .is_some_and(|canvas| canvas.contains(Some(&active)))
                });
                event.prevent_default();
                if !controlling_canvas {
                    popup.close();
                }
            }
            on:close=move |_| popup.close()
        >
            <div class="k-dialog__body">
                {move || popup.target.get().map(|target| {
                    panels::computer_panel_modal(
                        target.agent,
                        target.name,
                        target.url,
                        Callback::new(move |()| popup.close()),
                    )
                })}
            </div>
        </dialog>
    }
}

pub(crate) fn computer_window() -> impl IntoView {
    let agent = window()
        .location()
        .search()
        .ok()
        .and_then(|query| web_sys::UrlSearchParams::new_with_str(&query).ok())
        .and_then(|query| query.get("computer"))
        .filter(|id| protocol::id(id))
        .map(|id| id.to_ascii_lowercase());
    let result = RwSignal::new(None::<Result<(String, String), String>>);
    leptos::task::spawn_local(async move {
        let value = match agent {
            Some(id) => match get::<Value>("/api/agents").await {
                Ok(directory) => directory["agents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|agent| agent["id"] == id)
                    .and_then(|agent| agent["name"].as_str())
                    .map(|name| (id, name.to_owned()))
                    .ok_or_else(|| "Agent not found.".into()),
                Err(reason) => Err(reason.message),
            },
            None => Err("Agent not found.".into()),
        };
        if let Ok((_, name)) = &value {
            document().set_title(&format!("Computer · {name} · Minarbot"));
        } else {
            document().set_title("Computer unavailable · Minarbot");
        }
        result.try_set(Some(value));
    });
    view! { <main class="computer-window bs-root">
        {move || match result.get() {
            Some(Ok((id, name))) => panels::computer_panel(id, name, true, None).into_any(),
            Some(Err(reason)) => view! { <p class="message-error" role="alert">{reason}</p> }.into_any(),
            None => view! { <p role="status">"Loading computer status..."</p> }.into_any(),
        }}
    </main> }
}
