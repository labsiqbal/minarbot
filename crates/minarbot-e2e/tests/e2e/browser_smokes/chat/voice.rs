//! Read aloud and voice notes in the conversation.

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

/// **Record audio** records the microphone (Chrome's fake device) and
/// attaches the voice note; **Cancel recording** discards one.
#[tokio::test]
async fn recording_a_voice_note_attaches_it_to_the_message() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Got the voice note."));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    browser::smoke("voice-note", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        observe_microphone(page).await?;
        page.click("button", "Record audio").await?;
        page.find("group", "Audio recording").await?;
        page.find("button", "Stop recording").await?;
        page.click("button", "Cancel recording").await?;
        page.find("button", "Record audio").await?;
        page.gone("group", "Audio recording").await?;
        microphone_stopped(page, 1).await?;

        page.click("button", "Record audio").await?;
        page.find("button", "Stop recording").await?;
        until("a second of audio", || async {
            let timer = page
                .evaluate("document.querySelector('.voice-input__timer')?.textContent")
                .await?;
            Ok((timer == "0:01" || timer == "0:02").then_some(()))
        })
        .await?;
        page.click("button", "Stop recording").await?;
        let group = page.find("group", "Composer attachments").await?;
        microphone_stopped(page, 2).await?;
        let names = page
            .on(
                group,
                "function() { return [...this.querySelectorAll('.composer-attachment__name')].map(node => node.textContent); }",
            )
            .await?;
        let name = names[0].as_str().unwrap_or_default().to_owned();
        ensure!(
            names.as_array().map(Vec::len) == Some(1)
                && name.starts_with("Voice note 0:0")
                && name.ends_with(".webm"),
            "attachments: {names}"
        );
        page.find("button", "Record audio").await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Listen to this").await?;
        page.key("Enter").await?;
        page.wait_text("Got the voice note.").await?;
        let turns = app.get(&format!("/api/agents/{agent}/turns")).await?;
        let sent = turns.to_string();
        ensure!(
            sent.contains(&format!("\"name\":\"{name}\"")),
            "turns: {turns}"
        );
        Ok(())
    })
    .await
}

async fn record_second(page: &Browser, button: &str) -> Result<()> {
    page.click("button", button).await?;
    page.find("button", "Stop recording").await?;
    until("one second of speech", || async {
        let elapsed = page
            .evaluate("document.querySelector('.voice-input__timer')?.textContent")
            .await?;
        Ok((elapsed != "0:00").then_some(()))
    })
    .await?;
    page.click("button", "Stop recording").await?;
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
        page.screenshot(&std::path::PathBuf::from(directory).join(format!("{name}.png")))
            .await?;
    }
    Ok(())
}

