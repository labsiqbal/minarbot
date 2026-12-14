use crate::data::error;
use crate::media::Result;
use crate::sync::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::Semaphore};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

#[cfg(test)]
mod tests;

const MAX_SAMPLES: usize = 16_000 * 60 * 5;
const MAX_WAV_BYTES: usize = MAX_SAMPLES * 2 + 65_536;
const INFERENCE_LIMIT: Duration = Duration::from_secs(300);
static INFERENCE: Semaphore = Semaphore::const_new(1);
static DOWNLOAD: Semaphore = Semaphore::const_new(1);
static VERIFICATION: Semaphore = Semaphore::const_new(1);
const MODEL_REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";
static VERIFIED: OnceLock<Mutex<VecDeque<VerifiedFile>>> = OnceLock::new();

#[derive(PartialEq, Eq)]
struct Fingerprint {
    length: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Fingerprint {
    fn read(path: &Path) -> Option<Self> {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

struct VerifiedFile {
    path: PathBuf,
    fingerprint: Fingerprint,
    sha256: &'static str,
}

struct Model {
    id: &'static str,
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

const MODELS: [Model; 3] = [
    Model {
        id: "tiny",
        name: "Whisper Tiny",
        bytes: 77_691_713,
        sha256: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
    },
    Model {
        id: "base",
        name: "Whisper Base",
        bytes: 147_951_465,
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
    },
    Model {
        id: "small",
        name: "Whisper Small",
        bytes: 487_601_967,
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    },
];

fn model(id: &str) -> Result<&'static Model> {
    MODELS
        .iter()
        .find(|model| model.id == id)
        .ok_or_else(|| error(400, "Choose Tiny, Base or Small for offline dictation."))
}

fn directory(root: &Path) -> PathBuf {
    root.join("models").join("whisper")
}

fn path(root: &Path, model: &Model) -> PathBuf {
    directory(root).join(format!("ggml-{}.bin", model.id))
}

fn verified(path: &Path, model: &Model) -> bool {
    let check = || -> std::io::Result<bool> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.len() != model.bytes {
            return Ok(false);
        }
        let mut reader = std::fs::File::open(path)?.take(model.bytes + 1);
        let mut hash = Sha256::new();
        let mut buffer = [0; 65_536];
        let mut length = 0;
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            length += count as u64;
            hash.update(&buffer[..count]);
        }
        Ok(length == model.bytes && format!("{:x}", hash.finalize()) == model.sha256)
    };
    check().unwrap_or(false)
}

fn installed(path: &Path, model: &Model) -> bool {
    let Some(fingerprint) = Fingerprint::read(path).filter(|value| value.length == model.bytes)
    else {
        return false;
    };
    let cache = VERIFIED.get_or_init(Mutex::default);
    if cache.lock().iter().any(|entry| {
        entry.path == path && entry.fingerprint == fingerprint && entry.sha256 == model.sha256
    }) {
        return true;
    }
    if !verified(path, model) || Fingerprint::read(path).as_ref() != Some(&fingerprint) {
        return false;
    }
    {
        let mut entries = cache.lock();
        entries.retain(|entry| entry.path != path);
        if entries.len() >= 32 {
            entries.pop_front();
        }
        entries.push_back(VerifiedFile {
            path: path.to_owned(),
            fingerprint,
            sha256: model.sha256,
        });
    }
    true
}

pub(super) async fn catalog(root: &Path) -> Value {
    let root = root.to_owned();
    // Bound full-file verification even when several settings screens open at once.
    let Ok(permit) = VERIFICATION.acquire().await else {
        return catalog_rows([false; 3]);
    };
    let installed = crate::supervisor::spawn_blocking("local voice model", move || {
        let _permit = permit;
        std::array::from_fn(|i| installed(&path(&root, &MODELS[i]), &MODELS[i]))
    })
    .await
    .unwrap_or([false; 3]);
    catalog_rows(installed)
}

fn catalog_rows(installed: [bool; 3]) -> Value {
    Value::Array(
        MODELS
            .iter()
            .zip(installed)
            .map(|(model, installed)| {
                json!({"id": model.id, "name": model.name, "bytes": model.bytes, "installed": installed})
            })
            .collect(),
    )
}

pub(super) async fn download(root: &Path, id: &str) -> Result<()> {
    let model = model(id)?;
    let _permit = DOWNLOAD
        .try_acquire()
        .map_err(|_| error(409, "An offline dictation model is already downloading."))?;
    let root_owned = root.to_owned();
    let already_installed = crate::supervisor::spawn_blocking("local voice model", move || {
        verified(&path(&root_owned, model), model)
    })
    .await
    .map_err(|_| error(500, "Minarbot could not check the dictation model."))?;
    if already_installed {
        return Ok(());
    }
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(900))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|_| error(500, "Minarbot could not start the model download."))?;
    let response = client
        .get(format!(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/{MODEL_REVISION}/ggml-{}.bin",
            model.id
        ))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| error(502, "The dictation model download failed. Try again."))?;
    install(response, &path(root, model), model).await
}

