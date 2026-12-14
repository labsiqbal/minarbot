//! A spoken conversation hands real work to this chat's existing agent.

mod bridge;

use super::*;
use leptos::leptos_dom::helpers::{set_timeout_with_handle, TimeoutHandle};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    HtmlAudioElement, MediaStream, MediaStreamConstraints, MediaStreamTrack, RtcDataChannel,
    RtcDataChannelState, RtcIceGatheringState, RtcPeerConnection, RtcPeerConnectionState,
    RtcSdpType, RtcSessionDescriptionInit, RtcTrackEvent,
};

struct Handlers {
    _message: Closure<dyn Fn(MessageEvent)>,
    _track: Closure<dyn Fn(RtcTrackEvent)>,
    _connection: Closure<dyn Fn()>,
    _channel: Closure<dyn Fn()>,
}

// The open agent may be on a paired machine. Only its display identity travels
// with the call. Instructions and history remain in the normal chat turn.
#[derive(Serialize)]
struct VoiceIdentity {
    name: String,
    role: String,
}

struct Session {
    chat: Chat,
    identity: VoiceIdentity,
    state: RwSignal<&'static str>,
    caption: RwSignal<String>,
    playback: RwSignal<bool>,
    recovery: RwSignal<bool>,
    sequence: Cell<u64>,
    ready: Cell<bool>,
    closed: Cell<bool>,
    closing: Cell<bool>,
    peer: RtcPeerConnection,
    channel: RtcDataChannel,
    audio: HtmlAudioElement,
    stream: RefCell<Option<MediaStream>>,
    handlers: RefCell<Option<Handlers>>,
    timer: Cell<Option<TimeoutHandle>>,
    abort: web_sys::AbortController,
    bridge: RefCell<bridge::Bridge>,
}

impl Session {
    fn send(&self, mut value: Value) -> bool {
        self.sequence.set(self.sequence.get() + 1);
        value["event_id"] = json!(format!("minarbot_{}", self.sequence.get()));
        !self.closed.get()
            && self.channel.ready_state() == RtcDataChannelState::Open
            && self.channel.send_with_str(&value.to_string()).is_ok()
    }

    fn append(&self, kind: &str, delegation: Option<&str>, content: &str) {
        if self.ready.get()
            && !self.closing.get()
            && !self.send(json!({"type":kind,"delegation_id":delegation,"content":content}))
        {
            self.fail("Voice connection lost. Check the conversation for the agent's result.");
        }
    }

    fn disconnect(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.abort.abort();
        if let Some(timer) = self.timer.take() {
            timer.clear();
        }
        if let Some(stream) = self.stream.borrow_mut().take() {
            for track in stream.get_tracks().iter() {
                track.unchecked_into::<MediaStreamTrack>().stop();
            }
        }
        let _ = self.audio.pause();
        self.audio.set_src_object(None);
        self.peer.set_ontrack(None);
        self.peer.set_onconnectionstatechange(None);
        self.channel.set_onmessage(None);
        self.channel.set_onclose(None);
        self.channel.close();
        self.peer.close();
    }

    fn release(&self) {
        if self.closed.get() {
            return;
        }
        self.disconnect();
        self.state.try_set("idle");
        self.playback.try_set(false);
        self.caption.try_set(String::new());
    }

    fn fail(&self, message: &str) {
        self.chat.error.try_set(message.into());
        // Best effort close also covers a rejected application command.
        if self.ready.get() && !self.closing.get() {
            self.send(json!({"type":"session.close"}));
        }
        self.release();
    }

