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

#[cfg(not(target_os = "linux"))]
pub fn capture_response(
    webview: tauri::Webview,
    kind: tauri::webview::PermissionKind,
    configured: &Url,
) -> tauri::webview::PermissionResponse {
    use tauri::webview::{PermissionKind, PermissionResponse};
    match kind {
        PermissionKind::Camera | PermissionKind::DisplayCapture => PermissionResponse::Deny,
        PermissionKind::Microphone => {
            if crate::media::trusted(
                webview.url().ok().as_ref(),
                Some(configured),
                webview.window().is_focused().unwrap_or(false),
            ) {
                PermissionResponse::Default
            } else {
                PermissionResponse::Deny
            }
        }
        _ => PermissionResponse::Default,
    }
}

#[cfg(target_os = "linux")]
pub fn notification_allowed(current: Option<&Url>, configured: &Url, focused: bool) -> bool {
    crate::media::trusted(current, Some(configured), focused)
}

#[cfg(target_os = "linux")]
pub fn linux_permissions(window: &WebviewWindow, configured: Url) -> Result<()> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
    use webkit2gtk::{
        glib::{object::Cast, translate::ToGlibPtr},
        NotificationPermissionRequest, PermissionRequestExt, SettingsExt,
        UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebViewExt,
    };
    let view = window.clone();
    let app_title = app_name(window.app_handle());
    window.with_webview(move |native| {
        let webview = native.inner();
        if let Some(settings) = webview.settings() {
            settings.set_enable_media_stream(true);
            settings.set_enable_webrtc(true);
        }
        webview.connect_permission_request(move |webview, request| {
            let (title, message) = if request
                .downcast_ref::<NotificationPermissionRequest>()
                .is_some()
            {
                (
                    format!("{app_title} notifications"),
                    "Allow this server to send notifications?".to_owned(),
                )
            } else if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
                // SAFETY: the binding omits this read-only query; media owns a live WebKit request.
                let display = unsafe {
                    webkit2gtk::ffi::webkit_user_media_permission_is_for_display_device(
                        media.to_glib_none().0,
                    ) != 0
                };
                if !audio_only(
                    media.is_for_audio_device(),
                    media.is_for_video_device(),
                    display,
                ) {
                    request.deny();
                    return true;
                }
                (
                    format!("{app_title} microphone"),
                    format!(
                        "Allow {} to use your microphone for dictation and live conversations?",
                        configured.origin().ascii_serialization()
                    ),
                )
            } else {
                request.deny();
                return true;
            };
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
                .message(message)
                .title(title)
                .parent(&view)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Allow".into(),
                    "Deny".into(),
                ))
                .show(move |allow| {
                    let _ = send.send(allow);
                });
            let view = view.clone();
            let configured = configured.clone();
            webkit2gtk::glib::MainContext::default().spawn_local(async move {
                if receive.await.unwrap_or(false)
                    && wait_for_permission_focus(&view, &configured).await
                {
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

#[cfg(target_os = "linux")]
async fn wait_for_permission_focus(view: &WebviewWindow, configured: &Url) -> bool {
    use std::time::{Duration, Instant};

    // GTK can report the Minarbot window inactive until the window manager
    // processes the dialog closing. Give it a short time to return focus.
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match permission_after_prompt(
            view.url().ok().as_ref(),
            configured,
            view.is_visible().unwrap_or(false),
            view.is_focused().unwrap_or(false),
            Instant::now() >= deadline,
        ) {
            PermissionDecision::Allow => return true,
            PermissionDecision::Deny => return false,
            PermissionDecision::WaitForFocus => {
                webkit2gtk::glib::timeout_future(Duration::from_millis(10)).await;
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum PermissionDecision {
    Allow,
    Deny,
    WaitForFocus,
}

#[cfg(target_os = "linux")]
fn permission_after_prompt(
    current: Option<&Url>,
    configured: &Url,
    visible: bool,
    focused: bool,
    expired: bool,
) -> PermissionDecision {
    if expired
        || !visible
        || !current.is_some_and(|url| crate::connection::same_origin(url, configured))
    {
        PermissionDecision::Deny
    } else if focused {
        PermissionDecision::Allow
    } else {
        PermissionDecision::WaitForFocus
    }
}

#[cfg(target_os = "linux")]
fn audio_only(audio: bool, video: bool, display: bool) -> bool {
    audio && !video && !display
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn permission_waits_briefly_for_the_visible_server_to_regain_focus() -> Result<()> {
        let server = crate::connection::origin("https://server.example:4317")?;
        let page = server.join("/agents/voice")?;
        let decide = |visible, focused, expired| {
            permission_after_prompt(Some(&page), &server, visible, focused, expired)
        };
        assert_eq!(decide(true, false, false), PermissionDecision::WaitForFocus);
        assert_eq!(decide(true, true, false), PermissionDecision::Allow);
        assert_eq!(decide(true, false, true), PermissionDecision::Deny);
        assert_eq!(decide(true, true, true), PermissionDecision::Deny);
        assert_eq!(decide(false, false, false), PermissionDecision::Deny);
        assert_eq!(decide(false, true, false), PermissionDecision::Deny);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn permission_denies_a_missing_or_changed_server_without_waiting() -> Result<()> {
        let server = crate::connection::origin("https://server.example:4317")?;
        let other = Url::parse("https://server.example:4318/")?;
        for current in [None, Some(&other)] {
            for focused in [false, true] {
                assert_eq!(
                    permission_after_prompt(current, &server, true, focused, false),
                    PermissionDecision::Deny
                );
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_audio_capture_can_reach_native_consent() -> crate::connection::Result<()> {
        assert!(audio_only(true, false, false));
        assert!(!audio_only(false, false, false));
        assert!(!audio_only(true, true, false));
        assert!(!audio_only(false, true, false));
        assert!(!audio_only(true, false, true));
        assert!(!audio_only(false, false, true));
        Ok(())
    }

    #[test]
    fn distinguishes_nightly_identifier_and_ports() {
        assert!(!is_nightly_id("com.minarbot.desktop.tauri"));
        assert!(!is_nightly_id("com.minarbot.desktop"));
        assert!(is_nightly_id("com.minarbot.desktop.nightly"));
        assert_eq!(default_port(false), 4317);
        assert_eq!(default_port(true), 4318);
    }
}
