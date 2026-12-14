use leptos::prelude::*;
#[cfg(not(feature = "hub"))]
use wasm_bindgen::JsCast;

pub(crate) fn reload() {
    // Hide the old view immediately, including while a new document is loading.
    if let Some(root) = document().get_element_by_id("leptos-root") {
        root.remove();
    }
    let _ = window().location().reload();
}

#[cfg(not(feature = "hub"))]
pub(crate) fn watch_device() {
    #[derive(serde::Deserialize)]
    struct Device {
        current: Option<String>,
    }

    let previous = StoredValue::new(None::<Option<String>>);
    let busy = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let refresh = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            let result = crate::api::read_status::<Device>("/api/device-pairing").await;
            if busy.try_set(false).is_some() {
                return;
            }
            failed.set(result.is_err());
            match result {
                Ok(device) => {
                    if previous.with_value(|id| id.as_ref().is_some_and(|id| *id != device.current))
                    {
                        reload();
                    } else {
                        previous.set_value(Some(device.current));
                    }
                }
                Err((401, _)) => reload(),
                Err(_) => {}
            }
        });
    };
    refresh();
    crate::connection_ui::poll_with_backoff(
        5000,
        move || (!busy.get_untracked()).then(|| failed.get_untracked()),
        refresh,
    );
}

/// Where this document notes that it reloaded to load a new build: a
/// document of the same build that finds it did not get the new one, and
/// must not reload again.
const RELOADED: &str = "minarbot:reloaded-from";

thread_local! {
    /// The server serves another client build than this document's.
    static UPDATED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Work a new document would cut short, such as a recording.
    static HOLDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// A form on this screen changed since it opened; drafts, which outlive
    /// the document, do not count.
    static EDITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static WATCHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The file name of this document's start script: it changes with every
/// module of the build.
fn own_build() -> Option<String> {
    let script = document()
        .query_selector(r#"script[type="module"][src*="/_leptos/assets/"]"#)
        .ok()??;
    Some(file_name(&script.get_attribute("src")?).to_owned())
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Notes the build the server names on an answer. An answer that still
/// names the build this tab reloaded from left the server before the update
/// finished, and does not count.
pub(crate) fn server_build(build: &str) {
    if UPDATED.get() {
        return;
    }
    let build = file_name(build);
    let left = window()
        .session_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.get_item(RELOADED).ok().flatten());
    if own_build().is_some_and(|own| own != build) && left.as_deref() != Some(build) {
        UPDATED.set(true);
    }
}

/// Whether the server serves a newer build than this document's.
pub(crate) fn updated() -> bool {
    UPDATED.get()
}

/// Keeps a new document from replacing this one while it lives.
pub(crate) struct Hold;

pub(crate) fn hold() -> Hold {
    HOLDS.set(HOLDS.get() + 1);
    Hold
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDS.set(HOLDS.get().saturating_sub(1));
    }
}

/// A new route opened: the forms of the last one are gone.
pub(crate) fn navigated() {
    EDITED.set(false);
}

/// Whether a new document would cut nothing short: no change on its way
/// to the server, no recording, no open dialog. A draft outlives the
/// document; other edits count only when `edits` is set.
fn quiet(edits: bool) -> bool {
    !crate::net::writing()
        && HOLDS.get() == 0
        && !(edits && EDITED.get())
        && document()
            .query_selector("dialog:modal")
            .ok()
            .flatten()
            .is_none()
}

/// Notes that this document reloads to load the new build, unless an
/// earlier reload of this same build already tried and did not get it.
fn leaving() -> bool {
    let (Some(own), Some(storage)) = (own_build(), window().session_storage().ok().flatten())
    else {
        return false;
    };
    if storage.get_item(RELOADED).ok().flatten().as_deref() == Some(own.as_str()) {
        return false;
    }
    storage.set_item(RELOADED, &own).is_ok()
}

/// Loads the new build in place of this screen when that loses nothing.
pub(crate) fn reload_for_update() -> bool {
    let reloading = updated() && quiet(true) && leaving();
    if reloading {
        reload();
    }
    reloading
}

/// For the router: opens `url` as a new document of the new build, when
/// one waits and leaving this screen cuts nothing short.
pub(crate) fn navigate_to_update(url: &str) -> bool {
    let leave = updated() && quiet(false) && leaving();
    if leave {
        let _ = window().location().assign(url);
    }
    leave
}

/// Watches for an update while this document runs: answers name the
/// server's build, and a screen whose code the server no longer has means
/// it changed. While the owner is away from the tab it loads the new build.
#[cfg(not(feature = "hub"))]
pub(crate) fn watch_updates() {
    if WATCHING.replace(true) {
        return;
    }
    let gone = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("minarbot:client-gone"),
        |_| UPDATED.set(true),
    );
    let edited = window_event_listener(leptos::ev::input, |event| {
        // Input events come from elements.
        let draft = event.target().is_some_and(|target| {
            target
                .unchecked_ref::<web_sys::Element>()
                .closest("[data-draft]")
                .is_ok_and(|draft| draft.is_some())
        });
        if !draft {
            EDITED.set(true);
        }
    });
    std::mem::forget((gone, edited));
    let _ = set_interval_with_handle(
        || {
            if document().hidden() {
                reload_for_update();
            }
        },
        std::time::Duration::from_secs(2),
    );
}
