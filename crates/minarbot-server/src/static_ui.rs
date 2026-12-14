use crate::{app_paths, appearance, local_error, text_header, web::Failure, AppState};
use axum::{
    body::Body,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

pub(crate) fn public_ui_asset(path: &str) -> bool {
    matches!(
        path,
        "/manifest.webmanifest"
            | "/icons/icon-192.png"
            | "/icons/icon-512.png"
            | "/icons/icon-maskable-512.png"
            | "/pair.css"
            | "/videos/tour.mp4"
            | "/videos/teams.mp4"
            | "/videos/routing.mp4"
            | "/videos/monitor.mp4"
            | "/videos/settings.mp4"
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
        Some("mp4") => "video/mp4",
        Some("webmanifest") => "application/manifest+json",
        Some("html") => "text/html",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    Range(u64, u64),
    Unsatisfiable,
}

fn parse_byte_range(header: &str, total: u64) -> Option<ByteRange> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    let start_str = start_str.trim();
    let end_str = end_str.trim();
    if total == 0 {
        return Some(ByteRange::Unsatisfiable);
    }
    if start_str.is_empty() {
        let suffix: u64 = end_str.parse().ok()?;
        if suffix == 0 {
            return Some(ByteRange::Unsatisfiable);
        }
        let start = total.saturating_sub(suffix);
        return Some(ByteRange::Range(start, total - 1));
    }
    let start: u64 = start_str.parse().ok()?;
    if start >= total {
        return Some(ByteRange::Unsatisfiable);
    }
    let end = if end_str.is_empty() {
        total - 1
    } else {
        let parsed: u64 = end_str.parse().ok()?;
        if parsed < start {
            return Some(ByteRange::Unsatisfiable);
        }
        parsed.min(total - 1)
    };
    Some(ByteRange::Range(start, end))
}

async fn serve_media(
    file_path: &Path,
    method: &Method,
    range_header: Option<&str>,
    mime: &'static str,
) -> Result<Response, Failure> {
    let mut file = match tokio::fs::File::open(file_path).await {
        Ok(file) => file,
        Err(_) => return Ok(local_error(404, "Page not found.")),
    };
    let total = file.metadata().await.map_err(|_| Failure::storage())?.len();

    let (status, start, end) = match range_header.and_then(|h| parse_byte_range(h, total)) {
        Some(ByteRange::Unsatisfiable) => {
            let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            response
                .headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            return Ok(response);
        }
        Some(ByteRange::Range(start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
    };

    let length = if total == 0 { 0 } else { end - start + 1 };
    let body = if *method == Method::HEAD || length == 0 {
        Body::empty()
    } else {
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| Failure::storage())?;
        let mut remaining = length;
        let stream = async_stream::stream! {
            let mut buf = vec![0u8; 64 * 1024];
            while remaining > 0 {
                let to_read = (buf.len() as u64).min(remaining) as usize;
                match file.read(&mut buf[..to_read]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        remaining -= n as u64;
                        yield Ok::<axum::body::Bytes, std::io::Error>(
                            axum::body::Bytes::copy_from_slice(&buf[..n]),
                        );
                    }
                    Err(error) => {
                        yield Err(error);
                        break;
                    }
                }
            }
        };
        Body::from_stream(stream)
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
            headers.insert(header::CONTENT_RANGE, value);
        }
    }
    Ok(response)
}

pub(crate) async fn serve(
    state: &AppState,
    method: &Method,
    path: &str,
    query: &str,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    if path.starts_with("/videos/") && public_ui_asset(path) {
        let file = state.config.dist.join(path.trim_start_matches('/'));
        let mime = mime_for(&file);
        return serve_media(&file, method, text_header(headers, "range"), mime).await;
    }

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
    fn byte_range_parsing_handles_standard_and_edge_cases() {
        assert_eq!(
            parse_byte_range("bytes=0-99", 1000),
            Some(ByteRange::Range(0, 99))
        );
        assert_eq!(
            parse_byte_range("bytes=500-", 1000),
            Some(ByteRange::Range(500, 999))
        );
        assert_eq!(
            parse_byte_range("bytes=-200", 1000),
            Some(ByteRange::Range(800, 999))
        );
        assert_eq!(
            parse_byte_range("bytes=0-5000", 1000),
            Some(ByteRange::Range(0, 999))
        );
        assert_eq!(
            parse_byte_range("bytes=1000-", 1000),
            Some(ByteRange::Unsatisfiable)
        );
        assert_eq!(
            parse_byte_range("bytes=50-10", 1000),
            Some(ByteRange::Unsatisfiable)
        );
        assert_eq!(parse_byte_range("bytes=0-1,2-3", 1000), None);
    }

    #[test]
    fn public_assets_include_tutorial_videos_and_posters() {
        for name in ["tour", "teams", "routing", "monitor", "settings"] {
            assert!(public_ui_asset(&format!("/videos/{name}.mp4")));
            assert!(public_ui_asset(&format!("/videos/{name}.jpg")));
        }
        assert!(!public_ui_asset("/videos/unknown.mp4"));
        assert!(!public_ui_asset("/videos/../tour.mp4"));
    }

    #[tokio::test]
    async fn serve_media_handles_full_head_partial_and_unsatisfiable_ranges(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("minarbot-static-ui-test-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir_all(&dir).await?;
        let file = dir.join("clip.mp4");
        tokio::fs::write(&file, b"0123456789abcdef").await?;

        let full = serve_media(&file, &Method::GET, None, "video/mp4")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers()[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(full.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(full.headers()[header::CONTENT_LENGTH], "16");
        let full_bytes = axum::body::to_bytes(full.into_body(), 1024).await?;
        assert_eq!(&full_bytes[..], b"0123456789abcdef");

        let head = serve_media(&file, &Method::HEAD, None, "video/mp4")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "16");
        assert!(axum::body::to_bytes(head.into_body(), 1024)
            .await?
            .is_empty());

        let partial = serve_media(&file, &Method::GET, Some("bytes=4-9"), "video/mp4")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(partial.headers()[header::CONTENT_RANGE], "bytes 4-9/16");
        assert_eq!(partial.headers()[header::CONTENT_LENGTH], "6");
        let part_bytes = axum::body::to_bytes(partial.into_body(), 1024).await?;
        assert_eq!(&part_bytes[..], b"456789");

        let bad = serve_media(&file, &Method::GET, Some("bytes=99-120"), "video/mp4")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(bad.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(bad.headers()[header::CONTENT_RANGE], "bytes */16");

        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }
}
