use crate::connection::same_origin;
use std::path::{Path, PathBuf};
use tauri::{webview::DownloadEvent, AppHandle, Manager, Url};

pub fn allowed_source(url: &Url, configured: &Url) -> bool {
    if same_origin(url, configured) {
        return true;
    }
    if url.scheme() == "blob" {
        if let Ok(inner) = Url::parse(url.path()) {
            return same_origin(&inner, configured);
        }
    }
    false
}

pub fn sanitize_file_name(candidate: Option<&str>) -> String {
    let raw = candidate
        .unwrap_or("")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "download".to_owned()
    } else {
        cleaned
    }
}

pub fn unique_destination(dir: &Path, file_name: &str) -> PathBuf {
    let safe = sanitize_file_name(Some(file_name));
    let initial = dir.join(&safe);
    if !initial.exists() {
        return initial;
    }
    let (stem, ext) = match safe.rfind('.') {
        Some(idx) if idx > 0 => (&safe[..idx], &safe[idx..]),
        _ => (safe.as_str(), ""),
    };
    for counter in 1..10_000_u32 {
        let candidate = dir.join(format!("{stem} ({counter}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    initial
}

fn resolve_download_dir(app: &AppHandle, current: &Path) -> PathBuf {
    if let Ok(dir) = app.path().download_dir() {
        if dir.is_absolute() {
            return dir;
        }
    }
    if let Ok(home) = app.path().home_dir() {
        if home.is_absolute() {
            return home.join("Downloads");
        }
    }
    if let Some(parent) = current.parent() {
        if parent.is_absolute() {
            return parent.to_path_buf();
        }
    }
    std::env::temp_dir()
}

pub fn handle(app: &AppHandle, event: DownloadEvent<'_>, configured: &Url) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            if !allowed_source(&url, configured) {
                return false;
            }
            let dir = resolve_download_dir(app, destination);
            if std::fs::create_dir_all(&dir).is_err() {
                return false;
            }
            let name = destination
                .file_name()
                .and_then(|n| n.to_str())
                .or_else(|| {
                    url.path_segments()
                        .and_then(|mut segments| segments.next_back())
                        .filter(|s| !s.is_empty())
                });
            let safe_name = sanitize_file_name(name);
            *destination = unique_destination(&dir, &safe_name);
            true
        }
        DownloadEvent::Finished { .. } => true,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{origin, Result};

    #[test]
    fn allows_only_configured_origin_and_its_blobs() -> Result<()> {
        let server = origin("https://omarchy.tail.ts.net:4317")?;
        assert!(allowed_source(
            &server.join("/api/agents/cyrus/panel/files/f1")?,
            &server
        ));
        assert!(allowed_source(
            &Url::parse("blob:https://omarchy.tail.ts.net:4317/2f1c-4a9b")?,
            &server
        ));
        assert!(!allowed_source(
            &Url::parse("https://evil.example/payload.html")?,
            &server
        ));
        assert!(!allowed_source(
            &Url::parse("blob:https://evil.example/2f1c-4a9b")?,
            &server
        ));
        assert!(!allowed_source(&Url::parse("file:///etc/passwd")?, &server));
        Ok(())
    }

    #[test]
    fn sanitizes_names_and_deduplicates_existing_files() -> Result<()> {
        assert_eq!(sanitize_file_name(Some("Jejak.html")), "Jejak.html");
        assert_eq!(sanitize_file_name(Some("../../etc/passwd")), "passwd");
        assert_eq!(sanitize_file_name(Some("..")), "download");
        assert_eq!(sanitize_file_name(None), "download");

        let dir = tempfile::tempdir()?;
        let first = unique_destination(dir.path(), "Jejak.html");
        assert_eq!(first, dir.path().join("Jejak.html"));
        std::fs::write(&first, b"<html></html>")?;

        let second = unique_destination(dir.path(), "Jejak.html");
        assert_eq!(second, dir.path().join("Jejak (1).html"));
        Ok(())
    }
}
