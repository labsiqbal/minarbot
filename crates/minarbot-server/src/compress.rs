//! JSON answers travel gzip-compressed to clients that accept it. Only whole
//! bodies are compressed: an event stream or a forwarded body passes as it
//! comes, so nothing waits for a buffer to fill.

use axum::{
    body::{Body, HttpBody},
    extract::Request,
    http::{header, HeaderValue},
    middleware::Next,
    response::Response,
};

/// Smaller answers gain too little to be worth the work.
const SMALLEST: u64 = 1024;
const LARGEST: u64 = 32 * 1024 * 1024;

pub async fn json(request: Request, next: Next) -> Response {
    let accepts = crate::static_ui::accepts_gzip(
        request
            .headers()
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok()),
    );
    let response = next.run(request).await;
    if !accepts || !compressible(&response) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, LARGEST as usize).await else {
        return unanswered();
    };
    let zipped = match crate::supervisor::spawn_blocking("compress an answer", move || {
        gzip(&bytes).map_err(|_| bytes)
    })
    .await
    {
        Ok(Ok(zipped)) => zipped,
        Ok(Err(bytes)) => return Response::from_parts(parts, Body::from(bytes)),
        Err(_) => return unanswered(),
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts
        .headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
    Response::from_parts(parts, Body::from(zipped))
}

/// The fastest level: on a page of turns it is within a tenth of the
/// default level's size in half the time.
fn gzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::with_capacity(bytes.len() / 4), Compression::fast());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn unanswered() -> Response {
    crate::json_response(
        500,
        serde_json::json!({"error":"Minarbot could not send its answer.","code":"internal"}),
    )
}

/// A whole JSON body of a size worth compressing, not encoded yet.
fn compressible(response: &Response) -> bool {
    let headers = response.headers();
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|kind| kind.starts_with("application/json"))
        && !headers.contains_key(header::CONTENT_ENCODING)
        && response
            .body()
            .size_hint()
            .exact()
            .is_some_and(|size| (SMALLEST..=LARGEST).contains(&size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::io::Read;
    use tower_service::Service;

    fn app() -> Router {
        Router::new()
            .route(
                "/large",
                get(|| async { axum::Json(serde_json::json!({"text": "turn ".repeat(2000)})) }),
            )
            .route(
                "/small",
                get(|| async { axum::Json(serde_json::json!({"ok": true})) }),
            )
            .route(
                "/stream",
                get(|| async {
                    let stream = futures_util::stream::iter([Ok::<_, std::convert::Infallible>(
                        "data: ".to_owned() + &"x".repeat(4000) + "\n\n",
                    )]);
                    Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap_or_default()
                }),
            )
            .layer(axum::middleware::from_fn(json))
    }

    async fn fetch(
        path: &str,
        encoding: Option<&str>,
    ) -> Result<(Option<String>, Vec<u8>), Box<dyn std::error::Error>> {
        let mut request = Request::builder().uri(path);
        if let Some(encoding) = encoding {
            request = request.header(header::ACCEPT_ENCODING, encoding);
        }
        let response = app().call(request.body(Body::empty())?).await?;
        let encoded = response
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        Ok((encoded, body.to_vec()))
    }

    #[tokio::test]
    async fn json_answers_are_compressed_for_clients_that_accept_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (plain_encoding, plain) = fetch("/large", None).await?;
        assert_eq!(plain_encoding, None);
        let (encoding, zipped) = fetch("/large", Some("gzip, deflate, br")).await?;
        assert_eq!(encoding.as_deref(), Some("gzip"));
        assert!(
            zipped.len() * 10 < plain.len(),
            "{} of {}",
            zipped.len(),
            plain.len()
        );
        let mut unzipped = Vec::new();
        flate2::read::GzDecoder::new(zipped.as_slice()).read_to_end(&mut unzipped)?;
        assert_eq!(unzipped, plain);
        // Small answers and event streams pass as they are.
        assert_eq!(fetch("/small", Some("gzip")).await?.0, None);
        assert_eq!(fetch("/stream", Some("gzip")).await?.0, None);
        Ok(())
    }
}
