//! Tells a view that the requests waiting for the owner changed. An approval
//! leaves its turn's status alone, so a view that lists requests cannot learn
//! of it from the turns it already follows.
use super::attention::Notice;
use leptos::prelude::*;

/// Counts `refresh` up whenever a request arrives or is answered.
pub(crate) fn follow_requests(refresh: RwSignal<u32>) {
    if let Some(pending) = use_context::<ReadSignal<Option<Vec<Notice>>>>() {
        Effect::watch(
            move || pending.track(),
            move |(), _, _| refresh.update(|count| *count = count.wrapping_add(1)),
            false,
        );
    }
}
