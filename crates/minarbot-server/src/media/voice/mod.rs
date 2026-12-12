//! Owner-controlled voice input. Audio sent for dictation is transient. Only
//! the draft the owner sends enters the conversation.
mod local;
mod remote;
mod settings;

use super::{closed, error, string, AppState, Failure, Request, Response, Result};
use crate::{data, files, json_response, text_header};
use axum::{http::Method, routing::any, Router};
use serde_json::{json, Value};
use std::path::Path;
use tokio::sync::Semaphore;

const PATHS: [&str; 5] = [
    "/api/voice",
    "/api/voice/download",
    "/api/voice/models",
    "/api/voice/transcribe",
    "/api/voice/session",
];
static REQUESTS: Semaphore = Semaphore::const_new(3);

pub(crate) fn routes() -> Router<AppState> {
    PATHS.into_iter().fold(Router::new(), |router, path| {
        router.route(path, any(crate::dispatch))
    })
}

pub(crate) fn handles(path: &str) -> bool {
    PATHS.contains(&path)
}

fn root(state: &AppState) -> Result<&Path> {
    state.config.database.parent().ok_or_else(Failure::storage)
}

pub(crate) async fn handle(state: &AppState, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    if request.headers().contains_key("authorization") {
        return Err(error(403, "Voice requires the owner in Minarbot."));
    }
    files::origin(state, &request)?;
    if request.uri().query().is_some() {
        return Err(error(400, "Voice requests do not accept query parameters."));
    }
    if request.method() == Method::GET && path == "/api/voice" {
        return Ok(json_response(200, settings::status(state).await?));
    }
    if request.method() != Method::POST {
        return Err(error(405, "Use POST for this voice request."));
    }
    if path == "/api/voice/transcribe" {
        return transcribe(state, request).await;
    }
    files::mutation(state, &request)?;
    let body = files::body(
        request,
        if path == "/api/voice/session" {
            96 * 1024
        } else {
            8192
        },
    )
    .await?;
    let result = match path.as_str() {
        "/api/voice" => {
            settings::save(state, &body).await?;
            settings::status(state).await?
        }
        "/api/voice/download" if closed(&body, &["model"]) => {
            local::download(root(state)?, string(&body, "model")).await?;
            settings::status(state).await?
        }
        "/api/voice/models" => {
            let _permit = reserve()?;
            remote::models(state, &body).await?
        }
        "/api/voice/session" => {
            let _permit = reserve()?;
            remote::session(state, &body).await?
        }
        _ => return Err(error(400, "Invalid voice request.")),
    };
    Ok(json_response(200, result))
}

fn reserve() -> Result<tokio::sync::SemaphorePermit<'static>> {
    REQUESTS
        .try_acquire()
        .map_err(|_| error(503, "Voice is busy. Try again in a moment."))
}

async fn transcribe(state: &AppState, request: Request) -> Result<Response> {
    const MAX_AUDIO: usize = 16_000 * 2 * 300;
    if !data::origin(state, request.headers())
        || text_header(request.headers(), "content-type") != Some("audio/wav")
    {
        return Err(error(403, "Start dictation in Minarbot."));
    }
    let _permit = reserve()?;
    let version = text_header(request.headers(), "x-voice-version")
        .unwrap_or_default()
        .to_owned();
    let audio = axum::body::to_bytes(request.into_body(), MAX_AUDIO + 44)
        .await
        .map_err(|_| error(413, "Record up to five minutes at a time."))?;
    // Only accept the canonical PCM format produced by the recorder.
    if audio.len() < 46
        || !audio.len().is_multiple_of(2)
        || &audio[..4] != b"RIFF"
        || audio[4..8] != ((audio.len() - 8) as u32).to_le_bytes()
        || &audio[8..40]
            != b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data"
        || audio[40..44] != ((audio.len() - 44) as u32).to_le_bytes()
    {
        return Err(error(400, "Use a mono 16 kHz PCM recording."));
    }
    let current = settings::load(state)?;
    current.check_version(&version)?;
    let options = &current.options;
    let text = match options.provider.as_str() {
        "local" => {
            local::transcribe(root(state)?, &options.model, &options.language, &audio).await?
        }
        "custom" | "openai" => remote::transcribe(state, &current, &audio).await?,
        _ => return Err(error(409, "Choose a dictation provider in Voice settings.")),
    };
    Ok(json_response(200, json!({"text":text})))
}
