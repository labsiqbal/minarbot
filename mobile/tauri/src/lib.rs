//! Minarbot for phones: a bundled connect form and the server's own web client
//! in one webview. The phone never runs a server; it connects to one on the
//! owner's tailnet.

#[path = "../../../desktop/tauri/src/connection.rs"]
mod connection;
#[path = "../../../desktop/tauri/src/media.rs"]
mod media;
mod native;
mod push;
mod settings;

use connection::{external, origin, probe, same_origin, Result};
use settings::Settings;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, MutexGuard,
    },
};
use tauri::{
    webview::{PageLoadEvent, WebviewWindowBuilder},
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
};
use tauri_plugin_opener::OpenerExt;

const WINDOW: &str = "main";

struct Phone {
    path: PathBuf,
    /// The server the webview may show. Navigation to any other origin is refused.
    server: Mutex<Option<Url>>,
    /// The loaded top page; permission callbacks cannot block Android's UI thread for its URL.
    page: Mutex<Option<Url>>,
    /// The server the owner picked, kept while the phone shows the connect form after a failure.
    saved: Mutex<Option<Url>>,
    /// Status and error the connect form shows next.
    form: Mutex<(String, String)>,
    generation: AtomicU64,
    /// Set until the form's first load opens the saved server; Android drops a navigation
    /// that starts before the first page has loaded.
    reopen: AtomicBool,
    /// A notification route that arrived before the server page was open.
    pending_route: Mutex<Option<String>>,
    push: push::Push,
}

fn lock<T>(value: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    value
        .lock()
        .map_err(|_| "Phone state lock poisoned.".into())
}

/// The server origins a phone accepts: HTTPS. Debug builds also accept plain HTTP on
/// loopback, which `adb reverse` maps to the development host. A Minarbot server answers
/// only on its own address, so the emulator's `10.0.2.2` alias would be refused anyway.
pub(crate) fn address(input: &str) -> Result<Url> {
    let url = origin(input)?;
    if url.scheme() != "https" && !cfg!(debug_assertions) {
        return Err("Use the server's HTTPS address.".into());
    }
    Ok(url)
}

fn connect_page(url: &Url) -> bool {
    matches!(
        (url.scheme(), url.host_str()),
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
    ) && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "/" | "/index.html")
}

fn window(app: &AppHandle) -> Result<WebviewWindow> {
    app.get_webview_window(WINDOW)
        .ok_or_else(|| "The app window is missing.".into())
}

fn showing_server(app: &AppHandle) -> Result<bool> {
    let current = window(app)?.url()?;
    Ok(lock(&app.state::<Phone>().server)?
        .as_ref()
        .is_some_and(|server| same_origin(&current, server)))
}

/// Shows the bundled form with a status or error, and the saved server filled in.
fn show_connect(app: &AppHandle, status: &str, error: &str) -> Result<()> {
    let state = app.state::<Phone>();
    *lock(&state.form)? = (status.to_owned(), error.to_owned());
    let window = window(app)?;
    let current = window.url()?;
    if connect_page(&current) {
        return fill_form(app, &window);
    }
    *lock(&state.server)? = None;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("status", status)
        .append_pair("error", error)
        .finish();
    // The page-load handler fills in the address once the form has loaded.
    window.navigate(connect_origin(&current).join(&format!("index.html?{query}"))?)?;
    Ok(())
}

/// The shared form reads its status from the query; the saved address and recent origins come from here.
fn fill_form(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    let state = app.state::<Phone>();
    let saved = lock(&state.saved)?
        .as_ref()
        .map(Url::to_string)
        .unwrap_or_default();
    let recent = Settings::load(&state.path).recent;
    let (status, error) = lock(&state.form)?.clone();
    window.eval(fill_form_script(&saved, &recent, &status, &error)?)?;
    Ok(())
}

