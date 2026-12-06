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
        page.click("button", "Record audio").await?;
        page.find("group", "Audio recording").await?;
        page.click("button", "Cancel recording").await?;
        page.find("button", "Record audio").await?;
        page.gone("group", "Audio recording").await?;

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