/// The real microphone pipeline converts the browser recording into a WAV.
/// Dictation stays in the draft. A voice note also keeps its audio attachment.
#[tokio::test]
async fn dictation_edits_a_draft_and_voice_notes_can_send_text_with_audio() -> Result<()> {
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
        page.goto(&app.url("/settings/voice")).await?;
        page.find("switch", "GPT-Live").await?;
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
        page.click("switch", "Transcribe voice notes").await?;
        page.click("button", "Save voice settings").await?;
        page.wait_text("Voice settings saved.").await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("button", "Dictate message").await?;
        observe_microphone(page).await?;
        page.gone("button", "Start voice conversation").await?;
        page.fill("textbox", "Message Smoke Agent", "Besok").await?;
        record_second(page, "Dictate message").await?;
        draft_is(page, "Besok Cek kalender.").await?;
        microphone_stopped(page, 1).await?;
        page.gone("group", "Composer attachments").await?;
        ensure!(model.requests().is_empty(), "dictation sent the draft");
        page.fill("textbox", "Message Smoke Agent", "Tolong")
            .await?;
        record_second(page, "Record audio").await?;
        page.find("group", "Composer attachments").await?;
        draft_is(page, "Tolong Cek kalender.").await?;
        microphone_stopped(page, 2).await?;
        capture(page, "voice-note-transcript").await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.click_element(composer).await?;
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
            audio.len() == 2
                && audio
                    .iter()
                    .all(|r| r.body.windows(4).any(|b| b == b"RIFF")),
            "expected two WAV recordings"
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
    model.respond(|_| Reply::text("Tuesday is free."));
    seed_instance(&app, &root, &model).await?;
    let agent = agent(&app).await?;
    browser::smoke("voice-live", async |page: &Browser| {
        page.goto(&app.url("/settings/voice")).await?;
        let switch = page.find("switch", "GPT-Live").await?;
        let disabled = "function(){return this.disabled || this.getAttribute('aria-disabled')==='true'}";
        ensure!(page.on(switch, disabled).await? == true, "enabled without key");
        page.evaluate("document.querySelector('#voice-api-key').focus()").await?;
        page.call("Input.insertText", json!({"text":"sk-test-browser-key"})).await?;
        page.click("button", "Test OpenAI connection").await?;
        page.wait_text("Connected.").await?;
        page.click("switch", "GPT-Live").await?;
        page.click("button", "Save voice settings").await?;
        page.wait_text("Voice settings saved.").await?;
        let key = page.evaluate("document.querySelector('#voice-api-key').value").await?;
        ensure!(key == "", "key retained in field");
        page.phone(390, 844).await?;
        capture(page, "voice-settings-phone").await?;

        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.fill("textbox", "Message Smoke Agent", "Unsent draft").await?;
        observe_microphone(page).await?;
        page.click("button", "Start voice conversation").await?;
        page.find("dialog", "Talk to your agent").await?;
        capture(page, "voice-consent-phone").await?;
        ensure!(
            api.requests().iter().all(|r| r.path() == "/models")
                && page.evaluate("voiceMics.length").await? == 0,
            "started a call before confirmation"
        );
        page.click("button", "Start conversation").await?;
        page.gone("dialog", "Talk to your agent").await?;
        let offer = until("SDP offer", || async {
            Ok(api.requests().iter()
                .find(|r| r.path() == "/live/sessions")
                .map(|r| r.json()["transport"]["sdp"].clone()))
        }).await?;
        let sdp = page.evaluate(&format!("{ANSWER}({offer})")).await?;
        answer.send_replace(sdp.as_str().map(str::to_owned));
        page.wait_text("Listening").await?;
        ensure!(
            page.evaluate("window.voicePlayer?.srcObject?.getAudioTracks().length").await? == 1,
            "the agent's audio did not reach the player"
        );
        page.evaluate(r#"(() => {
            const send = e => voiceChannel.send(JSON.stringify(e));
            send({type:'session.input_transcript.delta',event_id:'utterance',start_ms:1,end_ms:900,delta:'Check Tuesday.'});
            send({type:'session.output_transcript.delta',event_id:'ack',start_ms:901,end_ms:950,delta:'Let me look.'});
            for (let i=0; i<2; i++) send({type:'session.delegation.created',event_id:'request'+i,offset_ms:1000,delegation:{id:'task',target:'client'}});
        })()"#).await?;
        page.wait_text("Tuesday is free.").await?;
        let result = "voiceUpdates.some(e=>e.type==='session.commentary.append' && e.delegation_id==='task' && e.content.includes('Tuesday is free.'))";
        until("spoken agent result", || async {
            Ok((page.evaluate(result).await? == true).then_some(()))
        }).await?;
        let requests = model.requests();
        ensure!(
            requests.len() == 1
                && requests[0].last_user_text().contains("Check Tuesday.")
                && !requests[0].last_user_text().contains("Let me look."),
            "wrong agent turn"
        );
        capture(page, "voice-live-phone").await?;
        page.click("button", "End voice conversation").await?;
        page.find("button", "Start voice conversation").await?;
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
