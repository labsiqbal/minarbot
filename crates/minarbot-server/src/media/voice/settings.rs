use super::*;
use crate::data::{one, provider_store, transaction};
use crate::media::{config, transcription};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

const KEY_ID: &str = "minarbot-voice-openai";
const CUSTOM_KEY_ID: &str = "minarbot-voice-custom";
pub(super) const LIVE_MODELS: &[&str] = &["gpt-live-1.1", "gpt-live-1"];

fn default_live_model() -> String {
    LIVE_MODELS[0].to_owned()
}
const VOICES: &[&str] = &[
    "marin", "cedar", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse",
];

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Options {
    pub provider: String,
    pub model: String,
    pub language: String,
    pub realtime: bool,
    pub voice: String,
    #[serde(default = "default_live_model")]
    pub live_model: String,
    /// The custom service the owner set here; one set on the server wins.
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    destination: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            provider: "off".into(),
            model: String::new(),
            language: "auto".into(),
            realtime: false,
            voice: VOICES[0].into(),
            live_model: default_live_model(),
            base_url: String::new(),
            destination: String::new(),
        }
    }
}

pub(super) struct Current {
    pub options: Options,
    version: String,
    encrypted_key: Option<String>,
    encrypted_custom_key: Option<String>,
}

/// The custom service dictation uses: the server's, else the one saved here.
fn service(state: &AppState, options: &Options, key: Option<String>) -> Option<config::Provider> {
    if let Some(provider) = &state.config.media.transcription_provider {
        return Some(provider.clone());
    }
    (!options.base_url.is_empty()).then(|| config::Provider {
        base_url: options.base_url.clone(),
        model: options.model.clone(),
        api_key: key,
    })
}

/// Names the custom destination `options` would send recordings to.
fn destination(state: &AppState, options: &Options) -> Result<Value> {
    if state.config.media.transcription_provider.is_some() {
        return transcription::destination(state);
    }
    match service(state, options, None) {
        Some(provider) if valid_model(&provider.model) => {
            transcription::describe(&provider).map_err(|_| Failure::storage())
        }
        _ => Ok(Value::Null),
    }
}

impl Current {
    pub fn check_version(&self, version: &str) -> Result<()> {
        if self.version != version {
            return Err(error(409, "Voice settings changed. Refresh and try again."));
        }
        Ok(())
    }

    pub fn check_destination(&self, state: &AppState) -> Result<()> {
        if self.options.provider == "custom"
            && (self.options.destination.is_empty()
                || self.options.destination != destination(state, &self.options)?["id"])
        {
            return Err(error(
                409,
                "The transcription service changed. Review Voice settings before recording.",
            ));
        }
        Ok(())
    }

    pub fn openai_key(&self, state: &AppState) -> Result<String> {
        self.encrypted_key
            .as_deref()
            .and_then(|value| provider_store::decrypt_secret(state, KEY_ID, value))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| error(409, "Add your OpenAI API key in Voice settings."))
    }

    pub fn custom_key(&self, state: &AppState) -> Option<String> {
        self.encrypted_custom_key
            .as_deref()
            .and_then(|value| provider_store::decrypt_secret(state, CUSTOM_KEY_ID, value))
            .filter(|value| !value.is_empty())
    }

    pub fn custom_service(&self, state: &AppState) -> Option<config::Provider> {
        service(state, &self.options, self.custom_key(state))
    }
}

fn read(state: &AppState, db: &Connection) -> Result<Current> {
    let row = one(
        db,
        "SELECT settings,revision,api_key,custom_key FROM voice_settings WHERE id=1",
        [],
    )?
    .unwrap_or_default();
    let options: Options = row["settings"]
        .as_str()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| Failure::storage())?
        .unwrap_or_default();
    // Bind an in-progress recording to the exact destination the user saw.
    let custom = destination(state, &options)?;
    let version = data::digest_bytes(
        json!([row["revision"], custom["id"]])
            .to_string()
            .as_bytes(),
    );
    Ok(Current {
        options,
        version,
        encrypted_key: row["api_key"].as_str().map(str::to_owned),
        encrypted_custom_key: row["custom_key"].as_str().map(str::to_owned),
    })
}

pub(super) fn load(state: &AppState) -> Result<Current> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    read(state, &guard.connection)
}

fn installed(models: &Value, id: &str) -> bool {
    models
        .as_array()
        .is_some_and(|rows| rows.iter().any(|m| m["id"] == id && m["installed"] == true))
}

pub(super) async fn status(state: &AppState) -> Result<Value> {
    let models = local::catalog(root(state)?).await;
    let current = load(state)?;
    let options = &current.options;
    let server = transcription::destination(state)?;
    let origin = config::service_url(&options.base_url, "")
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    let has_key = current.openai_key(state).is_ok();
    let ready = match options.provider.as_str() {
        "local" => installed(&models, &options.model),
        "custom" => current.check_destination(state).is_ok(),
        "openai" => has_key,
        _ => false,
    };
    Ok(json!({
        "provider": options.provider, "model":options.model, "language": options.language,
        "ready":ready,
        "realtime":options.realtime && has_key, "voice": options.voice,
        "version":current.version, "hasKey":has_key,
        "customAvailable": !server.is_null(),
        "customModel": if server.is_null() && options.provider == "custom" { options.model.as_str() } else { string(&server,"model") },
        "customOrigin": if server.is_null() { origin.as_str() } else { string(&server,"origin") },
        "customBaseUrl": options.base_url, "hasCustomKey": current.custom_key(state).is_some(),
        "localModels":models,
        "voices":VOICES, "liveModel":options.live_model, "liveModels":LIVE_MODELS
    }))
}

