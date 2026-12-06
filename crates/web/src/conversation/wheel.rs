// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! The wheel over the minimap rail scrolls the transcript: trackpads and precise wheels scroll
//! at once, mouse-wheel notches glide and add up, and a click or key press stops a glide.
use std::{cell::RefCell, rc::Rc};

use leptos::prelude::window;
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use web_sys::{AbortController, AddEventListenerOptions, HtmlElement, WheelEvent};

const MOUSE_WHEEL_SCROLL_MS: f64 = 150.0;
const PRECISE_WHEEL_DELTA_RATIOS: [f64; 2] = [1.0, 3.0];
const DOM_DELTA_PIXEL: u32 = 0;
const DOM_DELTA_LINE: u32 = 1;
const DOM_DELTA_PAGE: u32 = 2;

/// Pixels one wheel unit scrolls: a pixel, a 16px line or a page of the timeline.
fn pixels_per_unit(delta_mode: u32, page: f64) -> f64 {
    match delta_mode {
        DOM_DELTA_LINE => 16.0,
        DOM_DELTA_PAGE => page,
        _ => 1.0,
    }
}

/// Whether the wheel reports pixel deltas a trackpad or high-resolution wheel produced, judged
/// by the legacy `wheelDeltaY` that browsers give as a multiple of the delta.
fn precise(delta_mode: u32, wheel_delta_y: Option<f64>, delta_y: f64) -> bool {
    delta_mode == DOM_DELTA_PIXEL
        && wheel_delta_y.is_none_or(|wheel| {
            PRECISE_WHEEL_DELTA_RATIOS
                .iter()
                .any(|ratio| (wheel + ratio * delta_y).abs() < 1.0)
        })
}

/// Where a glide ends: `distance` past `base`, kept within the scroll range.
fn glide_target(base: f64, distance: f64, max_scroll_top: f64) -> f64 {
    0_f64.max(max_scroll_top.min(base + distance))
}

/// How far along a glide is `elapsed` milliseconds in, eased out with a cubic curve.
fn glide_progress(elapsed: f64) -> (f64, f64) {
    let progress = (elapsed / MOUSE_WHEEL_SCROLL_MS).clamp(0.0, 1.0);
    (progress, 1.0 - (1.0 - progress).powi(3))
}

/// The timeline's scroll position as the browser keeps it, with fractions.
pub(super) fn scroll_top(element: &HtmlElement) -> f64 {
    js_sys::Reflect::get(element, &"scrollTop".into())
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or_default()
}

pub(super) fn set_scroll_top(element: &HtmlElement, value: f64) {
    let _ = js_sys::Reflect::set(element, &"scrollTop".into(), &JsValue::from_f64(value));
}

#[derive(Clone, Copy)]
struct Motion {
    from: f64,
    to: f64,
    start: f64,
    written: f64,
}

/// Runs on each animation frame of a glide with the frame's time.
type FrameCallback = Closure<dyn FnMut(f64)>;

/// A glide in progress. Its callbacks hold it, so stopping it drops them to free it.
struct Glide {
    motion: RefCell<Motion>,
    frame: RefCell<i32>,
    interruptions: AbortController,
    step: RefCell<Option<FrameCallback>>,
    interrupt: RefCell<Option<Closure<dyn FnMut()>>>,
}

thread_local! {
    /// The glide of each timeline, so a new notch continues from where the last one aims.
    static GLIDES: RefCell<Vec<(HtmlElement, Rc<Glide>)>> = const { RefCell::new(Vec::new()) };
}

fn stop_glide(timeline: &HtmlElement) -> Option<Motion> {
    let glide = GLIDES.with(|glides| {
        let mut glides = glides.borrow_mut();
        let index = glides.iter().position(|(element, _)| element == timeline)?;
        Some(glides.remove(index).1)
    })?;
    let _ = window().cancel_animation_frame(*glide.frame.borrow());
    glide.interruptions.abort();
    // A callback may be the caller; the browser frees it once it returns.
    drop(glide.step.borrow_mut().take());
    drop(glide.interrupt.borrow_mut().take());
    let motion = *glide.motion.borrow();
    Some(motion)
}

