//! The text clipboard behind every copy button, the Computer screen's
//! clipboard and the Settings copy actions.
// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.

use leptos::prelude::{document, window};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Clipboard, FocusOptions, HtmlDocument, HtmlElement, HtmlInputElement, HtmlTextAreaElement,
    Range,
};

/// Why text could not be copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyError {
    /// Minarbot runs inside another page, which owns the clipboard.
    Embedded,
    /// Neither the Clipboard API nor native copy accepted the text.
    Failed,
}

impl CopyError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Embedded => "Copy is unavailable in embedded views. Open Minarbot directly.",
            Self::Failed => "Text could not be copied. Select it to copy.",
        }
    }
}

/// Minarbot shown inside another page's frame.
fn embedded() -> bool {
    let window = window();
    window.top().ok().flatten().is_none_or(|top| top != window)
}

/// `navigator.clipboard`, which insecure origins do not have.
fn clipboard() -> Option<Clipboard> {
    js_sys::Reflect::get(&window().navigator(), &JsValue::from_str("clipboard"))
        .ok()
        .filter(JsValue::is_object)
        .map(JsCast::unchecked_into)
}

/// Copy `value`. The Clipboard API comes first; when it is missing or the
/// browser denies it, native copy from a hidden field still works.
pub async fn copy_text(value: &str) -> Result<(), CopyError> {
    if embedded() {
        return Err(CopyError::Embedded);
    }
    let writes = clipboard().filter(|clipboard| {
        js_sys::Reflect::get(clipboard, &JsValue::from_str("writeText"))
            .is_ok_and(|write| write.is_function())
    });
    if let Some(clipboard) = writes {
        if JsFuture::from(clipboard.write_text(value)).await.is_ok() {
            return Ok(());
        }
    }
    copy_from_field(value).ok_or(CopyError::Failed)
}

/// Read the system clipboard's text.
pub async fn read_text() -> Result<String, &'static str> {
    if embedded() {
        return Err("Clipboard is unavailable in embedded views. Open Minarbot directly.");
    }
    let failed = "Clipboard could not be read. Use Paste text to enter it manually.";
    let clipboard = clipboard().ok_or(failed)?;
    JsFuture::from(clipboard.read_text())
        .await
        .ok()
        .and_then(|text| text.as_string())
        .ok_or(failed)
}

fn no_scroll() -> FocusOptions {
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    options
}

/// A focused text field's selection, restored after native copy moves focus.
enum FieldSelection {
    Input(HtmlInputElement, Option<u32>, Option<u32>, Option<String>),
    Area(
        HtmlTextAreaElement,
        Option<u32>,
        Option<u32>,
        Option<String>,
    ),
}

impl FieldSelection {
    fn read(active: &HtmlElement) -> Option<Self> {
        if let Some(input) = active.dyn_ref::<HtmlInputElement>() {
            return Some(Self::Input(
                input.clone(),
                input.selection_start().ok().flatten(),
                input.selection_end().ok().flatten(),
                input.selection_direction().ok().flatten(),
            ));
        }
        let area = active.dyn_ref::<HtmlTextAreaElement>()?;
        Some(Self::Area(
            area.clone(),
            area.selection_start().ok().flatten(),
            area.selection_end().ok().flatten(),
            area.selection_direction().ok().flatten(),
        ))
    }

    fn restore(self) {
        let _ = match self {
            Self::Input(input, Some(start), Some(end), direction) => match direction {
                Some(direction) => input.set_selection_range_with_direction(start, end, &direction),
                None => input.set_selection_range(start, end),
            },
            Self::Area(area, Some(start), Some(end), direction) => match direction {
                Some(direction) => area.set_selection_range_with_direction(start, end, &direction),
                None => area.set_selection_range(start, end),
            },
            _ => Ok(()),
        };
    }
}

/// Native copy: select `value` in a hidden field and run the copy command,
/// then give focus and every selection back.
fn copy_from_field(value: &str) -> Option<()> {
    let document = document().dyn_into::<HtmlDocument>().ok()?;
    let active = document
        .active_element()
        .and_then(|active| active.dyn_into::<HtmlElement>().ok());
    let selection = document.get_selection().ok().flatten();
    let ranges: Vec<Range> = selection.as_ref().map_or_else(Vec::new, |selection| {
        (0..selection.range_count())
            .filter_map(|index| selection.get_range_at(index).ok())
            .map(|range| range.clone_range())
            .collect()
    });
    let field = active.as_ref().and_then(FieldSelection::read);
    let area = document
        .create_element("textarea")
        .ok()?
        .dyn_into::<HtmlTextAreaElement>()
        .ok()?;
    area.set_value(value);
    area.set_class_name("sr-only");
    area.set_tab_index(-1);
    let _ = area.set_attribute("readonly", "");
    let _ = area.set_attribute("aria-hidden", "true");
    // A modal dialog makes the rest of the page inert, so the field joins
    // the dialog the copy started from.
    let parent = active
        .as_ref()
        .and_then(|active| {
            active
                .closest(r#"dialog, [role="dialog"], [role="alertdialog"]"#)
                .ok()
                .flatten()
        })
        .or_else(|| document.body().map(Into::into))?;
    parent.append_child(&area).ok()?;
    let _ = area.focus_with_options(&no_scroll());
    area.select();
    let copied = document.exec_command("copy").unwrap_or(false);
    area.remove();
    if let Some(active) = &active {
        let _ = active.focus_with_options(&no_scroll());
    }
    if let Some(field) = field {
        field.restore();
    }
    if let Some(selection) = selection {
        let _ = selection.remove_all_ranges();
        for range in &ranges {
            let _ = selection.add_range(range);
        }
    }
    copied.then_some(())
}
