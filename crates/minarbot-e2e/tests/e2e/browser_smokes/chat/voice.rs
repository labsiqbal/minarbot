//! Read aloud, dictation and live conversations.

use super::*;

/// A stand-in speech engine with one local voice, installed before the
/// client loads: headless Chrome lists no voices. It records what it is
/// asked to say; `speechSynthesis.finish()` ends the current utterance.
const SPEECH_STUB: &str = r#"(() => {
  const voice = Object.create(SpeechSynthesisVoice.prototype);
  for (const [key, value] of Object.entries({ voiceURI: 'stub-voice', name: 'Stub Voice', lang: 'en-US', localService: true, default: true }))
    Object.defineProperty(voice, key, { value });
  let current = null;
  const engine = {
    spoken: [], cancelled: 0, onvoiceschanged: null,
    getVoices: () => [voice],
    speak(utterance) { this.spoken.push([utterance.text, utterance.voice?.name, utterance.lang, utterance.rate]); current = utterance; },
    cancel() { this.cancelled++; const utterance = current; current = null; utterance?.onerror?.(new Event('error')); },
    finish() { const utterance = current; current = null; utterance?.onend?.(new Event('end')); },
  };
  class Utterance { constructor(text) { Object.assign(this, { text, voice: null, lang: '', rate: 0, onend: null, onerror: null }); } }
  Object.defineProperty(window, 'speechSynthesis', { value: engine, configurable: true });
  Object.defineProperty(window, 'SpeechSynthesisUtterance', { value: Utterance, configurable: true, writable: true });
})()"#;

const REPLY: &str = "The plan has three steps and each one is short enough to read aloud. \
    First, gather the receipts from the shared drive. Second, sort them by month and \
    by project. Third, send the totals to the finance channel before Friday.";

async fn spoken(page: &Browser) -> Result<Value> {
    page.evaluate("speechSynthesis.spoken").await
}

async fn agent(app: &Server) -> Result<String> {
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(app)
        .await?;
    Ok(agent["id"].as_str().ok_or("agent id")?.to_owned())
}

/// **Listen** asks for a voice until Settings > General has one, reads the
/// reply in chunks with that voice, and **Stop** ends it. A voice picked in
/// Settings over the open chat takes effect without a reload.
#[tokio::test]
async fn listen_reads_a_reply_with_the_chosen_voice_and_stops() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text(REPLY));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    browser::smoke("read-aloud", async |page: &Browser| {
        page.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": SPEECH_STUB}),
        )
        .await?;
        let chat = app.url(&format!("/agents/{agent}"));
        page.goto(&chat).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "What is the plan?").await?;
        page.key("Enter").await?;
        page.wait_text("send the totals to the finance channel").await?;
        // Read aloud is off until Settings turns it on.
        page.gone("button", "Listen").await?;
        page.goto(&app.url("/settings/general")).await?;
        page.click("switch", "Read aloud").await?;
        page.find("combobox", "Voice").await?;
        page.goto(&chat).await?;
        page.click("button", "Listen").await?;
        page.wait_text("Pick a voice in Settings > General.").await?;
        ensure!(spoken(page).await? == json!([]), "spoke without a voice");

        page.click("link", "Settings").await?;
        page.select("Voice", "Stub Voice (en-US)").await?;
        let saved = page
            .evaluate("[localStorage.getItem('minarbot.speech.enabled.v1'), localStorage.getItem('minarbot.speech.voice.v1')]")
            .await?;
        ensure!(
            saved == json!(["true", r#"["stub-voice","Stub Voice","en-US"]"#]),
            "saved preference: {saved}"
        );
        page.click("button", "Close settings").await?;
        page.click("button", "Listen").await?;
        page.find("button", "Stop").await?;
        page.wait_no_text("Pick a voice").await?;
        let first = REPLY[..REPLY[..180].rfind(' ').ok_or("space")? + 1].to_owned();
        let rest = REPLY[first.len()..].to_owned();
        ensure!(
            spoken(page).await? == json!([[first, "Stub Voice", "en-US", 1]]),
            "first chunk: {}",
            spoken(page).await?
        );
        // The engine finishes the first chunk: the second follows.
        page.evaluate("speechSynthesis.finish()").await?;
        until("second chunk", || async {
            Ok((spoken(page).await?.as_array().map(Vec::len) == Some(2)).then_some(()))
        })
        .await?;
        ensure!(
            spoken(page).await?[1] == json!([rest, "Stub Voice", "en-US", 1]),
            "second chunk: {}",
            spoken(page).await?
        );
        page.click("button", "Stop").await?;
        page.find("button", "Listen").await?;
        // The interrupted utterance's error is not shown: Stop cancelled it.
        page.wait_no_text("Reading stopped").await?;

        // Read through to the end.
        page.click("button", "Listen").await?;
        page.find("button", "Stop").await?;
        page.evaluate("speechSynthesis.finish()").await?;
        until("second reading", || async {
            Ok((spoken(page).await?.as_array().map(Vec::len) == Some(4)).then_some(()))
        })
        .await?;
        page.evaluate("speechSynthesis.finish()").await?;
        page.find("button", "Listen").await?;

        // Another tab turns read aloud off.
        page.evaluate(
            "localStorage.setItem('minarbot.speech.enabled.v1', 'false'); \
             window.dispatchEvent(new StorageEvent('storage', { key: 'minarbot.speech.enabled.v1', storageArea: localStorage }))",
        )
        .await?;
        page.gone("button", "Listen").await?;
        Ok(())
    })
    .await
}

