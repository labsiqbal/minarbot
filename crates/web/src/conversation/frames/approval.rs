//! The modal approval an MCP app needs before it runs a tool that changes
//! something or sends a message for the person.

use leptos::prelude::document;
use wasm_bindgen::{JsCast, JsValue};

/// Show `text` under `title` and wait for the person: `true` only when
/// they chose `label`. Aborting `signal` closes the dialog as declined.
pub(super) async fn ask(
    title: &str,
    text: &str,
    label: &str,
    signal: &web_sys::AbortSignal,
) -> bool {
    if signal.aborted() {
        return false;
    }
    let Some(dialog) = dialog(title, text, label) else {
        return false;
    };
    let close = js_sys::Reflect::get(&dialog, &"close".into())
        .ok()
        .and_then(|close| close.dyn_into::<js_sys::Function>().ok())
        // Bound with an explicit undefined so the abort event is not taken
        // as the dialog's return value.
        .map(|close| {
            close
                .bind1(&dialog, &JsValue::UNDEFINED)
                .unchecked_into::<js_sys::Function>()
        });
    let once = web_sys::AddEventListenerOptions::new();
    once.set_once(true);
    let closed = js_sys::Promise::new(&mut |resolve, _| {
        let _ = dialog.add_event_listener_with_callback_and_add_event_listener_options(
            "close",
            resolve.unchecked_ref(),
            &once,
        );
    });
    if let Some(close) = &close {
        let _ = signal
            .add_event_listener_with_callback_and_add_event_listener_options("abort", close, &once);
    }
    let finish = || {
        if let Some(close) = &close {
            let _ = signal.remove_event_listener_with_callback("abort", close);
        }
        dialog.remove();
    };
    if let Some(body) = document().body() {
        let _ = body.append_with_node_1(&dialog);
    }
    if dialog.show_modal().is_err() {
        finish();
        return false;
    }
    let _ = wasm_bindgen_futures::JsFuture::from(closed).await;
    let approved = dialog.return_value() == "approve" && !signal.aborted();
    finish();
    approved
}

fn dialog(title: &str, text: &str, label: &str) -> Option<web_sys::HtmlDialogElement> {
    let document = document();
    let dialog: web_sys::HtmlDialogElement =
        document.create_element("dialog").ok()?.unchecked_into();
    dialog.set_class_name("conversation-dialog k-stack");
    dialog.set_attribute("role", "alertdialog").ok()?;
    dialog.set_attribute("aria-label", title).ok()?;
    let heading = document.create_element("h2").ok()?;
    heading.set_text_content(Some(title));
    let detail = document.create_element("pre").ok()?;
    detail.set_class_name("mcp-app-approval");
    detail.set_text_content(Some(text));
    let form: web_sys::HtmlFormElement = document.create_element("form").ok()?.unchecked_into();
    form.set_method("dialog");
    form.set_class_name("k-row-actions");
    for (name, value) in [("Cancel", "cancel"), (label, "approve")] {
        let button: web_sys::HtmlButtonElement =
            document.create_element("button").ok()?.unchecked_into();
        let kind = if value == "approve" {
            "k-btn--primary"
        } else {
            "k-btn--secondary"
        };
        button.set_class_name(&format!("k-btn k-btn--sm {kind}"));
        button.set_value(value);
        button.set_text_content(Some(name));
        form.append_with_node_1(&button).ok()?;
    }
    dialog.append_with_node_3(&heading, &detail, &form).ok()?;
    Some(dialog)
}
