//! The conversation pane's width classes: `is-narrow` at 760 px and below and `is-compact`
//! at 520 px and below. A size container around the transcript made the browser restyle
//! every message on each key typed; these classes change only when the pane crosses a
//! breakpoint.

use super::*;

/// The `is-narrow` and `is-compact` classes for a pane `width` pixels wide.
fn classes(width: f64) -> [(&'static str, bool); 2] {
    [
        ("is-narrow", width <= 760.0),
        ("is-compact", width <= 520.0),
    ]
}

/// Keeps the width classes of `pane` up to date while it is mounted.
pub(super) fn observe(pane: NodeRef<leptos::html::Main>) {
    Effect::new(move |_| {
        let Some(node) = pane.get() else {
            return;
        };
        let target = node.clone();
        let resize = Closure::<dyn FnMut()>::new(move || {
            let width = target.get_bounding_client_rect().width();
            let list = target.class_list();
            for (class, on) in classes(width) {
                if list.contains(class) != on {
                    let _ = list.toggle_with_force(class, on);
                }
            }
        });
        if let Ok(observer) = web_sys::ResizeObserver::new(resize.as_ref().unchecked_ref()) {
            observer.observe(&node);
            let handle = StoredValue::new_local((observer, resize));
            on_cleanup(move || handle.with_value(|(observer, _)| observer.disconnect()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::classes;

    #[test]
    fn breakpoints_match_the_former_container_queries() -> Result<(), String> {
        for (width, narrow, compact) in [
            (1200.0, false, false),
            (760.5, false, false),
            (760.0, true, false),
            (520.5, true, false),
            (520.0, true, true),
            (220.0, true, true),
        ] {
            let got = classes(width);
            if got != [("is-narrow", narrow), ("is-compact", compact)] {
                return Err(format!("{width} px: {got:?}"));
            }
        }
        Ok(())
    }
}