// Observe the original browser tracks. Stopping a cloned MediaStream would
// leave these active even if Minarbot's controls reverted to idle.
async fn observe_microphone(page: &Browser) -> Result<()> {
    page.evaluate(
        r#"(() => {
        const media = navigator.mediaDevices;
        const capture = media.getUserMedia.bind(media);
        window.voiceMics = [];
        media.getUserMedia = async options => {
            const stream = await capture(options);
            voiceMics.push(...stream.getAudioTracks());
            return stream;
        };
    })()"#,
    )
    .await?;
    Ok(())
}

async fn microphone_stopped(page: &Browser, count: usize) -> Result<()> {
    let tracks = page
        .evaluate("voiceMics.map(track=>track.readyState)")
        .await?;
    ensure!(
        tracks == json!(vec!["ended"; count]),
        "microphone tracks {tracks}"
    );
    Ok(())
}

async fn draft_is(page: &Browser, expected: &str) -> Result<()> {
    until("editable transcript", || async {
        let draft = page
            .evaluate("document.querySelector('#message')?.value")
            .await?;
        Ok((draft == expected).then_some(()))
    })
    .await
}

async fn capture(page: &Browser, name: &str) -> Result<()> {
    if let Some(directory) = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS") {
        page.evaluate("Promise.all(document.querySelector('dialog:modal')?.getAnimations().map(a => a.finished) ?? []).then(() => true)").await?;
        page.screenshot(&std::path::PathBuf::from(directory).join(format!("{name}.png")))
            .await?;
    }
    Ok(())
}

async fn voice_toolbar(page: &Browser, min_size: u32) -> Result<()> {
    page.gone("button", "Record audio").await?;
    page.gone("button", "Send message").await?;
    for label in ["Dictate message", "Start voice conversation"] {
        let button = page.find("button", label).await?;
        let size = page
            .on(
                button,
                r#"function() {
                    const rect = this.getBoundingClientRect();
                    const icon = this.querySelector('svg')?.getBoundingClientRect();
                    if (!icon?.width || !icon.height || this.innerText.trim()) return 0;
                    if (rect.left < 0 || rect.right > innerWidth) return 0;
                    return Math.min(rect.width, rect.height);
                }"#,
            )
            .await?;
        ensure!(
            size.as_f64().is_some_and(|n| n >= f64::from(min_size)),
            "{label} should be an icon with a target of at least {min_size}px, got {size}"
        );
    }
    Ok(())
}

