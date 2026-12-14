//! "Open in Browser" for a workspace HTML site: a loopback HTTP server for the
//! opened page's folder, shown in Minarbot's Browser panel (so Three.js, CDN
//! scripts, WebGL and ES modules work without weakening the offline File
//! Preview CSP).
//!
//! Each server serves only the folder of the page that was opened, answers
//! only requests addressed to its own loopback port, and stops once it has
//! served nothing for an hour; opening the page again starts it anew.

use super::{error, workspace, Result};
use crate::sync::Mutex;
use axum::{
    extract::{Path as AxumPath, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::oneshot};

const MAX_SERVERS: usize = 8;
const MAX_STATIC_BYTES: u64 = 64 * 1024 * 1024;
/// A preview server that served nothing for this long stops. Long enough
/// that a page left open over a break still reloads.
const IDLE: Duration = Duration::from_secs(60 * 60);

struct LiveEntry {
    port: u16,
    last_used: u64,
    shutdown: oneshot::Sender<()>,
}

/// The running preview servers, by site folder.
struct Previews {
    idle: Duration,
    servers: Mutex<(u64, HashMap<PathBuf, LiveEntry>)>,
}

static PREVIEWS: LazyLock<Previews> = LazyLock::new(|| Previews::new(IDLE));

/// What one preview server serves, and to whom.
#[derive(Clone)]
struct Site {
    root: Arc<PathBuf>,
    hosts: Arc<[String; 2]>,
    served: Arc<Mutex<Instant>>,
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

async fn serve_root(State(site): State<Site>) -> Response {
    serve_file(site.root, "index.html".into()).await
}

async fn serve_path(State(site): State<Site>, AxumPath(path): AxumPath<String>) -> Response {
    serve_file(site.root, path).await
}

/// Answers only requests addressed to this server's own loopback port, and
/// notes when it last served one.
async fn own_host(State(site): State<Site>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if !site.hosts.iter().any(|allowed| allowed == host) {
        return StatusCode::FORBIDDEN.into_response();
    }
    *site.served.lock() = Instant::now();
    next.run(request).await
}

/// Resolves once `served` is older than `idle`.
async fn idle_for(served: Arc<Mutex<Instant>>, idle: Duration) {
    let tick = (idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(30));
    loop {
        tokio::time::sleep(tick).await;
        if served.lock().elapsed() >= idle {
            return;
        }
    }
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

/// Starts or reuses the preview server for the folder of `relative_path` in
/// `workspace_root` and returns the page's `http://127.0.0.1:<port>/<name>`.
pub async fn open(workspace_root: &Path, relative_path: &str) -> Result<Value> {
    PREVIEWS.open(workspace_root, relative_path).await
}

impl Previews {
    fn new(idle: Duration) -> Self {
        Self {
            idle,
            servers: Mutex::default(),
        }
    }

    /// The port of the running server for `site`, if one still runs.
    fn running(&self, site: &Path) -> Option<u16> {
        let mut servers = self.servers.lock();
        servers.0 = servers.0.wrapping_add(1);
        let seq = servers.0;
        let entry = servers.1.get_mut(site)?;
        if entry.shutdown.is_closed() {
            servers.1.remove(site);
            return None;
        }
        entry.last_used = seq;
        Some(entry.port)
    }

    async fn open(&self, workspace_root: &Path, relative_path: &str) -> Result<Value> {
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
        let page = fs::canonicalize(canonical_root.join(trimmed))
            .map_err(|_| error(404, "File not found."))?;
        let (Some(folder), Some(name)) = (page.parent(), page.file_name()) else {
            return Err(error(404, "File not found."));
        };
        if !folder.starts_with(&canonical_root) {
            return Err(error(404, "File not found."));
        }
        let folder = folder.to_path_buf();
        let port = match self.running(&folder) {
            Some(port) => port,
            None => self.start(folder).await?,
        };
        let encoded = encode_url_path(&name.to_string_lossy());
        Ok(json!({
            "url": format!("http://127.0.0.1:{port}/{encoded}"),
            "port": port,
        }))
    }

    async fn start(&self, folder: PathBuf) -> Result<u16> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| error(503, "Could not start local browser preview server."))?;
        let port = listener
            .local_addr()
            .map_err(|_| error(503, "Could not read local preview server port."))?
            .port();
        let (tx, rx) = oneshot::channel::<()>();
        let site = Site {
            root: Arc::new(folder.clone()),
            hosts: Arc::new([format!("127.0.0.1:{port}"), format!("localhost:{port}")]),
            served: Arc::new(Mutex::new(Instant::now())),
        };
        let idle = idle_for(site.served.clone(), self.idle);
        let app = Router::new()
            .route("/", get(serve_root))
            .route("/{*path}", get(serve_path))
            .layer(middleware::from_fn_with_state(site.clone(), own_host))
            .with_state(site);
        crate::supervisor::spawn("live preview", async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    tokio::select! {
                        _ = rx => {}
                        () = idle => {}
                    }
                })
                .await;
        });

        let mut servers = self.servers.lock();
        servers.0 = servers.0.wrapping_add(1);
        let seq = servers.0;
        if let Some(entry) = servers
            .1
            .get_mut(&folder)
            .filter(|entry| !entry.shutdown.is_closed())
        {
            // Another request started this site meanwhile; keep that one.
            let _ = tx.send(());
            entry.last_used = seq;
            return Ok(entry.port);
        }
        servers.1.retain(|_, entry| !entry.shutdown.is_closed());
        if servers.1.len() >= MAX_SERVERS {
            if let Some(oldest) = servers
                .1
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            {
                if let Some(evicted) = servers.1.remove(&oldest) {
                    let _ = evicted.shutdown.send(());
                }
            }
        }
        servers.1.insert(
            folder,
            LiveEntry {
                port,
                last_used: seq,
                shutdown: tx,
            },
        );
        Ok(port)
    }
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

    /// The status line a request for `path` with `host` gets from `port`.
    async fn status_line(port: u64, host: &str, path: &str) -> crate::db::Result<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port as u16)).await?;
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await?;
        Ok(reply.lines().next().unwrap_or_default().to_owned())
    }

    fn workspace_with_site() -> crate::db::Result<PathBuf> {
        let root = std::env::temp_dir().join(format!("minarbot-live-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("site"))?;
        fs::create_dir_all(root.join("notes"))?;
        fs::write(root.join("site/index.html"), "<!doctype html><h1>Site</h1>")?;
        fs::write(root.join("notes/private.txt"), "owner notes")?;
        Ok(root)
    }

    #[tokio::test]
    async fn a_preview_serves_only_the_opened_pages_folder_to_its_own_address(
    ) -> crate::db::Result<()> {
        let root = workspace_with_site()?;
        let opened = open(&root, "site/index.html")
            .await
            .map_err(|e| e.message)?;
        let port = opened["port"].as_u64().ok_or("port")?;
        assert_eq!(opened["url"], format!("http://127.0.0.1:{port}/index.html"));
        let own = format!("127.0.0.1:{port}");
        assert!(status_line(port, &own, "/index.html")
            .await?
            .contains(" 200 "));
        assert!(status_line(port, &format!("localhost:{port}"), "/")
            .await?
            .contains(" 200 "));
        // Files outside the opened page's folder are not served.
        for path in [
            "/notes/private.txt",
            "/../notes/private.txt",
            "/%2e%2e/notes/private.txt",
        ] {
            let line = status_line(port, &own, path).await?;
            assert!(!line.contains(" 200 "), "{path}: {line}");
        }
        // A request addressed to another host name is refused.
        let foreign = status_line(port, &format!("site.example:{port}"), "/index.html").await?;
        assert!(foreign.contains(" 403 "), "{foreign}");
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn a_preview_stops_once_it_served_nothing_for_the_idle_time() -> crate::db::Result<()> {
        let root = workspace_with_site()?;
        let previews = Previews::new(Duration::from_millis(200));
        let opened = previews
            .open(&root, "site/index.html")
            .await
            .map_err(|e| e.message)?;
        let port = opened["port"].as_u64().ok_or("port")?;
        let own = format!("127.0.0.1:{port}");
        // Requests keep it running.
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(status_line(port, &own, "/index.html")
                .await?
                .contains(" 200 "));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port as u16))
                .await
                .is_err(),
            "an idle preview kept serving"
        );
        // Opening the page again starts it anew.
        let again = previews
            .open(&root, "site/index.html")
            .await
            .map_err(|e| e.message)?;
        let port = again["port"].as_u64().ok_or("port")?;
        assert!(status_line(port, &format!("127.0.0.1:{port}"), "/")
            .await?
            .contains(" 200 "));
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