/// The OpenAI key in `body`; `Some("")` clears the saved one.
pub(super) fn supplied_key(body: &Value) -> Result<Option<&str>> {
    key(body, "apiKey", "Enter an OpenAI API key without spaces.")
}

/// The custom service key in `body`; `Some("")` clears the saved one.
pub(super) fn supplied_custom_key(body: &Value) -> Result<Option<&str>> {
    key(body, "customKey", "Enter an API key without spaces.")
}

fn key<'a>(body: &'a Value, field: &str, message: &str) -> Result<Option<&'a str>> {
    match body.get(field) {
        None => Ok(None),
        Some(Value::String(key))
            if key.len() <= 4096 && key.bytes().all(|byte| byte.is_ascii_graphic()) =>
        {
            Ok(Some(key))
        }
        _ => Err(error(400, message)),
    }
}

/// A saved key goes only to the service it was entered for: another
/// scheme, host or port needs the key entered again.
pub(super) fn same_origin(a: &str, b: &str) -> bool {
    match (config::service_url(a, ""), config::service_url(b, "")) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

/// The custom service base URL in `body`; `Some("")` clears the saved one.
pub(super) fn supplied_base_url(body: &Value) -> Result<Option<String>> {
    let invalid = || error(400, "Enter a base URL such as https://api.example.com/v1.");
    match body.get("baseUrl") {
        None => Ok(None),
        Some(Value::String(url)) if url.len() <= 2048 => {
            let url = url.trim();
            if !url.is_empty() && config::service_url(url, "").is_err() {
                return Err(invalid());
            }
            Ok(Some(url.to_owned()))
        }
        _ => Err(invalid()),
    }
}

pub(super) fn valid_model(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

pub(super) async fn save(state: &AppState, body: &Value) -> Result<()> {
    if !closed(
        body,
        &[
            "provider",
            "model",
            "language",
            "realtime",
            "voice",
            "liveModel",
            "version",
            "apiKey",
            "baseUrl",
            "customKey",
        ],
    ) {
        return Err(error(400, "Unknown voice setting."));
    }
    let base_url = supplied_base_url(body)?;
    let custom_key = supplied_custom_key(body)?;
    let mut options: Options =
        serde_json::from_value(body.clone()).map_err(|_| error(400, "Invalid voice settings."))?;
    if !matches!(options.language.as_str(), "auto" | "en" | "id")
        || !VOICES.contains(&options.voice.as_str())
        || !LIVE_MODELS.contains(&options.live_model.as_str())
    {
        return Err(error(
            400,
            "Choose a supported language, live model and voice.",
        ));
    }
    match options.provider.as_str() {
        "off" => options.model.clear(),
        "local" => {
            if !installed(&local::catalog(root(state)?).await, &options.model) {
                return Err(error(409, "Download the selected model first."));
            }
        }
        "custom" | "openai" if valid_model(&options.model) => {}
        _ => return Err(error(400, "Choose a dictation provider and model.")),
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    transaction(db, || {
        let current = read(state, db)?;
        current.check_version(string(body, "version"))?;
        options.base_url = base_url.unwrap_or_else(|| current.options.base_url.clone());
        let moved = !same_origin(&options.base_url, &current.options.base_url);
        if options.provider == "custom" {
            options.destination = destination(state, &options)?["id"]
                .as_str()
                .ok_or_else(|| error(400, "Enter the base URL of the transcription service."))?
                .to_owned();
        }
        let custom_key = match custom_key {
            Some("") => None,
            Some(key) => Some(provider_store::encrypt_secret(state, CUSTOM_KEY_ID, key)?),
            None if moved => None,
            None => current.encrypted_custom_key,
        };
        let key = match supplied_key(body)? {
            Some("") => None,
            Some(key) => Some(provider_store::encrypt_secret(state, KEY_ID, key)?),
            None => current.encrypted_key,
        };
        if (options.realtime || options.provider == "openai")
            && key
                .as_deref()
                .and_then(|key| provider_store::decrypt_secret(state, KEY_ID, key))
                .is_none()
        {
            return Err(error(
                400,
                "Add an OpenAI API key to use OpenAI voice features.",
            ));
        }
        let encoded = serde_json::to_string(&options).map_err(|_| Failure::storage())?;
        db.execute(
            "INSERT INTO voice_settings(id,revision,settings,api_key,custom_key) VALUES(1,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,settings=excluded.settings,api_key=excluded.api_key,custom_key=excluded.custom_key",
            rusqlite::params![uuid::Uuid::new_v4().to_string(),encoded,key,custom_key],
        )?;
        Ok(())
    })
}
