//! Dictation records microphone audio in memory and adds only text to the draft.

use super::*;
use leptos::leptos_dom::helpers::{set_timeout_with_handle, TimeoutHandle};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobEvent, MediaRecorder, MediaRecorderOptions, MediaStream, MediaStreamConstraints,
    MediaStreamTrack, RecordingState,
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

/// Recording state, as the control shows it.
type OnState = Box<dyn Fn(&'static str)>;

type Handlers = (
    MediaRecorder,
    Closure<dyn Fn(BlobEvent)>,
    Closure<dyn Fn()>,
    Closure<dyn Fn()>,
);

/// One recording, from the microphone request to the start of transcription.
struct Session {
    on_state: OnState,
    on_audio: Box<dyn Fn(Blob)>,
    on_error: Box<dyn Fn(String)>,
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
                session.finish();
            }
        });
        recorder.set_ondataavailable(Some(data.as_ref().unchecked_ref()));
        recorder.set_onerror(Some(error.as_ref().unchecked_ref()));
        recorder.set_onstop(Some(stopped.as_ref().unchecked_ref()));
        *self.recorder.borrow_mut() = Some((recorder.clone(), data, error, stopped));
        recorder.start_with_time_slice(SLICE_MS)?;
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

    fn finish(&self) {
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
        let parts: js_sys::Array = self.chunks.take().into_iter().collect();
        match Blob::new_with_blob_sequence(&parts) {
            Ok(audio) => (self.on_audio)(audio),
            Err(_) => (self.on_error)("Could not prepare the recording. Try again.".into()),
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
    on_audio: Box<dyn Fn(Blob)>,
    on_error: Box<dyn Fn(String)>,
) -> Rc<Session> {
    let session = Rc::new(Session {
        on_state,
        on_audio,
        on_error,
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
    config: RwSignal<voice::Config>,
    input: NodeRef<leptos::html::Textarea>,
) -> impl IntoView {
    let icons = use_context::<Icons>().unwrap_or_default();
    let setup = NodeRef::<leptos::html::Dialog>::new();
    let session = StoredValue::new_local(None::<Rc<Session>>);
    let transcription = StoredValue::new_local(None::<web_sys::AbortController>);
    let generation = StoredValue::new(0u64);
    let started = RwSignal::new(0.0f64);
    let elapsed = RwSignal::new(0u64);
    // A recording, live voice or transcription keeps a new build from
    // replacing the page until it ends.
    let hold = StoredValue::new_local(None::<crate::session::Hold>);
    Effect::new(move |_| {
        let busy = recording.get() != "idle";
        hold.update_value(|hold| {
            if busy != hold.is_some() {
                *hold = busy.then(crate::session::hold);
            }
        });
    });
    let stop = move || {
        if let Some(session) = session.try_with_value(Clone::clone).flatten() {
            session.stop();
            if let Some(editor) = input.get_untracked() {
                let _ = editor.focus();
            }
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
    let begin = move || {
        if recording.get_untracked() != "idle" || chat.locked() || uploading.get_untracked() {
            return;
        }
        let settings = config.get_untracked();
        if !settings.ready {
            controls::dialog_open(setup);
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
        let on_audio = Box::new(move |audio: Blob| {
            if recording.is_disposed() || generation.get_value() != revision {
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
                let result = voice::transcribe(audio, &version, &abort).await;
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
        session.set_value(Some(start(on_state, on_audio, on_error)));
    };
    view! {
        <span class="voice-input">
            <button type="button" class="k-icon-btn voice-action voice-action--dictate" aria-label="Dictate message"
                hidden=move || recording.get() != "idle"
                aria-haspopup=move || (!config.get().ready).then_some("dialog")
                disabled=move || chat.locked() || uploading.get()
                on:click=move |_| begin()>{voice::icon(icons.mic, "Dictate message")}</button>
            <dialog node_ref=setup class="k-dialog k-dialog--sm workspace-dialog" aria-label="Set up dictation">
                <div class="k-dialog__head"><h2 class="k-dialog__title">"Set up dictation"</h2></div>
                <div class="k-dialog__body">
                    <span>"Choose a transcription provider in Voice settings and save your changes."</span>
                    <span>"Dictation adds text to your draft. You can edit it before sending."</span>
                </div>
                <div class="k-dialog__foot">
                    <button type="button" class="k-btn k-btn--md k-btn--secondary" autofocus on:click=move |_| {
                        if let Some(dialog) = setup.get_untracked() { dialog.close(); }
                    }>"Cancel"</button>
                    <a class="k-btn k-btn--md k-btn--primary" href=crate::settings::section_url("/settings/voice", &crate::router::current())
                        on:click=move |_| { if let Some(dialog) = setup.get_untracked() { dialog.close(); } }>"Open Voice settings"</a>
                </div>
            </dialog>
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
                <button type="button" class="k-icon-btn voice-action voice-action--stop" aria-label="Stop recording" hidden=move || recording.get() != "recording"
                    on:click=move |_| stop()>{voice::icon(icons.stop, "Stop recording")}</button>
                <button type="button" class="k-icon-btn voice-action" aria-label="Cancel recording" on:click=move |_| cancel()>
                    {voice::icon(icons.close, "Cancel recording")}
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
}
