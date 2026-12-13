//! The app's own Android code (`NativePlugin.kt`): push registration, the
//! system bar colours, Back, the resume signal, the launch splash and the QR
//! code scanner. It exposes no JavaScript
//! commands, so no webview can call it; only Rust does. The one thing a page can
//! do is ask for the bars to be painted again (`MinarbotBars.changed()`).

use tauri::{
    plugin::{Builder, TauriPlugin},
    AppHandle, Manager, WebviewWindow, Wry,
};

#[cfg(target_os = "android")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "android")]
pub(crate) struct Native {
    handle: tauri::plugin::PluginHandle<Wry>,
    foreground: AtomicBool,
}

#[cfg(target_os = "android")]
pub(crate) fn handle(app: &AppHandle) -> Option<tauri::plugin::PluginHandle<Wry>> {
    app.try_state::<Native>()
        .map(|native| native.handle.clone())
}

pub fn init() -> TauriPlugin<Wry> {
    Builder::<Wry>::new("minarbot-native")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            {
                let handle = _api.register_android_plugin("com.minarbot.mobile", "NativePlugin")?;
                _app.manage(Native {
                    handle,
                    foreground: AtomicBool::new(true),
                });
            }
            Ok(())
        })
        .build()
}

/// Ends the launch splash: the page the owner should see is ready.
#[cfg(target_os = "android")]
pub fn ready(app: &AppHandle) {
    let Some(handle) = handle(app) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if let Err(error) = handle
            .run_mobile_plugin_async::<serde_json::Value>("ready", serde_json::json!({}))
            .await
        {
            log::warn!("Could not end the splash: {error}");
        }
    });
}

#[cfg(not(target_os = "android"))]
pub fn ready(_app: &AppHandle) {}

/// Opens Google's code scanner and returns the scanned text, or `None` when
/// the owner closed it.
#[cfg(target_os = "android")]
pub async fn scan(app: &AppHandle) -> crate::connection::Result<Option<String>> {
    let handle = handle(app).ok_or("The native plugin is not loaded.")?;
    let reply = handle
        .run_mobile_plugin_async::<serde_json::Value>("scan", serde_json::json!({}))
        .await
        .map_err(|error| error.to_string())?;
    Ok(reply["value"].as_str().map(str::to_owned))
}

#[cfg(not(target_os = "android"))]
pub async fn scan(_app: &AppHandle) -> crate::connection::Result<Option<String>> {
    Err("Scanning needs the Android app.".into())
}

/// Calls `on_resume` each time the owner returns to the app. Tauri does not report
/// an Android activity resume as `RunEvent::Resumed`, so the plugin sends it.
pub fn on_resume(app: &AppHandle, on_resume: impl Fn(&AppHandle) + Send + Sync + 'static) {
    listen(app, "resume", move |app| {
        set_foreground(app, true);
        on_resume(app);
    });
    listen(app, "pause", |app| set_foreground(app, false));
}

// Tao does not expose Android window focus; the private native lifecycle owns this state.
#[cfg(target_os = "android")]
pub(crate) fn foreground(app: &AppHandle) -> bool {
    app.try_state::<Native>()
        .is_some_and(|native| native.foreground.load(Ordering::SeqCst))
}

#[cfg(target_os = "android")]
fn set_foreground(app: &AppHandle, foreground: bool) {
    if let Some(native) = app.try_state::<Native>() {
        native.foreground.store(foreground, Ordering::SeqCst);
    }
}

#[cfg(not(target_os = "android"))]
fn set_foreground(_app: &AppHandle, _foreground: bool) {}

/// Calls `on_bars` when the page's theme or route changed, so the bars can follow.
pub fn on_bars(app: &AppHandle, on_bars: impl Fn(&AppHandle) + Send + Sync + 'static) {
    listen(app, "bars", on_bars);
}

#[cfg(target_os = "android")]
fn listen(
    app: &AppHandle,
    event: &'static str,
    on_event: impl Fn(&AppHandle) + Send + Sync + 'static,
) {
    let Some(handle) = handle(app) else {
        return;
    };
    let target = app.clone();
    let channel = tauri::ipc::Channel::<serde_json::Value>::new(move |_| {
        on_event(&target);
        Ok(())
    });
    tauri::async_runtime::spawn(async move {
        if let Err(error) = handle
            .run_mobile_plugin_async::<serde_json::Value>(
                "registerListener",
                serde_json::json!({ "event": event, "handler": channel }),
            )
            .await
        {
            log::error!("Could not listen for {event}: {error}");
        }
    });
}

