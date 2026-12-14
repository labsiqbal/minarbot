use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use url::form_urlencoded;

#[path = "../../web/src/routes.rs"]
mod routes;
pub use routes::SettingsRoute;
#[path = "../../web/src/workspace_route.rs"]
mod workspace_route;
pub use workspace_route::WorkspaceRoute;

pub const NAMESPACE: &str = "/_leptos/";
/// The one Leptos document for every workspace route, pairing included.
pub const APP_DOCUMENT: &str = "_leptos/app.html";
/// The document title when the route names none (chat, results, Computer).
pub const DEFAULT_TITLE: &str = "Conversation";

pub fn recovery_page() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html(include_str!("../../web/recovery.html")),
    )
        .into_response()
}

/// Pairing may load only the hashed startup module from the packaged document.
pub fn startup_asset(document: &str) -> Option<&str> {
    let (_, rest) = document.split_once(r#"<script type="module" src=""#)?;
    let (src, _) = rest.split_once('"')?;
    (src.ends_with(".js") && asset(src)).then_some(src)
}

pub async fn load_document(dist: &std::path::Path, name: &str) -> Option<String> {
    let html = tokio::fs::read_to_string(dist.join(name)).await.ok()?;
    let startup = startup_asset(&html)?;
    let file = dist.join(startup.trim_start_matches('/'));
    tokio::fs::metadata(file)
        .await
        .ok()?
        .is_file()
        .then_some(html)
}

/// Video hints take their tutorials and posters from the site (`SITE_VIDEOS`
/// in the web client's `video_hints.rs`); nothing else comes from outside.
pub const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data: https://minarbot.pages.dev; media-src 'self' https://minarbot.pages.dev; connect-src 'self'; frame-src 'self' https: http:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn asset(path: &str) -> bool {
    let Some((name, hash, extension)) = path
        .strip_prefix("/_leptos/assets/")
        .and_then(|file| file.rsplit_once('.'))
        .and_then(|(stem, extension)| {
            let (name, hash) = stem.rsplit_once('.')?;
            Some((name, hash, extension))
        })
    else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && hash.len() == 16
        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        && matches!(extension, "css" | "js" | "wasm" | "woff2" | "svg")
}

/// A module of a JavaScript library vendored beside the client under a
/// versioned directory, such as noVNC's `/_leptos/novnc-1.7.0/core/rfb.js`.
pub fn vendor_module(path: &str) -> bool {
    let segment = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    };
    let Some((library, file)) = path
        .strip_prefix(NAMESPACE)
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    let Some((name, version)) = library.split_once('-') else {
        return false;
    };
    let mut directories = file.split('/');
    let Some(module) = directories.next_back() else {
        return false;
    };
    !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_lowercase())
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && directories.all(segment)
        && module.strip_suffix(".js").is_some_and(segment)
}

pub fn route_title(path: &str, query: &str) -> Option<&'static str> {
    if let Some(section) = SettingsRoute::from_path(path) {
        return Some(section.title());
    }
    if form_urlencoded::parse(query.as_bytes())
        .any(|(key, _)| matches!(key.as_ref(), "result" | "computer"))
    {
        return None;
    }
    match WorkspaceRoute::from_path(path)? {
        WorkspaceRoute::Home => None,
        route => Some(route.title()),
    }
}

/// Whether some agent (including the Chief of Staff) can chat. `None` when the directory cannot be read.
fn ready(state: &crate::AppState) -> Option<bool> {
    let db = state.database.lock().ok()?;
    let directory = crate::data::agents::list(state, &db.connection).ok()?;
    let any_agent = directory["agents"]
        .as_array()?
        .iter()
        .any(|agent| agent["runnable"] == true && agent["hidden"] != true);
    let guide_ready = directory
        .get("guide")
        .is_some_and(|guide| guide["runnable"] == true && guide["hidden"] != true);
    Some(any_agent || guide_ready)
}

