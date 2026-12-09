//! Resize handles for the workspace sidebar and the conversation details
//! panel on wide screens (768 px and up; phones keep their own layout).
//!
//! Each pane keeps a preferred width per browser in local storage. The
//! applied width is the preference bounded so the chat column keeps
//! [`MAIN`] pixels; it is written to `--sidebar-width` or `--details-width`
//! on the root element, which the wide-screen CSS reads. A pane the owner
//! never resized has no property, so it keeps its stylesheet width.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// The chat column keeps at least this width beside both panes (matching the
/// sidebar minimum width).
const MAIN: f64 = 220.0;
const STEP: f64 = 16.0;
const BIG_STEP: f64 = 64.0;
const RESIZING: &str = "is-panel-resizing";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    /// The workspace sidebar; its handle sits on its right edge.
    Sidebar,
    /// The conversation details panel; its handle sits on its left edge.
    Details,
}

struct Spec {
    min: f64,
    max: f64,
    /// The stylesheet width: 260 px for the sidebar, 380 px for the panel.
    default: f64,
    key: &'static str,
    property: &'static str,
    label: &'static str,
    /// The pane while it takes room beside the chat.
    shown: &'static str,
}

impl Pane {
    const fn index(self) -> usize {
        match self {
            Self::Sidebar => 0,
            Self::Details => 1,
        }
    }

    const fn spec(self) -> Spec {
        match self {
            Self::Sidebar => Spec {
                min: 220.0,
                max: 680.0,
                default: 260.0,
                key: "minarbot:sidebar-width",
                property: "--sidebar-width",
                label: "Resize sidebar",
                shown: ".leptos-workspace > .sidebar:not([hidden])",
            },
            Self::Details => Spec {
                min: 280.0,
                max: 2400.0,
                default: 380.0,
                key: "minarbot:details-width",
                property: "--details-width",
                label: "Resize details panel",
                shown: ".conversation-panel-shell.is-resizable[open]:not(.is-overlay)",
            },
        }
    }

