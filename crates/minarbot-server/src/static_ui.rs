use crate::{app_paths, appearance, local_error, text_header, web::Failure, AppState};
use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use std::path::Path;

pub(crate) fn public_ui_asset(path: &str) -> bool {
    matches!(
        path,
        "/manifest.webmanifest"
            | "/icons/icon-192.png"
            | "/icons/icon-512.png"
            | "/icons/icon-maskable-512.png"
            | "/pair.css"
            | "/videos/tour.jpg"
            | "/videos/teams.jpg"
            | "/videos/routing.jpg"
            | "/videos/monitor.jpg"
            | "/videos/settings.jpg"
    )
}

pub(crate) fn accepts_gzip(header: Option<&str>) -> bool {
    header.is_some_and(|value| {
        value.split(',').any(|item| {
            let mut parts = item.split(';').map(str::trim);
            parts
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("gzip"))
                && !parts.any(|param| {
                    param
                        .strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                        .is_some_and(|q| q <= 0.0)
                })
        })
    })
}

fn gzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::with_capacity(bytes.len() / 3), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn mime_for(file: &Path) -> &'static str {
    match file.extension().and_then(|value| value.to_str()) {
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webmanifest") => "application/manifest+json",
        Some("html") => "text/html",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub(crate) async fn serve(
    state: &AppState,
    path: &str,
    query: &str,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let gzip_ok = accepts_gzip(text_header(headers, "accept-encoding"));
    let leptos_asset = appearance::asset(path) || appearance::vendor_module(path);
    let (file, mut bytes, encoded, page) = if leptos_asset || public_ui_asset(path) {
        let file = state.config.dist.join(path.trim_start_matches('/'));
        let precompressed = if leptos_asset && gzip_ok {
            let mut gzip_file = file.as_os_str().to_owned();
            gzip_file.push(".gz");
            tokio::fs::read(gzip_file).await.ok()
        } else {
            None
        };
        let encoded = precompressed.is_some();
        let bytes = match precompressed {
            Some(bytes) => bytes,
            None => match tokio::fs::read(&file).await {
                Ok(bytes) => bytes,
                Err(_) => return Ok(local_error(404, "Page not found.")),
            },
        };
        (file, bytes, encoded, false)
    } else if let Some(target) = appearance::first_run_redirect(state, path, query) {
        return Ok(axum::response::Redirect::to(target).into_response());
    } else if app_paths::navigation(path) {
        let title = appearance::route_title(path, query);
        let document = appearance::APP_DOCUMENT;
        let Some(html) = appearance::load_document(&state.config.dist, document).await else {
            return Ok(appearance::recovery_page());
        };
        let html = appearance::document(&html, title, query, state.config.channel);
        (
            state.config.dist.join(document),
            html.into_bytes(),
            false,
            true,
        )
    } else {
        if path.starts_with(appearance::NAMESPACE) || path.starts_with("/assets/") {
            return Ok(local_error(404, "Page not found."));
        }
        return Ok((
            StatusCode::NOT_FOUND,
            axum::response::Html(include_str!("../../web/not-found.html")),
        )
            .into_response());
    };
    let mime = mime_for(&file);
    let compressible = matches!(
        mime,
        "text/html" | "text/javascript" | "text/css" | "image/svg+xml" | "application/wasm"
    );
    let compress = !leptos_asset && compressible && gzip_ok && bytes.len() > 1024;
    if compress {
        bytes = crate::supervisor::spawn_blocking("page compression", move || gzip(&bytes))
            .await
            .map_err(|_| Failure::storage())?
            .map_err(|_| Failure::storage())?;
    }
    let mut response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
    if compressible {
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    if encoded || compress {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if leptos_asset {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    if page {
        response.headers_mut().insert(
            "permissions-policy",
            HeaderValue::from_static("microphone=(self), camera=()"),
        );
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(appearance::POLICY),
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_acceptance_honours_q_values() {
        for (header, expected) in [
            (None, false),
            (Some("identity"), false),
            (Some("gzip"), true),
            (Some("GZIP"), true),
            (Some("br, gzip;q=0.5"), true),
            (Some("gzip;q=0"), false),
            (Some("gzip; q=0.0, deflate"), false),
            (Some("x-gzip"), false),
        ] {
            assert_eq!(accepts_gzip(header), expected, "{header:?}");
        }
    }

    #[test]
    fn gzip_round_trips() -> std::io::Result<()> {
        use std::io::Read;
        let text = "const x = 1;\n".repeat(400);
        let packed = gzip(text.as_bytes())?;
        assert!(packed.len() < text.len() / 10);
        let mut unpacked = String::new();
        flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut unpacked)?;
        assert_eq!(unpacked, text);
        Ok(())
    }

    #[test]
    fn tutorial_posters_are_served_and_videos_are_not() {
        for name in ["tour", "teams", "routing", "monitor", "settings"] {
            assert!(public_ui_asset(&format!("/videos/{name}.jpg")));
            // The videos play from the site.
            assert!(!public_ui_asset(&format!("/videos/{name}.mp4")));
        }
        assert!(!public_ui_asset("/videos/../tour.jpg"));
    }
}