async fn install(mut response: reqwest::Response, path: &Path, model: &Model) -> Result<()> {
    let invalid = || {
        error(
            502,
            "The dictation model failed verification. Download it again.",
        )
    };
    if response
        .content_length()
        .is_some_and(|length| length != model.bytes)
    {
        return Err(invalid());
    }
    let parent = path
        .parent()
        .ok_or_else(|| error(500, "The dictation model folder is unavailable."))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|_| error(500, "Minarbot could not create the dictation model folder."))?;
    let temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| error(500, "Minarbot could not save the dictation model."))?;
    let (file, temporary) = temporary.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut hash = Sha256::new();
    let mut length = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
        length += chunk.len() as u64;
        if length > model.bytes {
            return Err(invalid());
        }
        hash.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|_| error(500, "Minarbot could not save the dictation model."))?;
    }
    if length != model.bytes || format!("{:x}", hash.finalize()) != model.sha256 {
        return Err(invalid());
    }
    file.sync_all()
        .await
        .map_err(|_| error(500, "Minarbot could not save the dictation model."))?;
    drop(file);
    temporary
        .persist(path)
        .map_err(|_| error(500, "Minarbot could not install the dictation model."))?;
    Ok(())
}

fn samples(wav: &[u8]) -> Result<Vec<f32>> {
    let invalid = || error(400, "Record dictation as 16 kHz mono PCM WAV audio.");
    if wav.len() > MAX_WAV_BYTES {
        return Err(error(
            413,
            "Dictation recordings can be up to five minutes.",
        ));
    }
    let reader = hound::WavReader::new(Cursor::new(wav)).map_err(|_| invalid())?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.sample_rate != 16_000
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(invalid());
    }
    if reader.len() as usize > MAX_SAMPLES {
        return Err(error(
            413,
            "Dictation recordings can be up to five minutes.",
        ));
    }
    let samples = reader
        .into_samples::<i16>()
        .map(|sample| {
            sample
                .map(|sample| f32::from(sample) / 32_768.0)
                .map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>>>()?;
    if samples.is_empty() {
        return Err(error(400, "Record some speech before transcribing."));
    }
    Ok(samples)
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) async fn transcribe(
    root: &Path,
    id: &str,
    language: &str,
    wav: &[u8],
) -> Result<String> {
    let model = model(id)?;
    if !matches!(language, "auto" | "id" | "en") {
        return Err(error(
            400,
            "Choose automatic, Indonesian or English dictation.",
        ));
    }
    if wav.len() > MAX_WAV_BYTES {
        return Err(error(
            413,
            "Dictation recordings can be up to five minutes.",
        ));
    }
    let permit = INFERENCE.try_acquire().map_err(|_| {
        error(
            429,
            "Offline dictation is busy. Try again when it finishes.",
        )
    })?;
    let model_path = path(root, model);
    let language = language.to_owned();
    let wav = wav.to_vec();
    let cancelled = Arc::new(AtomicBool::new(false));
    let _cancel = CancelOnDrop(cancelled.clone());
    crate::supervisor::spawn_blocking("local voice model", move || {
        let _permit = permit;
        let samples = samples(&wav)?;
        if !verified(&model_path, model) {
            return Err(error(
                409,
                "Download this dictation model before using it offline.",
            ));
        }
        infer(&model_path, &language, &samples, &cancelled)
    })
    .await
    .map_err(|_| error(500, "Offline dictation could not finish. Try again."))?
}

// Whisper encodes one frame per 20 ms (320 samples at 16 kHz). Keep two
// seconds of trailing context for short utterances instead of encoding a
// full 30 seconds of mostly silence. Never crop a frame of recorded speech.
fn encoder_frames(samples: usize) -> i32 {
    let frames = samples.div_ceil(320) + 100;
    (frames.div_ceil(64) * 64).clamp(320, 1500) as i32
}

fn infer(path: &Path, language: &str, samples: &[f32], cancelled: &AtomicBool) -> Result<String> {
    let failed = || error(500, "Offline dictation could not finish. Try again.");
    let deadline = Instant::now() + INFERENCE_LIMIT;
    let check = || {
        if cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline {
            Err(error(
                408,
                "Offline dictation took too long. Try a shorter recording.",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    // Dictation stays out of server logs, including native debug token output.
    whisper_rs::install_logging_hooks();
    let context = WhisperContext::new_with_params(path, WhisperContextParameters::default())
        .map_err(|_| failed())?;
    let mut state = context.create_state().map_err(|_| failed())?;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get().clamp(1, 4) as i32)
        .unwrap_or(1);
    let mut text = String::new();
    // Thirty-second windows let abandoned dictation release its worker promptly.
    for chunk in samples.chunks(16_000 * 30) {
        check()?;
        if chunk.iter().all(|sample| sample.abs() < 0.0001) {
            continue;
        }
        let mut padded = Vec::new();
        let chunk = if chunk.len() < 16_000 {
            padded.extend_from_slice(chunk);
            padded.resize(16_000, 0.0);
            padded.as_slice()
        } else {
            chunk
        };
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(threads);
        params.set_audio_ctx(encoder_frames(chunk.len()));
        params.set_language(if language == "auto" {
            None
        } else {
            Some(language)
        });
        params.set_translate(false);
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        state.full(params, chunk).map_err(|_| failed())?;
        for segment in state.as_iter() {
            text.push(' ');
            text.push_str(segment.to_str().map_err(|_| failed())?);
        }
    }
    check()?;
    Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
}