    fn stop(self: &Rc<Self>) {
        if self.closed.get() || self.closing.replace(true) {
            return;
        }
        // Stop sending microphone audio immediately while final usage drains.
        if let Some(stream) = self.stream.borrow().as_ref() {
            for track in stream.get_audio_tracks().iter() {
                track.unchecked_into::<MediaStreamTrack>().stop();
            }
        }
        let _ = self.audio.pause();
        if !self.ready.get() || !self.send(json!({"type":"session.close"})) {
            self.release();
            return;
        }
        self.state.try_set("live-stopping");
        if let Some(timer) = self.timer.take() {
            timer.clear();
        }
        let weak = Rc::downgrade(self);
        self.timer.set(set_timeout_with_handle(move || {
            if let Some(session) = weak.upgrade() {
                session.fail("Voice stopped before final usage was confirmed. Agent work remains in the conversation.");
            }
        }, Duration::from_secs(15)).ok());
    }

    fn event(self: &Rc<Self>, value: Value) {
        if self.closed.get() {
            return;
        }
        match value["type"].as_str().unwrap_or_default() {
            "session.started" => {
                if let Some(timer) = self.timer.take() { timer.clear(); }
                self.ready.set(true);
                self.state.try_set("live-active");
            }
            "session.closed" => self.release(),
            "error" => self.fail("OpenAI could not continue the voice conversation. Check voice settings and try again."),
            "session.input_transcript.delta" | "session.output_transcript.delta" => {
                if let Some(caption) = self.bridge.borrow_mut().transcript(&value, &self.identity.name) {
                    self.caption.try_set(caption);
                }
            }
            "session.delegation.created" if !self.closing.get() => {
                if value["delegation"]["target"] != "client" { return; }
                let Some(id) = value["delegation"]["id"].as_str() else { return; };
                let Some(offset) = value["offset_ms"].as_f64() else { return; };
                if !self.bridge.borrow_mut().accept(id) { return; }
                let id = id.to_owned();
                let weak = Rc::downgrade(self);
                // Transcript fragments can arrive just after delegation metadata.
                set_timeout(move || {
                    if let Some(session) = weak.upgrade() { bridge::dispatch(&session, id, offset); }
                }, Duration::from_millis(400));
            }
            _ => {}
        }
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let message = Closure::<dyn Fn(MessageEvent)>::new(move |event: MessageEvent| {
            let Some(session) = weak.upgrade() else {
                return;
            };
            if let Some(raw) = event.data().as_string() {
                if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                    session.event(value);
                }
            }
        });
        let weak = Rc::downgrade(self);
        let track = Closure::<dyn Fn(RtcTrackEvent)>::new(move |event: RtcTrackEvent| {
            let Some(session) = weak.upgrade() else {
                return;
            };
            if session.closed.get() || session.closing.get() {
                return;
            }
            // A WebRTC audio track can arrive without an associated stream.
            let Ok(stream) = MediaStream::new() else {
                session.fail("This browser could not play the agent's voice.");
                return;
            };
            stream.add_track(&event.track());
            session.audio.set_src_object(Some(&stream));
            session.play();
        });
        let weak = Rc::downgrade(self);
        let connection = Closure::<dyn Fn()>::new(move || {
            if let Some(session) = weak.upgrade() {
                if !session.closed.get()
                    && matches!(
                        session.peer.connection_state(),
                        RtcPeerConnectionState::Failed | RtcPeerConnectionState::Closed
                    )
                {
                    session.fail("Voice connection lost. Agent work remains in the conversation.");
                }
            }
        });
        let weak = Rc::downgrade(self);
        let channel = Closure::<dyn Fn()>::new(move || {
            if let Some(session) = weak.upgrade() {
                if !session.closed.get() {
                    session.fail("Voice connection closed before finalization. Check the conversation for agent work.");
                }
            }
        });
        self.channel
            .set_onmessage(Some(message.as_ref().unchecked_ref()));
        self.channel
            .set_onclose(Some(channel.as_ref().unchecked_ref()));
        self.peer.set_ontrack(Some(track.as_ref().unchecked_ref()));
        self.peer
            .set_onconnectionstatechange(Some(connection.as_ref().unchecked_ref()));
        *self.handlers.borrow_mut() = Some(Handlers {
            _message: message,
            _track: track,
            _connection: connection,
            _channel: channel,
        });
    }

    fn play(self: &Rc<Self>) {
        let Ok(promise) = self.audio.play() else {
            self.playback.try_set(true);
            return;
        };
        let weak = Rc::downgrade(self);
        leptos::task::spawn_local(async move {
            let failed = JsFuture::from(promise).await.is_err();
            if let Some(session) = weak.upgrade() {
                if !session.closed.get() {
                    session.playback.try_set(failed);
                }
            }
        });
    }

    async fn connect(self: &Rc<Self>, version: String) -> Result<(), String> {
        let constraints = MediaStreamConstraints::new();
        constraints.set_audio(&JsValue::TRUE);
        constraints.set_video(&JsValue::FALSE);
        let capture = window()
            .navigator()
            .media_devices()
            .and_then(|devices| devices.get_user_media_with_constraints(&constraints))
            .map_err(|_| {
                "Microphone unavailable. Use HTTPS or localhost and check browser permissions."
            })?;
        let stream = JsFuture::from(capture)
            .await
            .map_err(|_| {
                "Microphone permission was denied. Check your browser's microphone permissions."
            })?
            .unchecked_into::<MediaStream>();
        if self.closed.get() {
            for track in stream.get_tracks().iter() {
                track.unchecked_into::<MediaStreamTrack>().stop();
            }
            return Ok(());
        }
        for track in stream.get_audio_tracks().iter() {
            self.peer
                .add_track_0(&track.unchecked_into::<MediaStreamTrack>(), &stream);
        }
        *self.stream.borrow_mut() = Some(stream);
        let offer = JsFuture::from(self.peer.create_offer())
            .await
            .map_err(|_| "Voice connection could not be prepared.")?;
        let sdp = js_sys::Reflect::get(&offer, &"sdp".into())
            .ok()
            .and_then(|s| s.as_string())
            .ok_or("Voice connection did not provide an audio offer.")?;
        let description = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        description.set_sdp(&sdp);
        JsFuture::from(self.peer.set_local_description(&description))
            .await
            .map_err(|_| "Voice connection could not be prepared.")?;
        wait_for_ice(self).await?;
        if self.closed.get() {
            return Ok(());
        }
        let sdp = self
            .peer
            .local_description()
            .map(|d| d.sdp())
            .ok_or("Missing audio offer.")?;
        let request = Request::post("/api/voice/session")
            .header("Content-Type", "application/json")
            .body(json!({"sdp":sdp,"version":version,"agent":self.identity}).to_string())
            .map_err(|_| "Voice conversation could not be started.")?;
        let answer = crate::net::send(request, crate::net::WRITE, Some(&self.abort.signal())).await;
        let result: Value = read(answer).map_err(|error| error.message)?;
        if self.closed.get() {
            return Ok(());
        }
        let answer = result["transport"]["sdp"]
            .as_str()
            .ok_or("OpenAI returned an invalid voice connection.")?;
        let description = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        description.set_sdp(answer);
        JsFuture::from(self.peer.set_remote_description(&description))
            .await
            .map_err(|_| "Voice connection could not be established.")?;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}