fn fill_form_script(saved: &str, recent: &[String], status: &str, error: &str) -> Result<String> {
    Ok(format!(
        "(() => {{ const update = () => {{
            const saved = {saved};
            const input = document.querySelector('#server-url');
            if (input && !input.value) input.value = saved;
            const status = document.querySelector('#status');
            if (status) status.textContent = {status};
            const error = document.querySelector('#error');
            if (error) error.textContent = {error};
            const scan = document.querySelector('#scan');
            if (scan) scan.hidden = false;
            if (!input) return;
            const recent = {recent};
            const existing = document.querySelector('#minarbot-recent-servers');
            if (!recent.length) {{ if (existing) existing.remove(); return; }}
            const box = existing || document.createElement('div');
            if (!existing) {{
                box.id = 'minarbot-recent-servers';
                box.setAttribute('aria-label', 'Recent servers');
                Object.assign(box.style, {{
                    display: 'flex',
                    flexWrap: 'wrap',
                    gap: '8px',
                    marginTop: '10px',
                }});
                input.insertAdjacentElement('afterend', box);
            }}
            while (box.firstChild) box.removeChild(box.firstChild);
            for (const origin of recent) {{
                const chip = document.createElement('button');
                chip.type = 'button';
                const label = origin.endsWith('/') ? origin.slice(0, -1) : origin;
                chip.textContent = label;
                chip.title = origin;
                chip.setAttribute('aria-label', 'Connect to ' + label);
                Object.assign(chip.style, {{
                    width: 'auto',
                    maxWidth: '100%',
                    minHeight: '44px',
                    marginTop: '0',
                    padding: '8px 12px',
                    border: '1px solid rgba(128, 128, 144, 0.45)',
                    borderRadius: '999px',
                    background: 'transparent',
                    color: 'inherit',
                    fontSize: '13px',
                    fontWeight: origin === saved ? '600' : '500',
                    lineHeight: '1.2',
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                }});
                chip.addEventListener('click', () => {{
                    input.value = origin;
                    const form = input.form || input.closest('form');
                    if (!form) return;
                    const submit = form.querySelector('button[type=\"submit\"]');
                    if (submit && submit.disabled) return;
                    if (typeof form.requestSubmit === 'function') form.requestSubmit();
                    else form.dispatchEvent(new Event('submit', {{ cancelable: true, bubbles: true }}));
                }});
                box.appendChild(chip);
            }}
        }};
        if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', update, {{ once: true }});
        else update(); }})();",
        saved = serde_json::to_string(saved)?,
        recent = serde_json::to_string(recent)?,
        status = serde_json::to_string(status)?,
        error = serde_json::to_string(error)?,
    ))
}

/// The bundled page's origin differs per platform (tauri://localhost, http://tauri.localhost).
fn connect_origin(current: &Url) -> Url {
    if connect_page(current) {
        return current.clone();
    }
    let fallback = if cfg!(any(target_os = "android", windows)) {
        "http://tauri.localhost/"
    } else {
        "tauri://localhost/"
    };
    Url::parse(fallback).unwrap_or_else(|_| current.clone())
}

fn show_server(app: &AppHandle, url: Url, generation: u64) -> Result<()> {
    let state = app.state::<Phone>();
    if state.generation.load(Ordering::SeqCst) != generation {
        return Ok(());
    }
    let mut settings = Settings::load(&state.path);
    settings.record_server(url.to_string());
    settings.save(&state.path)?;
    *lock(&state.saved)? = Some(url.clone());
    *lock(&state.server)? = Some(url.clone());
    // Back from the server returns to the form; it shows no stale status then.
    *lock(&state.form)? = (String::new(), String::new());
    window(app)?.navigate(url)?;
    Ok(())
}

fn next_generation(app: &AppHandle) -> u64 {
    app.state::<Phone>()
        .generation
        .fetch_add(1, Ordering::SeqCst)
        + 1
}