async fn primary_action(page: &Browser, label: &str) -> Result<()> {
    page.find("button", label).await?;
    let visible = page
        .evaluate(
            r#"[...document.querySelectorAll('.composer__right button')]
                .filter(el => el.getClientRects().length && el.getAttribute('aria-label') !== 'Dictate message')
                .map(el => el.getAttribute('aria-label'))"#,
        )
        .await?;
    ensure!(
        visible == json!([label]),
        "expected only {label}, got {visible}"
    );
    Ok(())
}

async fn matches_accent(page: &Browser, label: &str) -> Result<()> {
    let button = page.find("button", label).await?;
    let colors = page.on(button, r#"async function() {
        const probe = document.createElement('span');
        probe.style.backgroundColor = 'var(--accent)';
        this.append(probe);
        await Promise.all(this.getAnimations().map(a => a.finished));
        const result = [getComputedStyle(this).backgroundColor, getComputedStyle(probe).backgroundColor];
        probe.remove();
        return result;
    }"#).await?;
    ensure!(
        colors[0] == colors[1],
        "{label} background and accent: {colors}"
    );
    Ok(())
}

// Hold the actual submit request so Chrome can render the sending state even on loopback.
async fn hold_send(page: &Browser) -> Result<()> {
    page.call(
        "Fetch.enable",
        json!({"patterns":[{"urlPattern":"*/turns"}]}),
    )
    .await?;
    Ok(())
}

async fn check_sending(page: &Browser, screenshot: &str) -> Result<()> {
    primary_action(page, "Sending...").await?;
    matches_accent(page, "Sending...").await?;
    let button = page.find("button", "Sending...").await?;
    capture(page, screenshot).await?;
    let visible = page
        .on(
            button,
            r#"function() {
                return [...this.querySelectorAll('svg, .step__spin')]
                    .filter(el => el.getClientRects().length)
                    .map(el => el.tagName === 'svg' ? 'arrow' : 'spinner');
            }"#,
        )
        .await?;
    page.call("Fetch.disable", json!({})).await?;
    ensure!(
        visible == json!(["spinner"]),
        "visible while sending: {visible}"
    );
    Ok(())
}

#[tokio::test]
async fn composer_switches_between_talk_send_stop_and_steer() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = done.clone();
    model.respond(move |_| Reply::deltas(["Reading the calendar."]).until(gate.clone()));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    let config = app.get("/api/voice").await?;
    app.post("/api/voice", json!({
        "provider":"openai", "language":"auto", "model":"gpt-transcribe",
        "version":config["version"], "realtime":false, "voice":"cedar", "apiKey":"sk-test-toolbar"
    })).await?;
    browser::smoke("composer-action", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let editor = page.find("textbox", "Message Smoke Agent").await?;
        page.find("button", "Dictate message").await?;
        primary_action(page, "Start voice conversation").await?;
        page.click("button", "Start voice conversation").await?;
        page.find("dialog", "Set up voice conversations").await?;
        page.wait_text("Your OpenAI API key is saved.").await?;
        page.gone("button", "Start conversation").await?;
        page.click("button", "Cancel").await?;
        page.fill_element(editor, "   ").await?;
        primary_action(page, "Start voice conversation").await?;
        page.fill_element(editor, "/swa").await?;
        page.key("Enter").await?;
        draft_is(page, "/swarm ").await?;
        page.fill_element(editor, "Cek kalender besok").await?;
        page.key("Shift+Enter").await?;
        draft_is(page, "Cek kalender besok\n").await?;
        page.key("Backspace").await?;
        draft_is(page, "Cek kalender besok").await?;
        primary_action(page, "Send message").await?;
        matches_accent(page, "Send message").await?;
        capture(page, "voice-send-desktop").await?;
        page.evaluate("document.documentElement.dataset.colorTheme='github'")
            .await?;
        matches_accent(page, "Send message").await?;
        capture(page, "voice-send-github").await?;
        page.evaluate("document.documentElement.dataset.colorTheme='minarbot'")
            .await?;
        matches_accent(page, "Send message").await?;
        ensure!(
            model.requests().is_empty(),
            "editing a draft sent a message"
        );
        hold_send(page).await?;
        page.click("button", "Send message").await?;
        check_sending(page, "voice-sending-desktop").await?;
        model.wait_calls(1).await?;
        primary_action(page, "Stop").await?;
        capture(page, "voice-stop-desktop").await?;
        page.fill_element(editor, "Next request").await?;
        primary_action(page, "Steer").await?;
        matches_accent(page, "Steer").await?;
        capture(page, "voice-steer-desktop").await?;
        page.fill_element(editor, "").await?;
        primary_action(page, "Stop").await?;
        page.click("button", "Stop").await?;
        primary_action(page, "Start voice conversation").await?;
        ensure!(
            model.requests().len() == 1,
            "Stop submitted another message"
        );
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    })
    .await
}

