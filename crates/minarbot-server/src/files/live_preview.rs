//! Managed loopback HTTP static preview server for opening workspace HTML sites
//! directly in Minarbot's Browser panel (enabling Three.js, CDN scripts, WebGL,
//! and ES modules without weakening the offline File Preview CSP).

use super::{error, workspace, Result};
use axum::{
    extract::{Path as AxumPath, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tokio::{net::TcpListener, sync::oneshot};

const MAX_SERVERS: usize = 8;
const MAX_STATIC_BYTES: u64 = 64 * 1024 * 1024;

struct LiveEntry {
    port: u16,
    last_used: u64,
    shutdown: Option<oneshot::Sender<()>>,
}

struct Registry {
    seq: u64,
    servers: HashMap<PathBuf, LiveEntry>,
}

fn registry() -> &'static Mutex<Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| {
        Mutex::new(Registry {
            seq: 0,
            servers: HashMap::new(),
        })
    })
}

fn is_html_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn has_hidden_segment(rel: &Path) -> bool {
    rel.components().any(|c| match c {
        Component::Normal(seg) => seg.to_str().is_some_and(|s| s.starts_with('.')),
        Component::ParentDir | Component::RootDir | Component::Prefix(_) => true,
        Component::CurDir => false,
    })
}

fn resolve_static(root: &Path, raw_rel: &str) -> std::result::Result<PathBuf, StatusCode> {
    let trimmed = raw_rel.trim_start_matches('/');
    let rel = if trimmed.is_empty() {
        PathBuf::from("index.html")
    } else {
        PathBuf::from(trimmed)
    };
    if has_hidden_segment(&rel) {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut candidate = root.join(&rel);
    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }
    let canonical = fs::canonicalize(&candidate).map_err(|_| StatusCode::NOT_FOUND)?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(canonical)
}

async fn serve_file(root: Arc<PathBuf>, rel: String) -> Response {
    let path = match resolve_static(&root, &rel) {
        Ok(p) => p,
        Err(status) => return status.into_response(),
    };
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if meta.len() > MAX_STATIC_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut res = ([(header::CONTENT_TYPE, content_type(&path))], bytes).into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn serve_root(State(root): State<Arc<PathBuf>>) -> Response {
    serve_file(root, "index.html".into()).await
}

async fn serve_path(
    State(root): State<Arc<PathBuf>>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    serve_file(root, path).await
}

fn encode_url_path(rel: &str) -> String {
    rel.trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|seg| {
            url::form_urlencoded::byte_serialize(seg.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Ensures a loopback HTTP static preview server is running for `workspace_root`
/// and returns the live `http://127.0.0.1:<port>/<relative_path>` URL.
pub async fn open(workspace_root: &Path, relative_path: &str) -> Result<Value> {
    let trimmed = relative_path.trim().trim_start_matches('/');
    if trimmed.is_empty() || !is_html_file(trimmed) {
        return Err(error(
            400,
            "Open in Browser is available for .html and .htm files.",
        ));
    }
    // Validate existence, containment, and symlink safety using workspace rules.
    let _ = workspace::download(workspace_root, trimmed)?;
    let canonical_root = fs::canonicalize(workspace_root)
        .map_err(|_| error(404, "Workspace folder is unavailable."))?;

    let existing_port = {
        let mut reg = registry()
            .lock()
            .map_err(|_| crate::web::Failure::storage())?;
        reg.seq = reg.seq.wrapping_add(1);
        let seq = reg.seq;
        reg.servers.get_mut(&canonical_root).map(|entry| {
            entry.last_used = seq;
            entry.port
        })
    };

    let port = if let Some(port) = existing_port {
        port
    } else {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| error(503, "Could not start local browser preview server."))?;
        let port = listener
            .local_addr()
            .map_err(|_| error(503, "Could not read local preview server port."))?
            .port();
        let (tx, rx) = oneshot::channel::<()>();
        let root_arc = Arc::new(canonical_root.clone());
        let app = Router::new()
            .route("/", get(serve_root))
            .route("/{*path}", get(serve_path))
            .with_state(root_arc);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        let mut reg = registry()
            .lock()
            .map_err(|_| crate::web::Failure::storage())?;
        reg.seq = reg.seq.wrapping_add(1);
        let seq = reg.seq;
        if let Some(entry) = reg.servers.get_mut(&canonical_root) {
            let _ = tx.send(());
            entry.last_used = seq;
            entry.port
        } else {
            if reg.servers.len() >= MAX_SERVERS {
                if let Some(oldest_key) = reg
                    .servers
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone())
                {
                    if let Some(mut evicted) = reg.servers.remove(&oldest_key) {
                        if let Some(stop) = evicted.shutdown.take() {
                            let _ = stop.send(());
                        }
                    }
                }
            }
            reg.servers.insert(
                canonical_root,
                LiveEntry {
                    port,
                    last_used: seq,
                    shutdown: Some(tx),
                },
            );
            port
        }
    };

    let encoded = encode_url_path(trimmed);
    Ok(json!({
        "url": format!("http://127.0.0.1:{port}/{encoded}"),
        "port": port,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_html_and_sibling_js_and_blocks_dotfiles() -> crate::db::Result<()> {
        let root = std::env::temp_dir().join(format!("minarbot-live-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root)?;
        fs::write(root.join("index.html"), "<!doctype html><h1>Hi</h1>")?;
        fs::write(root.join("app.js"), "console.log('ok');")?;
        fs::write(root.join(".env"), "SECRET=123")?;

        let first = open(&root, "index.html").await.map_err(|e| e.message)?;
        let url = first["url"].as_str().ok_or("url")?;
        let port = first["port"].as_u64().ok_or("port")?;
        let second = open(&root, "index.html").await.map_err(|e| e.message)?;
        assert_eq!(second["port"], port, "reuses running preview server");

        let client = reqwest::Client::new();
        let html_res = client.get(url).send().await?;
        assert_eq!(html_res.status(), 200);
        assert!(html_res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("text/html"));
        assert!(html_res.text().await?.contains("<h1>Hi</h1>"));

        let js_res = client
            .get(format!("http://127.0.0.1:{port}/app.js"))
            .send()
            .await?;
        assert_eq!(js_res.status(), 200);
        assert!(js_res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("text/javascript"));

        let env_res = client
            .get(format!("http://127.0.0.1:{port}/.env"))
            .send()
            .await?;
        assert_eq!(env_res.status(), 403);

        let non_html = open(&root, "app.js").await;
        assert_eq!(non_html.err().map(|e| e.status), Some(400));
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
