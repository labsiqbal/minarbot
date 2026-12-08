use crate::connection::Result;
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

pub const NIGHTLY_IDENTIFIER: &str = "com.minarbot.desktop.nightly";
pub const STABLE_PORT: u16 = 4317;
pub const NIGHTLY_PORT: u16 = 4318;

pub fn is_nightly(app: &AppHandle) -> bool {
    is_nightly_id(&app.config().identifier)
}

pub fn is_nightly_id(identifier: &str) -> bool {
    identifier == NIGHTLY_IDENTIFIER
}

pub fn app_name(app: &AppHandle) -> &'static str {
    if is_nightly(app) {
        "Minarbot Nightly"
    } else {
        "Minarbot"
    }
}

pub const fn default_port(nightly: bool) -> u16 {
    if nightly {
        NIGHTLY_PORT
    } else {
        STABLE_PORT
    }
}

#[cfg(target_os = "linux")]
pub fn init_linux_wm_class(nightly: bool) {
    // Match `StartupWMClass` in minarbot-nightly.desktop so Wayland/Hyprland
    // keeps Stable and Nightly windows visually separated.
    if nightly {
        webkit2gtk::glib::set_prgname(Some("minarbot-nightly"));
        webkit2gtk::glib::set_application_name("Minarbot Nightly");
    } else {
        webkit2gtk::glib::set_application_name("Minarbot");
    }
}

#[cfg(target_os = "linux")]
pub fn notification_allowed(current: Option<&Url>, configured: &Url, focused: bool) -> bool {
    focused && current.is_some_and(|url| crate::connection::same_origin(url, configured))
}

#[cfg(target_os = "linux")]
pub fn linux_notifications(window: &WebviewWindow, configured: Url) -> Result<()> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
    use webkit2gtk::{
        glib::object::Cast, NotificationPermissionRequest, PermissionRequestExt, WebViewExt,
    };
    let view = window.clone();
    let dialog_title = format!("{} notifications", app_name(window.app_handle()));
    window.with_webview(move |native| {
        native
            .inner()
            .connect_permission_request(move |webview, request| {
                if request
                    .downcast_ref::<NotificationPermissionRequest>()
                    .is_none()
                {
                    request.deny();
                    return true;
                }
                let current = webview.uri().and_then(|uri| Url::parse(&uri).ok());
                if !notification_allowed(
                    current.as_ref(),
                    &configured,
                    view.is_focused().unwrap_or(false),
                ) {
                    request.deny();
                    return true;
                }
                // The browser owns secure-context checks. Grant permission only with native consent.
                let request = request.clone();
                let (send, receive) = tokio::sync::oneshot::channel();
                view.app_handle()
                    .dialog()
                    .message("Allow this server to send notifications?")
                    .title(&dialog_title)
                    .parent(&view)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "Allow".into(),
                        "Deny".into(),
                    ))
                    .show(move |allow| {
                        let _ = send.send(allow);
                    });
                let view = view.clone();
                webkit2gtk::glib::MainContext::default().spawn_local(async move {
                    if receive.await.unwrap_or(false) && view.is_visible().unwrap_or(false) {
                        request.allow();
                    } else {
                        request.deny();
                    }
                });
                true
            });
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_nightly_identifier_and_ports() {
        assert!(!is_nightly_id("com.minarbot.desktop.tauri"));
        assert!(!is_nightly_id("com.minarbot.desktop"));
        assert!(is_nightly_id("com.minarbot.desktop.nightly"));
        assert_eq!(default_port(false), 4317);
        assert_eq!(default_port(true), 4318);
    }
}
