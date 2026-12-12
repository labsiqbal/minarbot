use super::*;
use crate::data::{one, provider_store, transaction};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

const KEY_ID: &str = "minarbot-voice-openai";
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
    pub auto_transcribe: bool,
    pub realtime: bool,
    pub voice: String,
    #[serde(default = "default_live_model")]
    pub live_model: String,
    #[serde(default)]
    destination: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            provider: "off".into(),
            model: String::new(),
            language: "auto".into(),
            auto_transcribe: false,
            realtime: false,
            voice: VOICES[0].into(),
            live_model: default_live_model(),
            destination: String::new(),
        }
    }
}

pub(super) struct Current {
    pub options: Options,
    version: String,
    encrypted_key: Option<String>,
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
                || self.options.destination
                    != super::super::transcription::destination(state)?["id"])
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
}

fn read(state: &AppState, db: &Connection) -> Result<Current> {
    let row = one(
        db,
        "SELECT settings,revision,api_key FROM voice_settings WHERE id=1",
        [],
    )?
    .unwrap_or_default();
    let options = row["settings"]
        .as_str()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| Failure::storage())?
        .unwrap_or_default();
    // Bind an in-progress recording to the exact destination the user saw.
    let custom = super::super::transcription::destination(state)?;
    let version = data::digest_bytes(
        json!([row["revision"], custom["id"]])
            .to_string()
            .as_bytes(),
    );
    Ok(Current {
        options,
        version,
        encrypted_key: row["api_key"].as_str().map(str::to_owned),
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
    let custom = super::super::transcription::destination(state)?;
    let has_key = current.openai_key(state).is_ok();
    let ready = match options.provider.as_str() {
        "local" => installed(&models, &options.model),
        "custom" => current.check_destination(state).is_ok(),
        "openai" => has_key,
        _ => false,
    };
    Ok(json!({
        "provider": options.provider, "model":options.model, "language": options.language,
        "autoTranscribe": options.auto_transcribe, "ready":ready,
        "realtime":options.realtime && has_key, "voice": options.voice,
        "version":current.version, "hasKey":has_key,
        "customAvailable": !custom.is_null(), "customModel": string(&custom,"model"),
        "customOrigin": string(&custom,"origin"), "localModels":models,
        "voices":VOICES, "liveModel":options.live_model, "liveModels":LIVE_MODELS
    }))
}

pub(super) fn supplied_key(body: &Value) -> Result<Option<&str>> {
    match body.get("apiKey") {
        None => Ok(None),
        Some(Value::String(key))
            if key.len() <= 4096 && key.bytes().all(|byte| byte.is_ascii_graphic()) =>
        {
            Ok(Some(key))
        }
        _ => Err(error(400, "Enter an OpenAI API key without spaces.")),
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
            "autoTranscribe",
            "realtime",
            "voice",
            "liveModel",
            "version",
            "apiKey",
        ],
    ) {
        return Err(error(400, "Unknown voice setting."));
    }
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
        "off" => {
            options.auto_transcribe = false;
            options.model.clear();
        }
        "local" => {
            if !installed(&local::catalog(root(state)?).await, &options.model) {
                return Err(error(409, "Download the selected model first."));
            }
        }
        "custom" if valid_model(&options.model) => {
            options.destination = super::super::transcription::destination(state)?["id"]
                .as_str()
                .ok_or_else(|| error(409, "Configure the transcription service first."))?
                .to_owned();
        }
        "openai" if valid_model(&options.model) => {}
        _ => return Err(error(400, "Choose a dictation provider and model.")),
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    transaction(db, || {
        let current = read(state, db)?;
        current.check_version(string(body, "version"))?;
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
            "INSERT INTO voice_settings(id,revision,settings,api_key) VALUES(1,?,?,?)
             ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,settings=excluded.settings,api_key=excluded.api_key",
            rusqlite::params![uuid::Uuid::new_v4().to_string(),encoded,key],
        )?;
        Ok(())
    })
}
