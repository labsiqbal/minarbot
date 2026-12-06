//! The conversation details panel beside the chat. Its code loads as a
//! separate chunk the first time the panel opens.

use super::*;

/// Mounts the details panel once it has been opened. While its chunk
/// loads, an empty pane holds the panel's place, so the chat column does
/// not jump sideways when the panel arrives.
pub(super) fn right_panel(chat: Chat) -> impl IntoView {
    let visited =
        Memo::new(move |previous| chat.details.get() || previous.copied().unwrap_or(false));
    // Set once the chunk has loaded or failed: the panel or its Retry
    // takes over from the reserved pane.
    let settled = RwSignal::new(false);
    view! {
        {move || (chat.details.get() && !settled.get() && !panels::details_overlay()).then(reserved)}
        <Show when=move || visited.get()>
            {move || crate::lazy_view::load("details panel", move || {
                let view = right_panel_chunk(chat);
                async move {
                    let view = view.await;
                    settled.try_set(true);
                    view
                }
            })}
        </Show>
    }
}

/// An empty pane with the panel's width and frame, hidden from assistive
/// technology: the lazy view announces the loading panel.
fn reserved() -> impl IntoView {
    // A workflow step's panel sits inside the step and is not resizable.
    let resizable = use_context::<EmbeddedStep>().is_none()
        && use_context::<crate::panel_resize::Widths>().is_some();
    view! {
        <div class="conversation-panel-shell" class:is-resizable=resizable aria-hidden="true">
            <div class="details right-panel conversation-panel bs-root"></div>
        </div>
    }
}

#[leptos::wasm_split::wasm_split(details_panel, wasm_split_path = leptos::wasm_split, fallible)]
fn right_panel_chunk(chat: Chat) -> crate::lazy_view::ChunkView {
    Ok(panels::right_panel_impl(chat).into_any())
}