fn now() -> f64 {
    window()
        .performance()
        .map_or_else(js_sys::Date::now, |performance| performance.now())
}

fn glide_by(timeline: &HtmlElement, distance: f64) {
    let current = stop_glide(timeline);
    let top = scroll_top(timeline);
    let base = current.map_or(top, |current| current.to + top - current.written);
    let max_scroll_top = f64::from(timeline.scroll_height() - timeline.client_height());
    let glide = Rc::new(Glide {
        motion: RefCell::new(Motion {
            from: top,
            to: glide_target(base, distance, max_scroll_top),
            start: now(),
            written: top,
        }),
        frame: RefCell::new(0),
        interruptions: match AbortController::new() {
            Ok(controller) => controller,
            Err(_) => return,
        },
        step: RefCell::new(None),
        interrupt: RefCell::new(None),
    });
    let interrupt = Closure::<dyn FnMut()>::new({
        let timeline = timeline.clone();
        move || {
            stop_glide(&timeline);
        }
    });
    let options = AddEventListenerOptions::new();
    options.set_capture(true);
    options.set_signal(&glide.interruptions.signal());
    for kind in ["pointerdown", "keydown"] {
        let _ = window().add_event_listener_with_callback_and_add_event_listener_options(
            kind,
            interrupt.as_ref().unchecked_ref(),
            &options,
        );
    }
    *glide.interrupt.borrow_mut() = Some(interrupt);
    let step = FrameCallback::new({
        let timeline = timeline.clone();
        let glide = Rc::downgrade(&glide);
        move |time: f64| {
            let Some(glide) = glide.upgrade() else {
                return;
            };
            if !timeline.is_connected() {
                stop_glide(&timeline);
                return;
            }
            let mut motion = *glide.motion.borrow();
            // Scrolling from elsewhere during the glide moves the whole glide with it.
            let drift = scroll_top(&timeline) - motion.written;
            motion.from += drift;
            motion.to += drift;
            let (progress, eased) = glide_progress(time - motion.start);
            set_scroll_top(&timeline, motion.from + (motion.to - motion.from) * eased);
            motion.written = scroll_top(&timeline);
            *glide.motion.borrow_mut() = motion;
            if progress < 1.0 {
                let next = glide.step.borrow().as_ref().and_then(|step| {
                    window()
                        .request_animation_frame(step.as_ref().unchecked_ref())
                        .ok()
                });
                *glide.frame.borrow_mut() = next.unwrap_or_default();
            } else {
                stop_glide(&timeline);
            }
        }
    });
    *glide.frame.borrow_mut() = window()
        .request_animation_frame(step.as_ref().unchecked_ref())
        .unwrap_or_default();
    *glide.step.borrow_mut() = Some(step);
    GLIDES.with(|glides| glides.borrow_mut().push((timeline.clone(), glide)));
}

/// Hands a wheel event over the rail to the timeline: listeners on the timeline see a copy
/// first and may cancel it, then the timeline scrolls by the event's distance.
fn forward(event: &WheelEvent, timeline: &HtmlElement) {
    if event.default_prevented() || event.ctrl_key() || event.delta_y() == 0.0 {
        return;
    }
    event.prevent_default();
    let init = js_sys::Object::new();
    for key in ["bubbles", "cancelable"] {
        let _ = js_sys::Reflect::set(&init, &key.into(), &JsValue::TRUE);
    }
    for key in [
        "deltaX",
        "deltaY",
        "deltaZ",
        "deltaMode",
        "clientX",
        "clientY",
        "screenX",
        "screenY",
        "altKey",
        "metaKey",
        "shiftKey",
    ] {
        if let Ok(value) = js_sys::Reflect::get(event, &key.into()) {
            let _ = js_sys::Reflect::set(&init, &key.into(), &value);
        }
    }
    let Ok(forwarded) = WheelEvent::new_with_event_init_dict("wheel", init.unchecked_ref()) else {
        return;
    };
    if !timeline.dispatch_event(&forwarded).unwrap_or(false) {
        return;
    }
    let distance =
        event.delta_y() * pixels_per_unit(event.delta_mode(), f64::from(timeline.client_height()));
    let wheel_delta_y = js_sys::Reflect::get(event, &"wheelDeltaY".into())
        .ok()
        .filter(|value| !value.is_undefined())
        .map(|value| value.as_f64().unwrap_or(f64::NAN));
    let reduced = window()
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches());
    if precise(event.delta_mode(), wheel_delta_y, event.delta_y()) || reduced {
        stop_glide(timeline);
        let options = web_sys::ScrollToOptions::new();
        options.set_top(distance);
        timeline.scroll_by_with_scroll_to_options(&options);
        return;
    }
    glide_by(timeline, distance);
}