async fn wait_for_ice(session: &Session) -> Result<(), String> {
    // Poll only browser-local ICE state, never retry a network operation.
    for _ in 0..100 {
        if session.closed.get() {
            return Ok(());
        }
        if session.peer.ice_gathering_state() == RtcIceGatheringState::Complete {
            return Ok(());
        }
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            set_timeout(
                move || {
                    let _ = resolve.call0(&JsValue::UNDEFINED);
                },
                Duration::from_millis(100),
            );
        });
        let _ = JsFuture::from(promise).await;
    }
    Err("Voice connection timed out. Check your network and try again.".into())
}

fn start(
    chat: Chat,
    state: RwSignal<&'static str>,
    caption: RwSignal<String>,
    playback: RwSignal<bool>,
    recovery: RwSignal<bool>,
    version: String,
) -> Result<Rc<Session>, String> {
    let identity = chat
        .config
        .with_value(|config| {
            config.agent.as_ref().map(|agent| VoiceIdentity {
                name: agent.name.clone(),
                role: agent.role.clone().unwrap_or_default(),
            })
        })
        .ok_or("Open an agent chat to start a voice conversation.")?;
    let peer = RtcPeerConnection::new().map_err(|_| "This browser does not support live voice.")?;
    let audio =
        HtmlAudioElement::new().map_err(|_| "This browser does not support voice playback.")?;
    audio.set_autoplay(true);
    let session = Rc::new(Session {
        chat,
        identity,
        state,
        caption,
        playback,
        recovery,
        sequence: Cell::new(0),
        ready: Cell::new(false),
        closed: Cell::new(false),
        closing: Cell::new(false),
        channel: peer.create_data_channel("oai-events"),
        peer,
        audio,
        stream: RefCell::new(None),
        handlers: RefCell::new(None),
        timer: Cell::new(None),
        abort: web_sys::AbortController::new()
            .map_err(|_| "Voice conversation could not be started.")?,
        bridge: RefCell::new(bridge::Bridge::default()),
    });
    session.install();
    state.set("live-connecting");
    let weak = Rc::downgrade(&session);
    session.timer.set(
        set_timeout_with_handle(
            move || {
                if let Some(session) = weak.upgrade() {
                    session.fail("Voice connection timed out. Try again.");
                }
            },
            Duration::from_secs(30),
        )
        .ok(),
    );
    let connecting = session.clone();
    leptos::task::spawn_local(async move {
        if let Err(error) = connecting.connect(version).await {
            if !connecting.closed.get() {
                connecting.fail(&error);
            }
        }
    });
    Ok(session)
}