/// Probes the server, then opens its web client; on failure shows the form with the error.
fn start_connection(app: &AppHandle, url: Url) {
    let app = app.clone();
    let generation = next_generation(&app);
    log::info!("Connecting to {}", url.origin().ascii_serialization());
    tauri::async_runtime::spawn(async move {
        let result = match probe(&url).await {
            Ok(()) => show_server(&app, url, generation),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            if app.state::<Phone>().generation.load(Ordering::SeqCst) == generation {
                log::warn!("Connection failed: {error}");
                if let Err(error) = show_connect(&app, "", &error.to_string()) {
                    log::error!("Could not show the connect form: {error}");
                }
            }
        }
    });
}

#[tauri::command]
async fn connect_server(
    address: String,
    webview: WebviewWindow,
) -> std::result::Result<(), String> {
    if webview.label() != WINDOW || !webview.url().is_ok_and(|url| connect_page(&url)) {
        return Err("Untrusted connection window.".into());
    }
    let app = webview.app_handle();
    let generation = next_generation(app);
    let url = self::address(&address).map_err(|error| error.to_string())?;
    probe(&url).await.map_err(|error| error.to_string())?;
    show_server(app, url, generation).map_err(|error| error.to_string())
}

/// Scans a QR code, such as the one in Settings > Devices, and returns the
/// server origin it names for the form to connect to; `None` when the owner
/// closed the scanner.
#[tauri::command]
async fn scan_server(webview: WebviewWindow) -> std::result::Result<Option<String>, String> {
    if webview.label() != WINDOW || !webview.url().is_ok_and(|url| connect_page(&url)) {
        return Err("Untrusted connection window.".into());
    }
    let Some(text) = native::scan(webview.app_handle())
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    scanned_origin(&text)
        .map(|url| Some(url.to_string()))
        .map_err(|error| error.to_string())
}

/// The server origin of a scanned link: Settings > Devices shows `<origin>/pair`.
fn scanned_origin(text: &str) -> Result<Url> {
    let url = Url::parse(text.trim()).map_err(|_| "This QR code is not a Minarbot address.")?;
    address(&url.origin().ascii_serialization())
}

/// A link from the web client's Minarbot menu: the origin of another Minarbot
/// to connect to, marked with `#minarbot-switch`. Other links keep their usual
/// handling.
fn switch_target(target: &Url) -> Option<Url> {
    if target.fragment() != Some("minarbot-switch")
        || target.path() != "/"
        || target.query().is_some()
    {
        return None;
    }
    address(&target.origin().ascii_serialization()).ok()
}

/// Coming back to the app: check the server is still there, and let the web client catch up.
fn resumed(app: &AppHandle) {
    log::info!("Resumed");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = async {
            if showing_server(&app)? {
                let server = lock(&app.state::<Phone>().server)?.clone();
                if let Some(server) = server {
                    if let Err(error) = probe(&server).await {
                        log::warn!("Server unreachable after resume: {error}");
                        next_generation(&app);
                        show_connect(&app, "", &error.to_string())?;
                    } else {
                        window(&app)?
                            .eval("document.dispatchEvent(new Event('visibilitychange'))")?;
                    }
                }
            } else {
                // After a failed attempt, try the saved server again. Bind before acting:
                // an `if let` would hold the lock while `show_connect` takes it again.
                let failed = !lock(&app.state::<Phone>().form)?.1.is_empty();
                let saved = lock(&app.state::<Phone>().saved)?.clone();
                if let (true, Some(saved)) = (failed, saved) {
                    show_connect(&app, "Connecting…", "")?;
                    start_connection(&app, saved);
                }
            }
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        if let Err(error) = result {
            log::error!("Resume failed: {error}");
        }
    });
}

/// The server route a notification asks to open, such as `/agents/<id>`.
fn route(server: &Url, path: &str) -> Option<Url> {
    if !path.starts_with('/') || path.starts_with("//") || path.contains('\\') {
        return None;
    }
    server
        .join(path)
        .ok()
        .filter(|url| same_origin(url, server))
}