/// Scrolls `viewport` with the wheel over `rail` until dropped; `navigate` runs first, so the
/// transcript stops following new replies.
pub(super) struct TimelineWheel {
    rail: HtmlElement,
    handler: Closure<dyn FnMut(WheelEvent)>,
}

impl Drop for TimelineWheel {
    fn drop(&mut self) {
        let _ = self
            .rail
            .remove_event_listener_with_callback("wheel", self.handler.as_ref().unchecked_ref());
    }
}

pub(super) fn bind(
    rail: &HtmlElement,
    viewport: &HtmlElement,
    navigate: impl Fn() + 'static,
) -> Option<TimelineWheel> {
    let viewport = viewport.clone();
    let handler = Closure::<dyn FnMut(WheelEvent)>::new(move |event: WheelEvent| {
        let delta_y = event.delta_y();
        if event.default_prevented() || event.ctrl_key() || delta_y == 0.0 || delta_y.is_nan() {
            return;
        }
        navigate();
        forward(&event, &viewport);
    });
    let options = AddEventListenerOptions::new();
    options.set_passive(false);
    rail.add_event_listener_with_callback_and_add_event_listener_options(
        "wheel",
        handler.as_ref().unchecked_ref(),
        &options,
    )
    .ok()?;
    Some(TimelineWheel {
        rail: rail.clone(),
        handler,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_units_scale_to_pixels() {
        assert_eq!(pixels_per_unit(DOM_DELTA_PIXEL, 600.0), 1.0);
        assert_eq!(pixels_per_unit(DOM_DELTA_LINE, 600.0), 16.0);
        assert_eq!(pixels_per_unit(DOM_DELTA_PAGE, 600.0), 600.0);
    }

    #[test]
    fn trackpads_and_precise_wheels_scroll_at_once() {
        // Firefox reports no legacy delta.
        assert!(precise(DOM_DELTA_PIXEL, None, 37.0));
        // Chrome and Safari report the legacy delta as -1 or -3 times the pixel delta.
        assert!(precise(DOM_DELTA_PIXEL, Some(-12.0), 12.0));
        assert!(precise(DOM_DELTA_PIXEL, Some(-36.0), 12.0));
        assert!(precise(DOM_DELTA_PIXEL, Some(-36.5), 12.2));
        // A mouse notch: 120 legacy units for 100 pixels.
        assert!(!precise(DOM_DELTA_PIXEL, Some(-120.0), 100.0));
        assert!(!precise(DOM_DELTA_LINE, None, 3.0));
        assert!(!precise(DOM_DELTA_PIXEL, Some(f64::NAN), 3.0));
    }

    #[test]
    fn glides_stay_in_range_and_ease_out() {
        assert_eq!(glide_target(100.0, 250.0, 300.0), 300.0);
        assert_eq!(glide_target(100.0, -250.0, 300.0), 0.0);
        assert_eq!(glide_target(100.0, 50.0, 300.0), 150.0);
        // Content shorter than the viewport has no range to scroll.
        assert_eq!(glide_target(0.0, 50.0, -20.0), 0.0);
        assert_eq!(glide_progress(-5.0), (0.0, 0.0));
        assert_eq!(glide_progress(75.0), (0.5, 0.875));
        assert_eq!(glide_progress(150.0), (1.0, 1.0));
        assert_eq!(glide_progress(400.0), (1.0, 1.0));
    }
}