    /// Moving the handle right widens the sidebar and narrows the panel.
    const fn grows_right(self) -> bool {
        matches!(self, Self::Sidebar)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Applied {
    width: f64,
    max: f64,
}

fn parse_stored_width(pane: Pane, raw: &str) -> Option<f64> {
    let spec = pane.spec();
    raw.parse::<f64>()
        .ok()
        .filter(|width| width.is_finite() && (spec.min..=spec.max).contains(width))
}

/// Dynamic maximum width for `pane` inside `viewport`, reserving [`MAIN`] px
/// for the chat column and `other_taken` px for the opposing visible pane.
fn max_for_viewport(pane: Pane, viewport: f64, other_taken: f64) -> f64 {
    let spec = pane.spec();
    let room = viewport - MAIN;
    (room - other_taken).min(spec.max).max(spec.min)
}

/// Compute applied widths and dynamic bounds for both panes. The details panel
/// gives way before the sidebar when the viewport narrows.
fn compute_applied(
    viewport: f64,
    preferred: [Option<f64>; 2],
    is_shown: [bool; 2],
) -> [Applied; 2] {
    let want = |pane: Pane| preferred[pane.index()].unwrap_or(pane.spec().default);
    let bound = |pane: Pane, max: f64| Applied {
        width: want(pane).min(max).max(pane.spec().min).round(),
        max: max.round(),
    };
    // The room a shown pane takes from the other one.
    let taken = |pane: Pane, applied: Applied| {
        if is_shown[pane.index()] {
            applied.width
        } else {
            0.0
        }
    };
    let sidebar_alone = bound(
        Pane::Sidebar,
        max_for_viewport(Pane::Sidebar, viewport, 0.0),
    );
    let details = bound(
        Pane::Details,
        max_for_viewport(Pane::Details, viewport, taken(Pane::Sidebar, sidebar_alone)),
    );
    let sidebar = bound(
        Pane::Sidebar,
        max_for_viewport(Pane::Sidebar, viewport, taken(Pane::Details, details)),
    );
    [sidebar, details]
}

/// Preferred and applied widths of both panes, provided by the shell.
#[derive(Clone, Copy)]
pub(crate) struct Widths {
    preferred: StoredValue<[Option<f64>; 2]>,
    applied: RwSignal<[Applied; 2]>,
}

impl Widths {
    /// Read the stored widths and apply them before the shell first paints.
    pub(crate) fn new() -> Self {
        let read =
            |pane: Pane| stored(pane.spec().key).and_then(|value| parse_stored_width(pane, &value));
        let widths = Self {
            preferred: StoredValue::new([read(Pane::Sidebar), read(Pane::Details)]),
            applied: RwSignal::new([Applied::default(); 2]),
        };
        widths.fit();
        widths
    }

    /// Bound both preferences to the window and to each other, then write
    /// the CSS properties. The panel gives way before the sidebar.
    pub(crate) fn fit(self) {
        let viewport = document()
            .document_element()
            .map_or(0.0, |root| f64::from(root.client_width()));
        let preferred = self.preferred.get_value();
        let applied = compute_applied(
            viewport,
            preferred,
            [shown(Pane::Sidebar), shown(Pane::Details)],
        );
        if let Some(style) = root_style() {
            for pane in [Pane::Sidebar, Pane::Details] {
                let property = pane.spec().property;
                let _ = if preferred[pane.index()].is_some() {
                    style.set_property(property, &format!("{}px", applied[pane.index()].width))
                } else {
                    style.remove_property(property).map(|_| ())
                };
            }
        }
        if self.applied.get_untracked() != applied {
            self.applied.set(applied);
        }
    }

    fn set(self, pane: Pane, width: f64) {
        let spec = pane.spec();
        let max = self.applied.get_untracked()[pane.index()].max;
        let width = width.min(max).max(spec.min).round();
        self.preferred
            .update_value(|preferred| preferred[pane.index()] = Some(width));
        self.fit();
    }

    fn save(self, pane: Pane) {
        let key = pane.spec().key;
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = match self.preferred.get_value()[pane.index()] {
                Some(width) => storage.set_item(key, &width.to_string()),
                None => storage.remove_item(key),
            };
        }
    }

    /// Forget the preference: the pane returns to its stylesheet width.
    fn reset(self, pane: Pane) {
        self.preferred
            .update_value(|preferred| preferred[pane.index()] = None);
        self.fit();
        self.save(pane);
    }

    /// Forget saved widths for both panes so they return to their defaults.
    pub(crate) fn reset_all(self) {
        self.preferred.set_value([None, None]);
        self.fit();
        self.save(Pane::Sidebar);
        self.save(Pane::Details);
    }
}

/// Clear saved sidebar and details panel widths even when no shell context is mounted.
pub(crate) fn reset_all_saved() {
    if let Ok(Some(storage)) = window().local_storage() {
        for pane in [Pane::Sidebar, Pane::Details] {
            let _ = storage.remove_item(pane.spec().key);
        }
    }
    if let Some(style) = root_style() {
        for pane in [Pane::Sidebar, Pane::Details] {
            let _ = style.remove_property(pane.spec().property);
        }
    }
}

fn stored(key: &str) -> Option<String> {
    window()
        .local_storage()
        .ok()
        .flatten()?
        .get_item(key)
        .ok()?
}

fn root_style() -> Option<web_sys::CssStyleDeclaration> {
    document()
        .document_element()?
        .dyn_into::<web_sys::HtmlElement>()
        .ok()
        .map(|root| root.style())
}

fn shown(pane: Pane) -> bool {
    document()
        .query_selector(pane.spec().shown)
        .ok()
        .flatten()
        .is_some()
}

fn resizing(on: bool) {
    if let Some(root) = document().document_element() {
        let classes = root.class_list();
        let _ = if on {
            classes.add_1(RESIZING)
        } else {
            classes.remove_1(RESIZING)
        };
    }
}

/// The rendered width of the pane that holds `handle`.
fn rendered(handle: &web_sys::Element) -> Option<f64> {
    Some(handle.parent_element()?.get_bounding_client_rect().width())
}

/// A `separator` on the pane's inner edge: drag it, use the arrow keys
/// (Shift for bigger steps, Home and End for the bounds), or double-click
/// it to return to the default width. Renders nothing without a shell.
pub(crate) fn handle(pane: Pane) -> Option<impl IntoView> {
    let widths = use_context::<Widths>()?;
    let spec = pane.spec();
    let drag = StoredValue::new(None::<(f64, f64)>);
    let dragging = RwSignal::new(false);
    let end = move || {
        if drag.get_value().is_some() {
            drag.set_value(None);
            dragging.set(false);
            resizing(false);
            widths.save(pane);
        }
    };
    on_cleanup(move || {
        if drag.try_get_value().flatten().is_some() {
            resizing(false);
        }
    });
    let handle_of = |event: &web_sys::Event| {
        event
            .current_target()
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    };
    let applied = move || widths.applied.get()[pane.index()];
    Some(view! {
        <div class="panel-resize-handle" class:panel-resize-handle--right=pane.grows_right()
            class:panel-resize-handle--left=!pane.grows_right()
            role="separator" aria-orientation="vertical" tabindex="0" aria-label=spec.label
            aria-valuemin=format!("{}", spec.min) aria-valuemax=move || format!("{}", applied().max)
            aria-valuenow=move || format!("{}", applied().width)
            data-dragging=move || dragging.get().then_some("")
            on:pointerdown=move |event: web_sys::PointerEvent| {
                if event.button() != 0 { return; }
                let Some(handle) = handle_of(&event) else { return; };
                let Some(start) = rendered(&handle) else { return; };
                let _ = handle.set_pointer_capture(event.pointer_id());
                widths.fit();
                drag.set_value(Some((f64::from(event.client_x()), start)));
                dragging.set(true);
                resizing(true);
            }
            on:pointermove=move |event: web_sys::PointerEvent| {
                if let Some((x, start)) = drag.get_value() {
                    let delta = f64::from(event.client_x()) - x;
                    widths.set(pane, if pane.grows_right() { start + delta } else { start - delta });
                }
            }
            on:pointerup=move |_| end()
            on:pointercancel=move |_| end()
            on:lostpointercapture=move |_| end()
            on:dblclick=move |_| widths.reset(pane)
            on:keydown=move |event: web_sys::KeyboardEvent| {
                let Some(current) = handle_of(&event).as_ref().and_then(rendered) else { return; };
                let step = if event.shift_key() { BIG_STEP } else { STEP };
                let outward = if pane.grows_right() { step } else { -step };
                widths.fit();
                let width = match event.key().as_str() {
                    "ArrowRight" => current + outward,
                    "ArrowLeft" => current - outward,
                    "Home" => spec.min,
                    "End" => applied().max,
                    _ => return,
                };
                event.prevent_default();
                widths.set(pane, width);
                widths.save(pane);
            }></div>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    fn ensure(condition: bool, message: impl Into<String>) -> TestResult {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn minimum_chat_width_matches_sidebar_minimum() -> TestResult {
        let sidebar = Pane::Sidebar.spec();
        let details = Pane::Details.spec();
        ensure(
            (MAIN - 220.0).abs() < f64::EPSILON,
            format!("expected MAIN == 220.0, got {MAIN}"),
        )?;
        ensure(
            (MAIN - sidebar.min).abs() < f64::EPSILON,
            format!("expected MAIN ({MAIN}) == sidebar.min ({})", sidebar.min),
        )?;
        ensure(
            (sidebar.max - 680.0).abs() < f64::EPSILON,
            format!("expected sidebar.max == 680.0, got {}", sidebar.max),
        )?;
        ensure(
            (sidebar.default - 260.0).abs() < f64::EPSILON,
            format!("expected sidebar.default == 260.0, got {}", sidebar.default),
        )?;
        ensure(
            (details.min - 280.0).abs() < f64::EPSILON,
            format!("expected details.min == 280.0, got {}", details.min),
        )?;
        ensure(
            (details.max - 2400.0).abs() < f64::EPSILON,
            format!("expected details.max == 2400.0, got {}", details.max),
        )?;
        ensure(
            (details.default - 380.0).abs() < f64::EPSILON,
            format!("expected details.default == 380.0, got {}", details.default),
        )
    }

    #[test]
    fn details_expands_wide_beside_sidebar_and_minimum_chat() -> TestResult {
        // 1440 px viewport with default 260 px sidebar leaves 1440 - 260 - 220 = 960 px for details.
        let applied = compute_applied(1440.0, [None, Some(960.0)], [true, true]);
        let sidebar = applied[Pane::Sidebar.index()];
        let details = applied[Pane::Details.index()];
        ensure(
            (sidebar.width - 260.0).abs() < f64::EPSILON,
            format!("expected sidebar width 260.0, got {}", sidebar.width),
        )?;
        ensure(
            (details.max - 960.0).abs() < f64::EPSILON,
            format!("expected details max 960.0, got {}", details.max),
        )?;
        ensure(
            (details.width - 960.0).abs() < f64::EPSILON,
            format!("expected details width 960.0, got {}", details.width),
        )?;
        let chat_remaining = 1440.0 - sidebar.width - details.width;
        ensure(
            (chat_remaining - MAIN).abs() < f64::EPSILON,
            format!("expected remaining chat width {MAIN}, got {chat_remaining}"),
        )?;

        // Over-dragging details clamps smoothly right when chat hits 220 px.
        let clamped = compute_applied(1440.0, [None, Some(1400.0)], [true, true]);
        let clamped_details = clamped[Pane::Details.index()];
        ensure(
            (clamped_details.width - 960.0).abs() < f64::EPSILON,
            format!(
                "expected clamped details width 960.0, got {}",
                clamped_details.width
            ),
        )
    }

    #[test]
    fn details_expands_across_desktop_when_sidebar_hidden_and_caps_at_2400() -> TestResult {
        let wide = compute_applied(1440.0, [None, Some(1220.0)], [false, true]);
        let details = wide[Pane::Details.index()];
        ensure(
            (details.max - 1220.0).abs() < f64::EPSILON,
            format!("expected details max 1220.0, got {}", details.max),
        )?;
        ensure(
            (details.width - 1220.0).abs() < f64::EPSILON,
            format!("expected details width 1220.0, got {}", details.width),
        )?;

        let ultrawide = compute_applied(3000.0, [None, Some(2400.0)], [false, true]);
        let ultrawide_details = ultrawide[Pane::Details.index()];
        ensure(
            (ultrawide_details.max - 2400.0).abs() < f64::EPSILON,
            format!(
                "expected ultrawide details max 2400.0, got {}",
                ultrawide_details.max
            ),
        )?;
        ensure(
            (ultrawide_details.width - 2400.0).abs() < f64::EPSILON,
            format!(
                "expected ultrawide details width 2400.0, got {}",
                ultrawide_details.width
            ),
        )
    }

    #[test]
    fn sidebar_widens_comfortably_and_stops_at_minimum_chat() -> TestResult {
        let solo = compute_applied(1440.0, [Some(680.0), None], [true, false]);
        let sidebar = solo[Pane::Sidebar.index()];
        ensure(
            (sidebar.max - 680.0).abs() < f64::EPSILON,
            format!("expected sidebar max 680.0, got {}", sidebar.max),
        )?;
        ensure(
            (sidebar.width - 680.0).abs() < f64::EPSILON,
            format!("expected sidebar width 680.0, got {}", sidebar.width),
        )?;

        // On 900 px with 380 px details open, sidebar stops at 900 - 380 - 220 = 300 px.
        let shared = compute_applied(900.0, [Some(300.0), Some(380.0)], [true, true]);
        let shared_sidebar = shared[Pane::Sidebar.index()];
        let shared_details = shared[Pane::Details.index()];
        ensure(
            (shared_sidebar.max - 300.0).abs() < f64::EPSILON,
            format!(
                "expected shared sidebar max 300.0, got {}",
                shared_sidebar.max
            ),
        )?;
        ensure(
            (900.0 - shared_sidebar.width - shared_details.width - MAIN).abs() < f64::EPSILON,
            "expected shared layout to preserve MAIN chat width",
        )
    }

    #[test]
    fn parse_stored_width_respects_updated_bounds() -> TestResult {
        ensure(
            parse_stored_width(Pane::Sidebar, "220") == Some(220.0),
            "sidebar min should parse",
        )?;
        ensure(
            parse_stored_width(Pane::Sidebar, "680") == Some(680.0),
            "sidebar max should parse",
        )?;
        ensure(
            parse_stored_width(Pane::Sidebar, "681").is_none(),
            "sidebar above max should be rejected",
        )?;
        ensure(
            parse_stored_width(Pane::Details, "1400") == Some(1400.0),
            "wide details width should parse",
        )?;
        ensure(
            parse_stored_width(Pane::Details, "2400") == Some(2400.0),
            "details max should parse",
        )?;
        ensure(
            parse_stored_width(Pane::Details, "2401").is_none(),
            "details above max should be rejected",
        )?;
        ensure(
            parse_stored_width(Pane::Details, "NaN").is_none(),
            "NaN should be rejected",
        )
    }
}