/// Opens a notification's route in the server page, or once the server page is open.
pub(crate) fn open_route(app: &AppHandle, path: &str) {
    let result = (|| -> Result<()> {
        let state = app.state::<Phone>();
        if !showing_server(app)? {
            *lock(&state.pending_route)? = Some(path.to_owned());
            return Ok(());
        }
        let server = lock(&state.server)?.clone();
        let Some(target) = server.as_ref().and_then(|server| route(server, path)) else {
            log::warn!("Push: ignored a notification route outside the server");
            return Ok(());
        };
        window(app)?.eval(open_script(&target)?)?;
        Ok(())
    })();
    if let Err(error) = result {
        log::error!("Push: could not open the notification: {error}");
    }
}

/// Opens a route of the shown server inside its web client, without a page load;
/// a client without the `minarbot:open` listener loads the route instead.
fn open_script(target: &Url) -> Result<String> {
    let path = match target.query() {
        Some(query) => format!("{}?{query}", target.path()),
        None => target.path().to_owned(),
    };
    let path = serde_json::to_string(&path)?;
    Ok(format!(
        "if (window.dispatchEvent(new CustomEvent('minarbot:open', {{ detail: {path}, cancelable: true }}))) location.assign({path});"
    ))
}

fn navigation(app: &AppHandle, target: &Url) -> bool {
    if connect_page(target) {
        return true;
    }
    let server = app
        .try_state::<Phone>()
        .and_then(|state| state.server.lock().ok().map(|server| server.clone()))
        .flatten();
    let allowed = server
        .as_ref()
        .is_some_and(|server| same_origin(target, server));
    if !allowed {
        if let Some(other) = switch_target(target) {
            // Another Minarbot from the menu: check it, then open it in the app.
            start_connection(app, other);
            return false;
        }
    }
    if !allowed && external(target) {
        if let Err(error) = app.opener().open_url(target.as_str(), None::<&str>) {
            log::warn!("Could not open {target}: {error}");
        }
    }
    allowed
}

fn page_loaded(window: &WebviewWindow, url: &Url) {
    let app = window.app_handle();
    native::match_system_bars(window);
    if connect_page(url) {
        if let Err(error) = fill_form(app, window) {
            log::error!("Could not fill the connect form: {error}");
        }
        let state = app.state::<Phone>();
        let saved = state
            .reopen
            .swap(false, Ordering::SeqCst)
            .then(|| state.saved.lock().ok().and_then(|saved| saved.clone()))
            .flatten();
        match saved {
            // The splash stays until the saved server's page is ready.
            Some(saved) => start_connection(app, saved),
            None => native::ready(app),
        }
        return;
    }
    let Some(server) = app
        .try_state::<Phone>()
        .and_then(|state| state.server.lock().ok().map(|server| server.clone()))
        .flatten()
    else {
        return;
    };
    if same_origin(url, &server) {
        log::info!("Opened {}", server.origin().ascii_serialization());
        end_splash_when_ready(window);
        native::watch_theme(window);
        let state = app.state::<Phone>();
        state.push.deliver(window, &server);
        if let Some(path) = state
            .pending_route
            .lock()
            .ok()
            .and_then(|mut path| path.take())
        {
            open_route(app, &path);
        }
    }
}

/// True once the web client shows its page: the startup page is gone, the
/// app shows text and no lazy route is still loading. A page without the web
/// client counts as ready.
const PAGE_READY: &str = "(() => {
  const startup = document.getElementById('appearance-fallback');
  const root = document.getElementById('leptos-root');
  if (!startup || !root) return true;
  if (!startup.hidden) return root.hasAttribute('data-pairing');
  return root.innerText.trim() !== '' && ![...root.querySelectorAll('[role=status]')]
    .some(status => status.textContent.startsWith('Loading '));
})()";

/// Checks the server page every 150 ms and ends the launch splash once it is
/// ready. The Android side ends the splash after 10 seconds regardless.
fn end_splash_when_ready(window: &WebviewWindow) {
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        for _ in 0..60 {
            let (send, receive) = tokio::sync::oneshot::channel();
            let send = Mutex::new(Some(send));
            let asked = window.eval_with_callback(PAGE_READY, move |result| {
                if let Some(send) = send.lock().ok().and_then(|mut send| send.take()) {
                    let _ = send.send(result == "true");
                }
            });
            if asked.is_ok() && receive.await.unwrap_or(false) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        native::ready(window.app_handle());
    });
}