/// Some soft keyboards send a beforeinput event without an Enter keydown.
#[tokio::test]
async fn phone_keyboard_sends_once_after_composition_finishes() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Phone message received."));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    browser::smoke("composer-phone-enter", async |page: &Browser| {
        page.phone(390, 844).await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let editor = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(editor, "First draft").await?;
        primary_action(page, "Send message").await?;
        hold_send(page).await?;
        let handled = page
            .on(
                editor,
                r#"function() {
            const enter = isComposing => this.dispatchEvent(new InputEvent('beforeinput', {
                bubbles: true, cancelable: true, inputType: 'insertLineBreak', isComposing
            }));
            return [this.enterKeyHint, enter(true), enter(false)];
        }"#,
            )
            .await?;
        ensure!(
            handled == json!(["send", true, false]),
            "unexpected keyboard handling: {handled}"
        );
        check_sending(page, "voice-sending-phone").await?;
        page.wait_text("Phone message received.").await?;
        draft_is(page, "").await?;
        page.gone("button", "Send message").await?;
        primary_action(page, "Start voice conversation").await?;
        observe_microphone(page).await?;
        page.click("button", "Start voice conversation").await?;
        page.find("dialog", "Set up voice conversations").await?;
        page.wait_text("Add your OpenAI API key").await?;
        capture(page, "voice-setup-phone").await?;
        page.key("Escape").await?;
        page.gone("dialog", "Set up voice conversations").await?;
        page.fill("textbox", "Message Smoke Agent", "Keep my draft")
            .await?;
        page.click("button", "Dictate message").await?;
        page.find("dialog", "Set up dictation").await?;
        page.wait_text("Choose a transcription provider").await?;
        capture(page, "dictation-setup-phone").await?;
        page.click("link", "Open Voice settings").await?;
        page.find("combobox", "Transcription provider").await?;
        ensure!(
            super::super::phone::phone_back(page).await?,
            "Voice settings did not handle Back"
        );
        page.gone("combobox", "Transcription provider").await?;
        draft_is(page, "Keep my draft").await?;
        microphone_stopped(page, 0).await?;
        ensure!(model.requests().len() == 1, "keyboard sent twice");
        Ok(())
    })
    .await
}

