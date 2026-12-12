//! Voice notes: the composer's **Record audio** records the microphone with
//! MediaRecorder and attaches the audio as a file.

use super::composer_files::{self, Picks};
use super::*;
use leptos::leptos_dom::helpers::{set_timeout_with_handle, TimeoutHandle};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobEvent, File, FilePropertyBag, MediaRecorder, MediaRecorderOptions, MediaStream,
    MediaStreamConstraints, MediaStreamTrack, RecordingState,
};

/// Recording formats in order of preference: Opus where the browser
/// records it, else AAC (Safari).
const TYPES: [&str; 3] = [
    "audio/webm;codecs=opus",
    "audio/ogg;codecs=opus",
    "audio/mp4",
];
const BITS_PER_SECOND: u32 = 64_000;
/// MediaRecorder hands over audio once a second.
const SLICE_MS: i32 = 1000;
const MAX_BYTES: f64 = 10.0 * 1024.0 * 1024.0;
// ponytail: five-minute capture; longer sessions need streamed durable storage.
const MAX_DURATION: Duration = Duration::from_secs(5 * 60);

/// The first recording format the browser supports.
fn choose(supported: impl Fn(&str) -> bool) -> Option<&'static str> {
    TYPES.into_iter().find(|type_| supported(type_))
}

/// The file extension for a recorded MIME type.
fn extension(type_: &str) -> &'static str {
    if type_.contains("webm") {
        "webm"
    } else if type_.contains("ogg") {
        "ogg"
    } else {
        "m4a"
    }
}

/// `Voice note M:SS.ext`, from the recording's length in milliseconds.
/// A clock set back during the recording names it 0:00.
fn file_name(elapsed: f64, extension: &str) -> String {
    let seconds = elapsed.max(0.0) as u64 / 1000;
    format!(
        "Voice note {}:{:02}.{extension}",
        seconds / 60,
        seconds % 60
    )
}