fn setup(app: &mut tauri::App) -> Result<()> {
    let path = app.path().app_config_dir()?.join("settings.json");
    let saved = Settings::load(&path).server();
    app.manage(Phone {
        path,
        server: Mutex::new(None),
        page: Mutex::new(None),
        saved: Mutex::new(saved.clone()),
        form: Mutex::default(),
        generation: AtomicU64::new(0),
        reopen: AtomicBool::new(saved.is_some()),
        pending_route: Mutex::default(),
        push: push::Push::default(),
    });
    let status = if saved.is_some() { "Connecting…" } else { "" };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("status", status)
        .finish();
    let handle = app.handle().clone();
    WebviewWindowBuilder::new(
        app,
        WINDOW,
        WebviewUrl::App(format!("index.html?{query}").into()),
    )
    .initialization_script_for_all_frames(include_str!(
        "../../../desktop/tauri/src/frame-permissions.js"
    ))
    .on_permission_request(|webview, kind| {
        use tauri::webview::{PermissionKind, PermissionResponse};
        match kind {
            PermissionKind::Camera | PermissionKind::DisplayCapture => PermissionResponse::Deny,
            PermissionKind::Microphone => {
                let server = webview
                    .app_handle()
                    .state::<Phone>()
                    .server
                    .lock()
                    .ok()
                    .and_then(|server| server.clone());
                let current = webview
                    .app_handle()
                    .state::<Phone>()
                    .page
                    .lock()
                    .ok()
                    .and_then(|page| page.clone());
                #[cfg(target_os = "android")]
                let focused = native::foreground(webview.app_handle());
                #[cfg(not(target_os = "android"))]
                let focused = webview.window().is_focused().unwrap_or(false);
                if media::trusted(current.as_ref(), server.as_ref(), focused) {
                    // Wry keeps Android's runtime permission dialog and WebKit's native prompt.
                    PermissionResponse::Default
                } else {
                    PermissionResponse::Deny
                }
            }
            _ => PermissionResponse::Default,
        }
    })
    .on_navigation(move |target| navigation(&handle, target))
    .on_page_load(|window, payload| {
        let state = window.app_handle().state::<Phone>();
        if let Ok(mut page) = state.page.lock() {
            *page = (payload.event() == PageLoadEvent::Finished).then(|| payload.url().clone());
        }
        if payload.event() == PageLoadEvent::Finished {
            page_loaded(&window, payload.url());
        }
    })
    .build()?;
    push::register(app.handle());
    native::on_resume(app.handle(), resumed);
    native::on_bars(app.handle(), |app| {
        if let Ok(window) = window(app) {
            native::repaint_system_bars(&window);
        }
    });
    *lock(&app.state::<Phone>().form)? = (status.into(), String::new());
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .plugin(native::init())
        .invoke_handler(tauri::generate_handler![connect_server, scan_server])
        .setup(|app| {
            if let Err(error) = setup(app) {
                log::error!("Minarbot could not start: {error}");
                return Err(error);
            }
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => log::error!("Minarbot failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_addresses_are_https_except_debug_loopback() -> Result<()> {
        assert_eq!(
            address("https://server.example:4317")?.as_str(),
            "https://server.example:4317/"
        );
        for invalid in [
            "http://server.example:4317",
            "http://10.0.2.2:4339",
            "http://127.0.0.1:4339/path",
        ] {
            assert!(address(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            address("http://127.0.0.1:4339").is_ok(),
            cfg!(debug_assertions)
        );
        Ok(())
    }

    #[test]
    fn notification_routes_stay_on_the_server() -> Result<()> {
        let server = Url::parse("https://server.example:4317/")?;
        assert_eq!(
            route(&server, "/agents/a1/conversations/t1").map(String::from),
            Some("https://server.example:4317/agents/a1/conversations/t1".into())
        );
        for path in [
            "agents",
            "//other.example/",
            "/\\other.example",
            "https://other.example/",
        ] {
            assert!(route(&server, path).is_none(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn notification_routes_open_inside_the_web_client() -> Result<()> {
        let target =
            Url::parse("https://server.example:4317/workflows?agent=a1&from=%2Fagents%2Fa1")?;
        assert_eq!(
            open_script(&target)?,
            "if (window.dispatchEvent(new CustomEvent('minarbot:open', { detail: \"/workflows?agent=a1&from=%2Fagents%2Fa1\", cancelable: true }))) location.assign(\"/workflows?agent=a1&from=%2Fagents%2Fa1\");"
        );
        // A quote in the path stays inside the string.
        let quoted = Url::parse("https://server.example/agents/a'1")?;
        assert!(open_script(&quoted)?.contains(r#"detail: "/agents/a'1""#));
        Ok(())
    }

    #[test]
    fn only_the_bundled_page_has_ipc_permissions() -> Result<()> {
        for page in [
            "tauri://localhost/index.html?status=x",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(connect_page(&Url::parse(page)?), "{page}");
        }
        for page in [
            "http://10.0.2.2:4339/",
            "https://server.example/",
            "http://tauri.localhost:8080/",
            "http://tauri.localhost/other.html",
        ] {
            assert!(!connect_page(&Url::parse(page)?), "{page}");
        }
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/connect.json"))?;
        assert_eq!(capability["webviews"], serde_json::json!([WINDOW]));
        assert_eq!(
            capability["permissions"],
            serde_json::json!(["allow-connect-server", "allow-scan-server"])
        );
        // A capability without `remote` applies only to the bundled origin, never the server page.
        assert!(capability.get("remote").is_none());
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))?;
        assert_eq!(
            config["app"]["security"]["capabilities"],
            serde_json::json!(["connect"])
        );
        Ok(())
    }

    #[test]
    fn scanned_codes_connect_to_their_origin() -> Result<()> {
        assert_eq!(
            scanned_origin("https://nuc.example.ts.net:4317/pair")?.as_str(),
            "https://nuc.example.ts.net:4317/"
        );
        assert_eq!(
            scanned_origin(" https://nuc.example.ts.net/ ")?.as_str(),
            "https://nuc.example.ts.net/"
        );
        for invalid in [
            "Minarbot",
            "http://server.example:4317/pair",
            "mailto:me@example.com",
        ] {
            assert!(scanned_origin(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn only_marked_menu_links_switch_minarbot() -> Result<()> {
        let target = Url::parse("https://nuc.example.ts.net:4318/#minarbot-switch")?;
        assert_eq!(
            switch_target(&target).map(String::from),
            Some("https://nuc.example.ts.net:4318/".into())
        );
        for other in [
            "https://nuc.example.ts.net:4318/",
            "https://nuc.example.ts.net:4318/#other",
            "https://nuc.example.ts.net:4318/agents#minarbot-switch",
            "https://nuc.example.ts.net:4318/?next=x#minarbot-switch",
            "http://nuc.example.ts.net:4318/#minarbot-switch",
        ] {
            assert!(switch_target(&Url::parse(other)?).is_none(), "{other}");
        }
        Ok(())
    }

    #[test]
    fn fill_form_script_renders_recent_servers_safely() -> Result<()> {
        let recent = vec![
            "https://nuc.example:4317/".to_owned(),
            "https://omarchy.example:4317/".to_owned(),
        ];
        let script = fill_form_script(
            "https://nuc.example:4317/",
            &recent,
            "",
            "Could not reach <server>",
        )?;
        assert!(script.contains("#server-url"));
        assert!(script.contains("#minarbot-recent-servers"));
        assert!(script.contains("document.createElement('button')"));
        assert!(script.contains("addEventListener('click'"));
        assert!(script.contains("https://omarchy.example:4317/"));
        assert!(!script.contains("innerHTML"));
        assert!(!script.contains("onclick="));
        Ok(())
    }
}