/// The real microphone pipeline converts the browser recording into a WAV.
/// Only the editable transcript reaches the agent, after an explicit send.
#[tokio::test]
async fn dictation_edits_a_draft_without_attaching_audio() -> Result<()> {
    use minarbot_testkit::stub::{Stub, StubReply};
    let service = Stub::start(|request| match request.path() {
        "/models" => StubReply::ok(json!({"data":[{"id":"whisper-test"}]})),
        "/audio/transcriptions" => StubReply::ok(json!({"text":"Cek kalender."})),
        _ => StubReply::Json(404, json!({})),
    })
    .await?;
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .option(
                    "dist",
                    browser::client_dist()?.to_string_lossy().into_owned(),
                )
                .option(
                    "transcriptionProvider",
                    json!({"baseURL":service.origin(),"model":"whisper-test"}),
                ),
        )
        .await?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("I checked the calendar."));
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    browser::smoke("voice-dictate", async |page: &Browser| {
        let chat = app.url(&format!("/agents/{agent}"));
        page.goto(&chat).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.gone("button", "Record audio").await?;
        page.find("button", "Dictate message").await?;
        page.click("button", "Dictate message").await?;
        page.find("dialog", "Set up dictation").await?;
        page.key("Escape").await?;
        page.gone("dialog", "Set up dictation").await?;
        primary_action(page, "Start voice conversation").await?;
        page.click("button", "Start voice conversation").await?;
        page.find("dialog", "Set up voice conversations").await?;
        page.wait_text("Add your OpenAI API key").await?;
        page.gone("button", "Start conversation").await?;
        capture(page, "voice-setup-desktop").await?;
        page.click("link", "Open Voice settings").await?;
        page.find("switch", "GPT-Live").await?;
        page.gone("dialog", "Set up voice conversations").await?;
        page.gone("switch", "Transcribe voice notes").await?;
        page.select("Transcription provider", "local").await?;
        page.find("combobox", "Local model").await?;
        capture(page, "voice-settings-local").await?;
        page.select("Transcription provider", "custom").await?;
        until("model discovery", || async {
            Ok((page
                .evaluate("document.querySelector('#voice-model-options option')?.value")
                .await?
                == "whisper-test")
                .then_some(()))
        })
        .await?;
        page.select("Language", "id").await?;
        page.click("button", "Save voice settings").await?;
        page.wait_text("Voice settings saved.").await?;
        page.click("button", "Close settings").await?;
        page.find("button", "Dictate message").await?;
        ensure!(
            page.url().await? == chat,
            "did not return to the open agent"
        );
        page.gone("button", "Record audio").await?;
        primary_action(page, "Start voice conversation").await?;
        observe_microphone(page).await?;
        page.fill("textbox", "Message Smoke Agent", "Besok").await?;
        page.click("button", "Dictate message").await?;
        page.find("button", "Stop recording").await?;
        page.click("button", "Cancel recording").await?;
        page.gone("group", "Audio recording").await?;
        microphone_stopped(page, 1).await?;
        draft_is(page, "Besok").await?;
        page.gone("group", "Composer attachments").await?;

        page.click("button", "Dictate message").await?;
        page.find("button", "Stop recording").await?;
        until("one second of speech", || async {
            let elapsed = page
                .evaluate("document.querySelector('.voice-input__timer')?.textContent")
                .await?;
            Ok((elapsed != "0:00").then_some(()))
        })
        .await?;
        capture(page, "voice-dictation-active").await?;
        page.click("button", "Stop recording").await?;
        draft_is(page, "Besok Cek kalender.").await?;
        microphone_stopped(page, 2).await?;
        page.gone("group", "Composer attachments").await?;
        ensure!(model.requests().is_empty(), "dictation sent the draft");
        primary_action(page, "Send message").await?;
        ensure!(
            page.evaluate("document.activeElement?.id").await? == "message",
            "dictation lost focus"
        );
        capture(page, "voice-dictation-draft").await?;
        page.fill("textbox", "Message Smoke Agent", "Tolong Cek kalender.")
            .await?;
        page.key("Enter").await?;
        page.wait_text("I checked the calendar.").await?;
        ensure!(
            model.requests().len() == 1
                && model.requests()[0]
                    .last_user_text()
                    .contains("Tolong Cek kalender."),
            "agent missed the transcript"
        );
        let audio: Vec<_> = service
            .requests()
            .into_iter()
            .filter(|r| r.path() == "/audio/transcriptions")
            .collect();
        ensure!(
            audio.len() == 1 && audio[0].body.windows(4).any(|b| b == b"RIFF"),
            "only the completed dictation should reach the transcription service"
        );
        Ok(())
    })
    .await
}