pub(super) fn control(
    chat: Chat,
    rows: Memo<Vec<Turn>>,
    recording: RwSignal<&'static str>,
    uploading: RwSignal<bool>,
    config: RwSignal<voice::Config>,
) -> (impl IntoView, impl IntoView, impl IntoView) {
    let icons = use_context::<Icons>().unwrap_or_default();
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let session = StoredValue::new_local(None::<Rc<Session>>);
    let caption = RwSignal::new(String::new());
    let playback = RwSignal::new(false);
    let recovery = RwSignal::new(saved(&chat.key("voice-request")).is_some());
    let eligible = chat
        .config
        .with_value(|c| c.agent.is_some() && !c.channel && !c.archived);
    let active = move || recording.get().starts_with("live-");
    let stop = move || {
        if let Some(call) = session.try_with_value(Clone::clone).flatten() {
            call.stop();
        }
    };
    let cleanup = move |leaving: bool| {
        if let Some(call) = session.try_with_value(Clone::clone).flatten() {
            if call.ready.get() && !call.closing.get() {
                call.send(json!({"type":"session.close"}));
            }
            if leaving {
                call.disconnect();
            } else {
                call.release();
            }
        }
    };
    let unload = window_event_listener(leptos::ev::pagehide, move |_| cleanup(false));
    on_cleanup(move || {
        unload.remove();
        cleanup(true);
    });
    Effect::new(move |_| {
        let _ = config.get().version;
        cleanup(false);
    });
    Effect::new(move |_| {
        let rows = rows.get();
        let _ = chat.busy.get();
        if let Some(call) = session.with_value(Clone::clone) {
            bridge::replies(&call, &rows);
            bridge::pump(&call);
        }
    });
    let enabled = move || config.with(|settings| settings.realtime);
    let toolbar = view! {
        <span class="live-voice" hidden=!eligible>
            <button type="button" class="k-icon-btn voice-action voice-action--talk" aria-label="Start voice conversation" aria-haspopup="dialog"
                hidden=move || active() || recovery.get() disabled=move || recording.get() != "idle" || uploading.get() || chat.locked() || (enabled() && !chat.can_send()) || recovery.get()
                on:click=move |_| controls::dialog_open(dialog)>{voice::icon(voice::TALK, "Talk to your agent")}</button>
            <span class="live-voice__active" hidden=move || !active()>
                <span role="status">{move || match recording.get() { "live-active" => "Listening", "live-stopping" => "Ending…", _ => "Connecting…" }}</span>
                <button type="button" class="k-icon-btn voice-action" aria-label="Play voice audio" hidden=move || !playback.get()
                    on:click=move |_| { if let Some(call) = session.with_value(Clone::clone) { call.play(); } }>{voice::icon(icons.listen, "Play voice audio")}</button>
                <button type="button" class="k-icon-btn voice-action voice-action--hang-up" aria-label="End voice conversation" disabled=move || recording.get() == "live-stopping"
                    on:click=move |_| stop()>{voice::icon(voice::HANG_UP, "End voice conversation")}</button>
            </span>
        </span>
        <button type="button" class="k-btn k-btn--sm k-btn--ghost live-voice__retry" aria-label="Retry voice request" hidden=move || !recovery.get() || active()
            disabled=move || chat.locked() || !chat.can_send() on:click=move |_| bridge::retry(chat, recovery)>"Retry voice"</button>
    };
    let captions = view! {
        <div class="live-voice__caption" aria-label="Voice transcript" hidden=move || !active() || caption.with(String::is_empty)>{move || caption.get()}</div>
    };
    let title = move || {
        if enabled() {
            chat.config.with_value(|config| {
                config.agent.as_ref().map_or_else(
                    || "Talk to your agent".to_owned(),
                    |agent| format!("Talk to {}", agent.name),
                )
            })
        } else {
            "Set up voice conversations".to_owned()
        }
    };
    let consent = view! {
        <dialog node_ref=dialog class="k-dialog k-dialog--sm workspace-dialog" aria-label=title>
            <div class="k-dialog__head"><h2 class="k-dialog__title">{title}</h2></div>
            <div class="k-dialog__body">
                <Show when=enabled fallback=move || view! {
                    <span>{move || match config.with(|settings| settings.has_key) {
                        Some(true) => "Your OpenAI API key is saved. Turn on GPT-Live and save your changes.",
                        Some(false) => "Add your OpenAI API key, turn on GPT-Live, then save your changes.",
                        None => "Check your OpenAI API key and GPT-Live in Voice settings.",
                    }}</span>
                }>
                    <span>"OpenAI receives your microphone audio, the agent’s name and role, and replies to your spoken requests. This chat’s tools and approval settings still apply."</span>
                    <span>"Your draft stays here. Ending the call stops the microphone. Work already sent to the agent continues."</span>
                </Show>
            </div>
            <form method="dialog" class="k-dialog__foot">
                <button class="k-btn k-btn--md k-btn--secondary" autofocus>"Cancel"</button>
                <Show when=enabled fallback=move || view! {
                    <a class="k-btn k-btn--md k-btn--primary" href=crate::settings::section_url("/settings/voice", &crate::router::current())
                        on:click=move |_| { if let Some(dialog) = dialog.get_untracked() { dialog.close(); } }>"Open Voice settings"</a>
                }>
                    <button type="button" class="k-btn k-btn--md k-btn--primary" disabled=move || recording.get() != "idle" || chat.locked() || !chat.can_send()
                        on:click=move |_| {
                            let settings = config.get_untracked();
                            if recording.get_untracked() != "idle" || !settings.realtime || chat.locked() || !chat.can_send() { return; }
                            if let Some(dialog) = dialog.get_untracked() { dialog.close(); }
                            match start(chat, recording, caption, playback, recovery, settings.version) {
                                Ok(call) => session.set_value(Some(call)),
                                Err(error) => { chat.error.set(error); }
                            }
                        }>"Start conversation"</button>
                </Show>
            </form>
        </dialog>
    };
    (toolbar, consent, captions)
}
