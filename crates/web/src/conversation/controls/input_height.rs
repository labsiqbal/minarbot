//! The composer's text box grows with its draft, up to `MAX_HEIGHT`, then scrolls inside.

use super::*;

const MAX_HEIGHT: i32 = 200;

/// Fits the text box to its draft each time `value` changes.
pub(super) fn follow(
    input: NodeRef<leptos::html::Textarea>,
    value: impl Fn() -> String + Copy + 'static,
) {
    Effect::new(move |_| {
        let empty = value().is_empty();
        if let Some(element) = input.get() {
            if empty {
                // CSS already supplies the empty editor's height. Measuring it
                // on route mount forces a layout before the first frame.
                let style = element.unchecked_ref::<web_sys::HtmlElement>().style();
                let _ = style.remove_property("height");
                let _ = style.set_property("overflow-y", "hidden");
                return;
            }
            request_animation_frame(move || {
                if let Some(element) = input.try_get_untracked().flatten() {
                    fit(element.unchecked_ref());
                }
            });
        }
    });
}

/// Measures the draft with the text box collapsed. Its container keeps its height meanwhile:
/// otherwise the transcript above grows for that layout, which cuts its scroll position short.
fn fit(input: &web_sys::HtmlElement) {
    let holder = input
        .parent_element()
        .and_then(|parent| parent.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(holder) = &holder {
        let held = holder.get_bounding_client_rect().height();
        let _ = holder
            .style()
            .set_property("min-height", &format!("{held}px"));
    }
    let style = input.style();
    let _ = style.set_property("height", "0px");
    let height = input.scroll_height();
    let _ = style.set_property("height", &format!("{}px", height.min(MAX_HEIGHT)));
    let _ = style.set_property(
        "overflow-y",
        if height > MAX_HEIGHT {
            "auto"
        } else {
            "hidden"
        },
    );
    if let Some(holder) = &holder {
        let _ = holder.style().remove_property("min-height");
    }
}