/// First run lives at `/welcome`: `/` leads there while no agent can chat,
/// and `/welcome` leads back to `/` once one can.
pub fn first_run_redirect(
    state: &crate::AppState,
    path: &str,
    query: &str,
) -> Option<&'static str> {
    let home = match WorkspaceRoute::from_path(path)? {
        WorkspaceRoute::Home => true,
        WorkspaceRoute::Welcome => false,
        _ => return None,
    };
    if home
        && form_urlencoded::parse(query.as_bytes())
            .any(|(key, _)| matches!(key.as_ref(), "result" | "computer"))
    {
        return None;
    }
    match (home, ready(state)?) {
        (true, false) => Some("/welcome"),
        (false, true) => Some("/"),
        _ => None,
    }
}

const NIGHTLY_FAVICON: &str = include_str!("../../web/assets/favicon-nightly.svg");

fn percent_encode(input: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(*byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn apply_nightly_branding(mut html: String) -> String {
    html = html
        .replace(" · Minarbot</title>", " · Minarbot Nightly</title>")
        .replace("Back to Minarbot", "Back to Minarbot Nightly");
    if let Some(start) = html.find("<link rel=\"icon\"") {
        if let Some(rel_end) = html[start..].find('>') {
            let end = start + rel_end + 1;
            let encoded = percent_encode(NIGHTLY_FAVICON);
            let replacement = format!(
                r#"<link rel="icon" type="image/svg+xml" href="data:image/svg+xml,{encoded}">"#
            );
            html.replace_range(start..end, &replacement);
        }
    }
    html
}

/// Fills the app document for one route. `title` comes from [`route_title`];
/// `Set up Minarbot` also tells the client that first run applies.
pub fn document(
    html: &str,
    title: Option<&str>,
    query: &str,
    channel: minarbot_launcher::channel::Channel,
) -> String {
    let initial = if title == Some(WorkspaceRoute::Welcome.title()) {
        "setup"
    } else {
        "workspace"
    };
    let title = title.unwrap_or(DEFAULT_TITLE);
    let from = form_urlencoded::parse(query.as_bytes())
        .find_map(|(key, value)| (key == "from").then_some(value))
        .filter(|value| {
            let path = value.split('?').next().unwrap_or("");
            !value.contains(['\\', '#'])
                && !value.chars().any(char::is_control)
                && path != "/settings"
                && !path.starts_with("/settings/")
                && crate::app_paths::navigation(path)
        });
    let return_to = from.as_deref().unwrap_or("/");
    let escape = |value: &str| {
        value
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let rendered = html
        .replace("__SETTINGS_TITLE__", title)
        .replace("__RETURN_TO__", &escape(return_to))
        .replace("__INITIAL__", initial);
    if channel == minarbot_launcher::channel::Channel::Nightly {
        apply_nightly_branding(rendered)
    } else {
        rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"<title>__SETTINGS_TITLE__ · Minarbot</title><div id="leptos-root" data-return-to="__RETURN_TO__" data-initial="__INITIAL__"></div>"#;

    #[test]
    fn the_policy_allows_outside_media_only_from_where_video_hints_play(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hints = include_str!("../../web/src/video_hints.rs");
        let (_, rest) = hints
            .split_once("const SITE_VIDEOS: &str = \"")
            .ok_or("video_hints.rs no longer names the site's videos")?;
        let (videos, _) = rest.split_once('"').ok_or("unterminated address")?;
        let origin = url::Url::parse(videos)?.origin().ascii_serialization();
        for allowed in [
            format!("; img-src 'self' data: {origin};"),
            format!("; media-src 'self' {origin};"),
        ] {
            assert!(POLICY.contains(&allowed), "{POLICY}");
        }
        // Images and media, and nothing else, may come from the site.
        assert_eq!(POLICY.matches(origin.as_str()).count(), 2, "{POLICY}");
        Ok(())
    }

    #[test]
    fn vendored_modules_are_versioned_javascript_paths() {
        for path in [
            "/_leptos/novnc-1.7.0/core/rfb.js",
            "/_leptos/novnc-1.7.0/vendor/pako/lib/zlib/inflate.js",
            "/_leptos/novnc-1.7.0/rfb.js",
        ] {
            assert!(vendor_module(path), "{path}");
        }
        for path in [
            "/_leptos/novnc-1.7.0/LICENSE",
            "/_leptos/novnc-1.7.0/provenance.json",
            "/_leptos/novnc-1.7.0/core/rfb.js.gz",
            "/_leptos/novnc-1.7.0/../app.html",
            "/_leptos/novnc-1.7.0/core/../rfb.js",
            "/_leptos/novnc-1.7.0//rfb.js",
            "/_leptos/novnc-1..7/core/rfb.js",
            "/_leptos/novnc-latest/core/rfb.js",
            "/_leptos/noVNC-1.7.0/core/rfb.js",
            "/_leptos/-1.7.0/core/rfb.js",
            "/_leptos/novnc-1.7.0/",
            "/_leptos/assets/app.0123456789abcdef.js",
            "/_leptos/hub-assets.json",
            "/novnc-1.7.0/core/rfb.js",
        ] {
            assert!(!vendor_module(path), "{path}");
        }
    }

    #[test]
    fn untitled_routes_get_the_conversation_title() {
        let html = document(HTML, None, "", minarbot_launcher::channel::Channel::Stable);
        assert!(
            html.contains("<title>Conversation · Minarbot</title>"),
            "{html}"
        );
        assert!(html.contains(r#"data-initial="workspace""#), "{html}");
        assert!(!html.contains("__"), "{html}");
    }

    #[test]
    fn setup_title_opens_first_run() {
        let html = document(
            HTML,
            Some(WorkspaceRoute::Welcome.title()),
            "",
            minarbot_launcher::channel::Channel::Stable,
        );
        assert!(
            html.contains("<title>Set up Minarbot · Minarbot</title>"),
            "{html}"
        );
        assert!(html.contains(r#"data-initial="setup""#), "{html}");
    }

    #[test]
    fn the_settings_list_is_a_route_but_never_the_page_to_return_to() {
        let title = SettingsRoute::from_path("/settings").map(SettingsRoute::title);
        assert_eq!(title, Some("Settings"));
        for from in ["%2Fsettings", "%2Fsettings%2Fgeneral"] {
            let html = document(
                HTML,
                title,
                &format!("from={from}"),
                minarbot_launcher::channel::Channel::Stable,
            );
            assert!(html.contains(r#"data-return-to="/""#), "{html}");
        }
    }

    #[test]
    fn settings_keep_their_title_and_escaped_return_path() {
        let html = document(
            HTML,
            SettingsRoute::from_path("/settings/providers").map(SettingsRoute::title),
            "from=%2Fagents%2F00000000-0000-4000-8000-000000000000%3Fx%3D%22",
            minarbot_launcher::channel::Channel::Stable,
        );
        assert!(
            html.contains("<title>Providers · Minarbot</title>"),
            "{html}"
        );
        assert!(html.contains(r#"data-initial="workspace""#), "{html}");
        assert!(
            html.contains("/agents/00000000-0000-4000-8000-000000000000?x=&quot;"),
            "{html}"
        );
    }

    #[test]
    fn nightly_branding_rewrites_title_and_favicon() {
        let rendered = document(
            &format!(
                r#"<link rel="icon" href="/_leptos/assets/minarbot.0123456789abcdef.svg">{HTML}"#
            ),
            None,
            "",
            minarbot_launcher::channel::Channel::Nightly,
        );
        assert!(rendered.contains("Conversation · Minarbot Nightly</title>"));
        assert!(rendered.contains("href=\"data:image/svg+xml,"));
        assert!(!rendered.contains("minarbot.0123456789abcdef.svg"));
    }
}