/// Recording state, as the control shows it.
type OnState = Box<dyn Fn(&'static str)>;

type Handlers = (
    MediaRecorder,
    Closure<dyn Fn(BlobEvent)>,
    Closure<dyn Fn()>,
    Closure<dyn Fn()>,
);

/// One recording, from the microphone request to the finished file.
struct Session {
    on_state: OnState,
    on_file: Box<dyn Fn(File)>,
    on_error: Box<dyn Fn(String)>,
    started: Cell<f64>,
    cancelled: Cell<bool>,
    stream: RefCell<Option<MediaStream>>,
    recorder: RefCell<Option<Handlers>>,
    timer: Cell<Option<TimeoutHandle>>,
    size: Cell<f64>,
    chunks: RefCell<Vec<Blob>>,
}

impl Session {
    fn recorder(&self) -> Option<MediaRecorder> {
        self.recorder
            .borrow()
            .as_ref()
            .map(|(recorder, ..)| recorder.clone())
    }

    fn recording(&self) -> Option<MediaRecorder> {
        self.recorder()
            .filter(|recorder| recorder.state() == RecordingState::Recording)
    }

    /// Ends the five-minute limit and turns the microphone off.
    fn release(&self) {
        if let Some(timer) = self.timer.take() {
            timer.clear();
        }
        if let Some(stream) = self.stream.borrow_mut().take() {
            for track in stream.get_tracks().iter() {
                track.unchecked_into::<MediaStreamTrack>().stop();
            }
        }
    }

    fn discard(&self) {
        self.cancelled.set(true);
        self.release();
        if let Some(recorder) = self.recording() {
            // The tracks may already have stopped it.
            let _ = recorder.stop();
        }
        self.chunks.borrow_mut().clear();
    }

    fn cancel(&self) {
        self.discard();
        (self.on_state)("idle");
    }

    fn fail(&self, message: &str) {
        if self.cancelled.get() {
            return;
        }
        self.cancel();
        (self.on_error)(message.into());
    }

    fn stop(&self) {
        if self.cancelled.get() {
            return;
        }
        let Some(recorder) = self.recording() else {
            return;
        };
        (self.on_state)("stopping");
        if recorder.stop().is_err() {
            self.fail("Recording could not be completed. Try recording again.");
        }
        self.release();
    }

    /// Asks for the microphone and starts recording.
    async fn begin(self: &Rc<Self>) -> Result<(), JsValue> {
        let window = window();
        let devices = window.navigator().media_devices()?;
        let can_capture = js_sys::Reflect::get(&devices, &"getUserMedia".into())
            .is_ok_and(|function| function.is_function());
        let has_recorder = js_sys::Reflect::get(&window, &"MediaRecorder".into())
            .is_ok_and(|constructor| !constructor.is_undefined());
        if !window.is_secure_context() || devices.is_undefined() || !can_capture || !has_recorder {
            return Err("Unavailable".into());
        }
        let mime = choose(MediaRecorder::is_type_supported).ok_or("Unsupported")?;
        let constraints = MediaStreamConstraints::new();
        constraints.set_audio(&JsValue::TRUE);
        constraints.set_video(&JsValue::FALSE);
        let stream: MediaStream =
            JsFuture::from(devices.get_user_media_with_constraints(&constraints)?)
                .await?
                .unchecked_into();
        // MediaStream.clone() creates new tracks. Retain the exact handle
        // returned by getUserMedia so Stop releases the original microphone.
        *self.stream.borrow_mut() = Some(Clone::clone(&stream));
        if self.cancelled.get() {
            self.release();
            return Ok(());
        }
        let options = MediaRecorderOptions::new();
        options.set_mime_type(mime);
        options.set_audio_bits_per_second(BITS_PER_SECOND);
        let recorder =
            MediaRecorder::new_with_media_stream_and_media_recorder_options(&stream, &options)?;
        let session = Rc::downgrade(self);
        let data = Closure::<dyn Fn(BlobEvent)>::new(move |event: BlobEvent| {
            if let Some(session) = session.upgrade() {
                session.data(event.data());
            }
        });
        let session = Rc::downgrade(self);
        let error = Closure::<dyn Fn()>::new(move || {
            if let Some(session) = session.upgrade() {
                session.fail("Microphone or recorder disconnected. Record again.");
            }
        });
        let session = Rc::downgrade(self);
        let stopped = Closure::<dyn Fn()>::new(move || {
            if let Some(session) = session.upgrade() {
                session.finish(mime);
            }
        });
        recorder.set_ondataavailable(Some(data.as_ref().unchecked_ref()));
        recorder.set_onerror(Some(error.as_ref().unchecked_ref()));
        recorder.set_onstop(Some(stopped.as_ref().unchecked_ref()));
        *self.recorder.borrow_mut() = Some((recorder.clone(), data, error, stopped));
        recorder.start_with_time_slice(SLICE_MS)?;
        self.started.set(js_sys::Date::now());
        (self.on_state)("recording");
        let session = Rc::downgrade(self);
        self.timer.set(
            set_timeout_with_handle(
                move || {
                    if let Some(session) = session.upgrade() {
                        session.stop();
                    }
                },
                MAX_DURATION,
            )
            .ok(),
        );
        Ok(())
    }

    fn data(&self, blob: Option<Blob>) {
        if self.cancelled.get() {
            return;
        }
        let size = blob.as_ref().map_or(0.0, Blob::size);
        self.size.set(self.size.get() + size);
        if self.size.get() > MAX_BYTES {
            self.fail("Recording exceeds 10 MiB. Record again for a shorter duration.");
            return;
        }
        if let Some(blob) = blob.filter(|_| size > 0.0) {
            self.chunks.borrow_mut().push(blob);
        }
    }

    fn finish(&self, mime: &str) {
        self.release();
        if self.cancelled.get() {
            return;
        }
        self.cancelled.set(true);
        (self.on_state)("idle");
        if self.size.get() == 0.0 {
            (self.on_error)("Recording is empty. Check the microphone and try again.".into());
            return;
        }
        let recorded = self.recorder().map(|recorder| recorder.mime_type());
        let type_ = recorded
            .filter(|type_| !type_.is_empty())
            .unwrap_or_else(|| mime.into());
        let name = file_name(js_sys::Date::now() - self.started.get(), extension(&type_));
        let parts: js_sys::Array = self.chunks.take().into_iter().collect();
        let options = FilePropertyBag::new();
        options.set_type(&type_);
        if let Ok(file) = File::new_with_blob_sequence_and_options(&parts, &name, &options) {
            (self.on_file)(file);
        }
    }
}

impl Drop for Session {
    // A recorder that outlives its session must not call dropped closures.
    fn drop(&mut self) {
        self.release();
        if let Some((recorder, ..)) = self.recorder.get_mut() {
            recorder.set_ondataavailable(None);
            recorder.set_onerror(None);
            recorder.set_onstop(None);
        }
    }
}

/// Starts a recording; the control stops or cancels it through the session.
fn start(
    on_state: OnState,
    on_file: Box<dyn Fn(File)>,
    on_error: Box<dyn Fn(String)>,
) -> Rc<Session> {
    let session = Rc::new(Session {
        on_state,
        on_file,
        on_error,
        started: Cell::new(0.0),
        cancelled: Cell::new(false),
        stream: RefCell::new(None),
        recorder: RefCell::new(None),
        timer: Cell::new(None),
        size: Cell::new(0.0),
        chunks: RefCell::new(Vec::new()),
    });
    (session.on_state)("requesting");
    let starting = session.clone();
    leptos::task::spawn_local(async move {
        if starting.begin().await.is_err() {
            starting.fail("Microphone unavailable or permission denied. Use HTTPS/localhost and check browser microphone permissions.");
        }
    });
    session
}

pub(super) fn recording_control(
    chat: Chat,
    recording: RwSignal<&'static str>,
    uploading: RwSignal<bool>,
    file_names: Picks,
    config: RwSignal<voice::Config>,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let session = StoredValue::new_local(None::<Rc<Session>>);
    let transcription = StoredValue::new_local(None::<web_sys::AbortController>);
    let generation = StoredValue::new(0u64);
    let started = RwSignal::new(0.0f64);
    let elapsed = RwSignal::new(0u64);
    let stop = move || {
        if let Some(session) = session.try_with_value(Clone::clone).flatten() {
            session.stop();
        }
    };
    let discard = move || {
        generation.try_update_value(|value| *value += 1);
        if let Some(abort) = transcription.try_with_value(Clone::clone).flatten() {
            abort.abort();
        }
        if let Some(session) = session.try_with_value(Clone::clone).flatten() {
            session.discard();
        }
    };
    let cancel = move || {
        discard();
        recording.try_set("idle");
    };
    let unload = window_event_listener(leptos::ev::pagehide, move |_| cancel());
    on_cleanup(move || {
        unload.remove();
        // The composer is leaving the page. Updating its signals here would
        // schedule renders after the rest of the chat has been disposed.
        discard();
    });
    Effect::new(move |_| {
        if recording.get() != "recording" {
            return;
        }
        let timer = set_interval_with_handle(
            move || {
                elapsed.set(
                    ((js_sys::Date::now() - started.get_untracked()) / 1000.0).max(0.0) as u64,
                );
            },
            Duration::from_millis(250),
        )
        .ok();
        on_cleanup(move || {
            if let Some(timer) = timer {
                timer.clear();
            }
        });
    });
    Effect::new(move |_| {
        let _ = config.get().version;
        if recording.get_untracked() != "idle" {
            cancel();
        }
    });
    let begin = move |dictate: bool| {
        if recording.get_untracked() != "idle" || chat.locked() || uploading.get_untracked() {
            return;
        }
        let settings = config.get_untracked();
        if dictate && !settings.ready {
            return;
        }
        generation.update_value(|value| *value += 1);
        let revision = generation.get_value();
        elapsed.set(0);
        let on_state = Box::new(move |state: &'static str| {
            if state == "recording" {
                started.try_set(js_sys::Date::now());
            }
            recording.try_set(state);
        });
        let on_file = Box::new(move |file: File| {
            if chat.files.is_disposed() {
                return;
            }
            if !dictate {
                composer_files::upload_files(chat, vec![file.clone()], uploading, file_names);
            }
            if !(settings.ready && (dictate || settings.auto_transcribe)) {
                return;
            }
            let Ok(abort) = web_sys::AbortController::new() else {
                chat.error.set("Transcription could not be started.".into());
                return;
            };
            transcription.set_value(Some(abort.clone()));
            recording.set("transcribing");
            let version = settings.version.clone();
            leptos::task::spawn_local(async move {
                let result = voice::transcribe(file, &version, &abort).await;
                if recording.is_disposed() || generation.get_value() != revision {
                    return;
                }
                recording.set("idle");
                transcription.set_value(None);
                match result {
                    Ok(text) => voice::append(chat, &text),
                    Err(error) => {
                        chat.error.set(error);
                    }
                }
            });
        });
        let on_error = Box::new(move |error: String| {
            chat.error.try_set(error);
        });
        session.set_value(Some(start(on_state, on_file, on_error)));
    };
    view! {
        <span class="voice-input">
            <button type="button" class="k-icon-btn" aria-label="Record audio" title="Record audio"
                hidden=move || recording.get() != "idle" || chat.locked() || uploading.get() || chat.files.with(|files| files.len() >= MAX_FILES)
                on:click=move |_| begin(false)><span class="appearance-icon" inner_html=icons.mic></span></button>
            <button type="button" class="voice-input__action" aria-label="Dictate message" title="Dictate into your draft"
                hidden=move || !config.get().ready || recording.get() != "idle"
                disabled=move || chat.locked() || uploading.get()
                on:click=move |_| begin(true)>"Dictate"</button>
            <span class="voice-input__pill" role="group" aria-label="Audio recording" hidden=move || recording.get() == "idle" || recording.get().starts_with("live-")>
                <span class="voice-input__dot" aria-hidden="true" hidden=move || recording.get() != "recording"></span>
                <span class="voice-input__timer" role="timer" aria-label="Recording duration">
                    {move || match recording.get() {
                        "recording" => { let seconds = elapsed.get(); format!("{}:{:02}", seconds / 60, seconds % 60) }
                        "requesting" => "Connecting…".into(),
                        "transcribing" => "Transcribing…".into(),
                        _ => "Finishing…".into(),
                    }}
                </span>
                <button type="button" class="k-icon-btn" aria-label="Stop recording" hidden=move || recording.get() != "recording"
                    on:click=move |_| stop()><span class="appearance-icon" inner_html=icons.stop></span></button>
                <button type="button" class="k-icon-btn" aria-label="Cancel recording" on:click=move |_| cancel()>
                    <span class="appearance-icon" inner_html=icons.close></span>
                </button>
            </span>
        </span>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Result = std::result::Result<(), String>;

    fn check<T: PartialEq + std::fmt::Debug>(got: T, want: T) -> Result {
        if got == want {
            Ok(())
        } else {
            Err(format!("got {got:?}, want {want:?}"))
        }
    }

    #[test]
    fn records_the_first_supported_format() -> Result {
        check(choose(|_| true), Some("audio/webm;codecs=opus"))?;
        check(
            choose(|type_| type_ != "audio/webm;codecs=opus"),
            Some("audio/ogg;codecs=opus"),
        )?;
        check(choose(|type_| type_ == "audio/mp4"), Some("audio/mp4"))?;
        check(choose(|_| false), None)
    }

    #[test]
    fn extension_follows_the_recorded_type() -> Result {
        check(extension("audio/webm;codecs=opus"), "webm")?;
        check(extension("audio/webm"), "webm")?;
        check(extension("audio/ogg;codecs=opus"), "ogg")?;
        check(extension("audio/mp4"), "m4a")?;
        check(extension("audio/mp4;codecs=mp4a.40.2"), "m4a")
    }

    // Expected names match the template literal
    // `Voice note ${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}.${ext}`.
    #[test]
    fn file_name_shows_minutes_and_padded_seconds() -> Result {
        check(file_name(0.0, "webm"), "Voice note 0:00.webm".into())?;
        check(file_name(4_999.0, "webm"), "Voice note 0:04.webm".into())?;
        check(file_name(59_999.0, "ogg"), "Voice note 0:59.ogg".into())?;
        check(file_name(60_000.0, "m4a"), "Voice note 1:00.m4a".into())?;
        check(file_name(300_250.0, "webm"), "Voice note 5:00.webm".into())?;
        check(file_name(671_000.5, "webm"), "Voice note 11:11.webm".into())?;
        check(file_name(-5.0, "webm"), "Voice note 0:00.webm".into())
    }
}
