//! Keeps the controls inside transcript turns out of the Tab order, so Tab moves from turn to
//! turn; forms, dialogs, menus and list boxes inside a turn keep their own stops.
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{Element, HtmlElement, MutationObserver, MutationObserverInit, MutationRecord};

const ACTIONS: &str = r#"article.turn-block :is(button, a[href], input, textarea, select, [contenteditable="true"], summary)"#;
const OWN_STOPS: &str = r#"form, dialog, [role="menu"], [role="listbox"]"#;

/// Watches a transcript for new turn controls until dropped.
pub(super) struct TabStops {
    observer: MutationObserver,
    _changed: Closure<dyn FnMut(js_sys::Array)>,
}

impl Drop for TabStops {
    fn drop(&mut self) {
        self.observer.disconnect();
    }
}

fn reset(element: &Element) {
    if element.closest(OWN_STOPS).ok().flatten().is_some() {
        return;
    }
    // Links inside inline SVG take a tab index as HTML controls do.
    if let Some(element) = element.dyn_ref::<HtmlElement>() {
        if element.tab_index() != -1 {
            element.set_tab_index(-1);
        }
    } else if let Some(element) = element.dyn_ref::<web_sys::SvgElement>() {
        if element.tab_index() != -1 {
            element.set_tab_index(-1);
        }
    }
}

fn reset_within(root: &Element) {
    let Ok(found) = root.query_selector_all(ACTIONS) else {
        return;
    };
    for index in 0..found.length() {
        if let Some(element) = found
            .item(index)
            .and_then(|node| node.dyn_into::<Element>().ok())
        {
            reset(&element);
        }
    }
}

/// Takes the transcript's current and future turn controls out of the Tab order.
pub(super) fn bind(transcript: &HtmlElement) -> Option<TabStops> {
    let changed = Closure::<dyn FnMut(js_sys::Array)>::new(|records: js_sys::Array| {
        for record in records.iter() {
            let record = record.unchecked_into::<MutationRecord>();
            let added = record.added_nodes();
            for index in 0..added.length() {
                let Some(node) = added
                    .item(index)
                    .and_then(|node| node.dyn_into::<HtmlElement>().ok())
                else {
                    continue;
                };
                if node.matches(ACTIONS).unwrap_or(false) {
                    reset(&node);
                }
                reset_within(&node);
            }
        }
    });
    let observer = MutationObserver::new(changed.as_ref().unchecked_ref()).ok()?;
    let options = MutationObserverInit::new();
    options.set_child_list(true);
    options.set_subtree(true);
    observer.observe_with_options(transcript, &options).ok()?;
    reset_within(transcript);
    Some(TabStops {
        observer,
        _changed: changed,
    })
}