#[cfg(not(target_os = "android"))]
fn listen(
    _app: &AppHandle,
    _event: &'static str,
    _on_event: impl Fn(&AppHandle) + Send + Sync + 'static,
) {
}

/// Watches the server page for a theme change made inside it (the root's theme
/// attributes or the system colour scheme) and asks for the bars to be painted again.
const THEME_WATCH: &str = "(() => {
  if (window.__minarbotBars || !window.MinarbotBars) return;
  window.__minarbotBars = true;
  let timer = 0;
  const changed = () => { clearTimeout(timer); timer = setTimeout(() => window.MinarbotBars.changed(), 60); };
  new MutationObserver(changed).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'data-color-theme', 'class', 'style'] });
  matchMedia('(prefers-color-scheme: dark)').addEventListener('change', changed);
})()";

/// Starts [`THEME_WATCH`] in a loaded server page.
pub fn watch_theme(window: &WebviewWindow) {
    if let Err(error) = window.eval(THEME_WATCH) {
        log::warn!("Could not watch the page theme: {error}");
    }
}

/// Paints the bars again after a theme or route change: now, and once the
/// new route has rendered.
pub fn repaint_system_bars(window: &WebviewWindow) {
    check_bars(window);
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        check_bars(&window);
    });
}

/// The colour at the top of the page, as `[r, g, b]`: the first opaque background
/// under the top edge, or the canvas white.
const TOP_COLOUR: &str = "(() => {
  for (let node = document.elementFromPoint(innerWidth / 2, 1); node; node = node.parentElement) {
    const parts = (getComputedStyle(node).backgroundColor.match(/[\\d.]+/g) || []).map(Number);
    if (parts.length >= 3 && (parts.length < 4 || parts[3] > 0)) return parts.slice(0, 3);
  }
  return [255, 255, 255];
})()";

/// Bar icon style and ARGB colour for a `TOP_COLOUR` result: dark icons over a light colour.
fn bar_style(result: &str) -> Option<(bool, i32)> {
    let rgb: Vec<f64> = serde_json::from_str(result).ok()?;
    let [r, g, b] = <[f64; 3]>::try_from(rgb)
        .ok()?
        .map(|part| part.clamp(0.0, 255.0));
    let light = 0.299 * r + 0.587 * g + 0.114 * b > 140.0;
    let argb = 0xFF00_0000_u32 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
    Some((light, i32::from_ne_bytes(argb.to_ne_bytes())))
}

/// Paints the system bars like the top of the page, now and once the page has
/// rendered (the web client paints after its script loads).
pub fn match_system_bars(window: &WebviewWindow) {
    check_bars(window);
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        check_bars(&window);
    });
}

fn check_bars(window: &WebviewWindow) {
    let app = window.app_handle().clone();
    let result = window.eval_with_callback(TOP_COLOUR, move |colour| {
        if let Some((light, colour)) = bar_style(&colour) {
            set_system_bars(&app, light, colour);
        }
    });
    if let Err(error) = result {
        log::warn!("Could not read the page colour: {error}");
    }
}

#[cfg(target_os = "android")]
fn set_system_bars(app: &AppHandle, light: bool, colour: i32) {
    let Some(handle) = handle(app) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if let Err(error) = handle
            .run_mobile_plugin_async::<serde_json::Value>(
                "systemBars",
                serde_json::json!({ "light": light, "color": colour }),
            )
            .await
        {
            log::warn!("Could not set the system bars: {error}");
        }
    });
}

#[cfg(not(target_os = "android"))]
fn set_system_bars(_app: &AppHandle, _light: bool, _colour: i32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_contrast_with_the_page_top() -> crate::connection::Result<()> {
        assert_eq!(bar_style("[17,17,19]"), Some((false, -0x00EE_EEED)));
        assert_eq!(
            bar_style("[248, 248, 250]").map(|style| style.0),
            Some(true)
        );
        assert_eq!(bar_style("[255,255,255]"), Some((true, -1)));
        for invalid in ["null", "{}", "[1,2]", "\"#fff\""] {
            assert_eq!(bar_style(invalid), None, "{invalid}");
        }
        Ok(())
    }
}
