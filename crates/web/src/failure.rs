//! When the client stops on a bug, the page says so and offers Reload instead of
//! freezing. The panic hook logs the message and its location to the console and tells
//! `start.js`, which shows the failure in plain JavaScript: the Wasm module that panicked
//! cannot be trusted to draw anything after this point.

use std::sync::atomic::{AtomicBool, Ordering};
use wasm_bindgen::prelude::*;

static FAILED: AtomicBool = AtomicBool::new(false);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(message: &str);
}

/// Installs the panic hook. Call it before anything else runs, so a start-up failure is
/// reported too.
pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        FAILED.store(true, Ordering::SeqCst);
        console_error(&format!("Minarbot stopped: {info}"));
        if let Some(window) = web_sys::window() {
            if let Ok(event) = web_sys::CustomEvent::new("minarbot:failed") {
                let _ = window.dispatch_event(&event);
            }
        }
    }));
}

/// Whether the client has panicked. Work scheduled before the panic checks this before it
/// records that something rendered.
pub fn failed() -> bool {
    FAILED.load(Ordering::SeqCst)
}