/// A second peer in Chrome speaks the Live data-channel protocol without
/// sending real audio or credentials to a third party.
const ANSWER: &str = r#"(async offer => {
    const peer = window.voicePeer = new RTCPeerConnection();
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function() {
        if (this.srcObject instanceof MediaStream) window.voicePlayer = this;
        return play.call(this);
    };
    window.voiceUpdates = [];
    peer.ondatachannel = e => {
        const channel = window.voiceChannel = e.channel;
        channel.onmessage = ev => {
            const event = JSON.parse(ev.data);
            voiceUpdates.push(event);
            if (event.type === 'session.close') channel.send(JSON.stringify({type:'session.closed'}));
        };
        channel.onopen = () => channel.send(JSON.stringify({type:'session.started'}));
    };
    await peer.setRemoteDescription({type:'offer',sdp:offer});
    const context = window.voiceOutput = new AudioContext();
    const speaker = context.createMediaStreamDestination();
    peer.addTrack(speaker.stream.getAudioTracks()[0]);
    await peer.setLocalDescription(await peer.createAnswer());
    if (peer.iceGatheringState !== 'complete') await new Promise(resolve => {
        peer.onicegatheringstatechange = () => { if (peer.iceGatheringState === 'complete') resolve(); };
        setTimeout(resolve,2000);
    });
    return peer.localDescription.sdp;
})"#;

