//! The client build this server serves, named on every API answer.
//!
//! A browser tab keeps running the client it loaded. After an update the
//! server serves only the new build's files, so an older tab could no
//! longer load the screens it had not opened yet. The tab compares this
//! header with the start script of its own document and loads the new
//! build when they differ.

use crate::{appearance, sync::Mutex, AppState};
use axum::{
    extract::{Request, State},
    http::HeaderValue,
    middleware::Next,
    response::Response,
};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The served document's start script, such as
/// `/_leptos/assets/app-start.0123456789abcdef.js`. Its name changes with
/// every module of the build.
pub(crate) const HEADER: &str = "minarbot-client";

/// The served document as last read. An update or a rebuild replaces the
/// file while the server runs, which changes its time or its size.
struct Seen {
    dist: PathBuf,
    file: Option<(SystemTime, u64)>,
    build: Option<HeaderValue>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// The start script of the app document under `dist`, or `None` when no
/// client is installed there.
pub(crate) fn current(dist: &Path) -> Option<HeaderValue> {
    let document = dist.join(appearance::APP_DOCUMENT);
    let file = std::fs::metadata(&document)
        .ok()
        .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
    let mut seen = SEEN.lock();
    if let Some(seen) = seen
        .as_ref()
        .filter(|seen| seen.dist == dist && file.is_some() && seen.file == file)
    {
        return seen.build.clone();
    }
    // Read again only when the document changed: a look at its metadata is
    // all an answer costs.
    let build = std::fs::read_to_string(&document)
        .ok()
        .as_deref()
        .and_then(appearance::startup_asset)
        .and_then(|start| HeaderValue::from_str(start).ok());
    *seen = Some(Seen {
        dist: dist.to_owned(),
        file,
        build: build.clone(),
    });
    build
}

/// Names the served client build on API answers, forwarded ones included.
pub(crate) async fn name(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    if api {
        match current(&state.config.dist) {
            Some(build) => response.headers_mut().insert(HEADER, build),
            None => response.headers_mut().remove(HEADER),
        };
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_start_script_of_the_served_document() -> Result<(), Box<dyn std::error::Error>> {
        let dist = std::env::temp_dir().join(format!("client-build-{}", std::process::id()));
        std::fs::create_dir_all(dist.join("_leptos"))?;
        std::fs::write(
            dist.join(appearance::APP_DOCUMENT),
            r#"<script type="module" src="/_leptos/assets/app-start.0123456789abcdef.js"></script>"#,
        )?;
        let build = current(&dist);
        std::fs::remove_dir_all(&dist)?;
        assert_eq!(
            build.as_ref().and_then(|value| value.to_str().ok()),
            Some("/_leptos/assets/app-start.0123456789abcdef.js")
        );
        Ok(())
    }
}