#[tokio::test]
async fn live_voice_delegates_once_to_the_open_agent_and_keeps_unsent_text() -> Result<()> {
    use minarbot_testkit::stub::{Stub, StubReply};
    use tokio::sync::watch;
    let (answer, rx) = watch::channel(None::<String>);
    let api = Stub::start_async(move |request| {
        let mut rx = rx.clone();
        async move {
            if request.path() == "/models" {
                return StubReply::ok(
                    json!({"data":[{"id":"gpt-live-1.1"},{"id":"gpt-transcribe"}]}),
                );
            }
            if request.path() != "/live/sessions" || rx.changed().await.is_err() {
                return StubReply::Json(400, json!({}));
            }
            let sdp = rx.borrow().clone();
            StubReply::ok(
                json!({"session":{"id":"local-session"},"transport":{"type":"webrtc","sdp":sdp}}),
            )
        }
    })
    .await?;
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .option(
                    "dist",
                    browser::client_dist()?.to_string_lossy().into_owned(),
                )
                .option("testVoiceBaseUrl", api.origin()),
        )
        .await?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Gue cek, Selasa lu kosong."));
    seed_instance(&app, &root, &model).await?;
    let profile = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("role", "Calendar planner")
        .field(
            "instructions",
            "Private profile marker. Help me plan my week.",
        )
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = profile["id"].as_str().ok_or("agent id")?;
    let thread = new_id();
    app.post(
        &format!("/api/agents/{agent}/threads"),
        json!({"id":thread,"name":"Private calendar title"}),
    )
    .await?;
    browser::smoke("voice-live", async |page: &Browser| {
        page.goto(&app.url("/settings/voice")).await?;
        let switch = page.find("switch", "GPT-Live").await?;
        let disabled = "function(){return this.disabled || this.getAttribute('aria-disabled')==='true'}";
        ensure!(page.on(switch, disabled).await? == true, "enabled without key");
        page.select("Transcription provider", "openai").await?;
        page.evaluate("document.querySelector('#voice-api-key').focus()").await?;
        page.call("Input.insertText", json!({"text":"sk-test-browser-key"})).await?;
        page.click("button", "Test OpenAI connection").await?;
        page.wait_text("Connected.").await?;
        page.click("switch", "GPT-Live").await?;
        page.click("button", "Save voice settings").await?;
        page.wait_text("Voice settings saved.").await?;
        let key = page.evaluate("document.querySelector('#voice-api-key').value").await?;
        ensure!(key == "", "key retained in field");
        let chat = app.url(&format!("/agents/{agent}/conversations/{thread}"));
        page.goto(&chat).await?;
        voice_toolbar(page, 32).await?;
        capture(page, "voice-toolbar-desktop").await?;
        let talk = page.find("button", "Start voice conversation").await?;
        page.on(talk, "function(){ this.focus() }").await?;
        page.key("Shift+Tab").await?;
        let dictate = page.find("button", "Dictate message").await?;
        ensure!(
            page.on(dictate, "function(){ return this === document.activeElement && this.innerText.trim().length > 0 }").await? == true,
            "missing keyboard hint for dictation"
        );
        capture(page, "voice-toolbar-focus").await?;

        page.phone(390, 844).await?;
        page.goto(&app.url("/settings/voice")).await?;
        page.find("switch", "GPT-Live").await?;
        capture(page, "voice-settings-phone").await?;

        page.goto(&chat).await?;
        voice_toolbar(page, 44).await?;
        capture(page, "voice-toolbar-phone").await?;
        page.fill("textbox", "Message Smoke Agent", "Cek kalender besok").await?;
        primary_action(page, "Send message").await?;
        capture(page, "voice-send-phone").await?;
        page.fill("textbox", "Message Smoke Agent", "").await?;
        primary_action(page, "Start voice conversation").await?;
        observe_microphone(page).await?;
        page.click("button", "Start voice conversation").await?;
        page.find("dialog", "Talk to Smoke Agent").await?;
        capture(page, "voice-consent-phone").await?;
        ensure!(
            api.requests().iter().all(|r| r.path() == "/models")
                && page.evaluate("voiceMics.length").await? == 0,
            "started a call before confirmation"
        );
        page.click("button", "Start conversation").await?;
        page.gone("dialog", "Talk to Smoke Agent").await?;
        let handshake = until("SDP offer", || async {
            Ok(api.requests().iter()
                .find(|r| r.path() == "/live/sessions")
                .map(|r| r.json()))
        }).await?;
        let instructions = handshake["session"]["instructions"].as_str().ok_or("voice instructions")?;
        ensure!(instructions.contains("Smoke Agent") && instructions.contains("Calendar planner"),
            "voice session is missing the open agent's identity");
        ensure!(!handshake.to_string().contains("Private profile marker")
            && !handshake.to_string().contains("Private calendar title"),
            "sent private instructions or the conversation title to voice");
        let offer = &handshake["transport"]["sdp"];
        let sdp = page.evaluate(&format!("{ANSWER}({offer})")).await?;
        answer.send_replace(sdp.as_str().map(str::to_owned));
        page.wait_text("Listening").await?;
        page.fill("textbox", "Message Smoke Agent", "Unsent draft").await?;
        primary_action(page, "End voice conversation").await?;
        ensure!(
            page.evaluate("window.voicePlayer?.srcObject?.getAudioTracks().length").await? == 1,
            "the agent's audio did not reach the player"
        );
        page.evaluate(r#"(() => {
            const send = e => voiceChannel.send(JSON.stringify(e));
            send({type:'session.input_transcript.delta',event_id:'utterance',start_ms:1,end_ms:900,delta:'Selasa gue kosong nggak?'});
            send({type:'session.output_transcript.delta',event_id:'ack',start_ms:901,end_ms:950,delta:'Gue cek dulu.'});
            for (let i=0; i<2; i++) send({type:'session.delegation.created',event_id:'request'+i,offset_ms:1000,delegation:{id:'task',target:'client'}});
        })()"#).await?;
        page.wait_text("Smoke Agent: Gue cek dulu.").await?;
        page.wait_text("Gue cek, Selasa lu kosong.").await?;
        let result = "voiceUpdates.some(e=>e.type==='session.commentary.append' && e.delegation_id==='task' && e.content==='Gue cek, Selasa lu kosong.')";
        until("spoken agent result", || async {
            Ok((page.evaluate(result).await? == true).then_some(()))
        }).await?;
        let requests = model.requests();
        ensure!(
            requests.len() == 1
                && requests[0].last_user_text().contains("Selasa gue kosong nggak?")
                && !requests[0].last_user_text().contains("Gue cek dulu."),
            "wrong agent turn"
        );
        capture(page, "voice-live-phone").await?;
        page.click("button", "End voice conversation").await?;
        primary_action(page, "Send message").await?;
        draft_is(page, "Unsent draft").await?;
        let closes = page.evaluate("voiceUpdates.filter(e=>e.type==='session.close').length").await?;
        ensure!(closes == 1, "missing close");
        microphone_stopped(page, 1).await?;
        ensure!(page.evaluate("voicePlayer.srcObject === null").await? == true, "speaker still active");
        page.evaluate("voicePeer.close(); voiceOutput.close()").await?;
        Ok(())
    })
    .await
}
