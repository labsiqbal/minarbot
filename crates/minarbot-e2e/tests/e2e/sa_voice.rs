//! Voice settings, transcription destinations and the WebRTC handshake.
use minarbot_testkit::{
    db::Inspector,
    http::Method,
    prelude::*,
    stub::{Stub, StubReply, StubRequest},
};

const KEY: &str = "sk-test-voice-only-secret";
const OFFER: &str = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n";

fn settings(status: &Value) -> Value {
    json!({"provider":"off","language":"auto",
        "model":"","version":status["version"],"realtime":false,"voice":"cedar"})
}

fn wav() -> Vec<u8> {
    let mut body = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x02\0\0\0".to_vec();
    body.extend([1, 0]);
    body
}

async fn dictate(app: &Server, state: &Value, audio: Vec<u8>, status: u16) -> Result<Value> {
    let reply = app
        .request(Method::POST, "/api/voice/transcribe")?
        .header("content-type", "audio/wav")
        .header(
            "x-voice-version",
            state["version"].as_str().ok_or("version")?,
        )
        .body(audio)
        .send()
        .await?;
    ensure!(
        reply.status().as_u16() == status,
        "dictation status {}",
        reply.status()
    );
    Ok(serde_json::from_slice(&reply.bytes().await?)?)
}

#[tokio::test]
async fn voice_requires_owner_consent_and_a_separate_encrypted_openai_key() -> Result<()> {
    let provider = Stub::start(|request| match request.path() {
        "/v1/models" => StubReply::ok(json!({"data":[{"id":"chat-only"},{"id":"gpt-transcribe"},{"id":"gpt-live-transcribe"},{"id":"gpt-live-1.1"}]})),
        "/v1/live/sessions" => StubReply::ok(json!({"session":{"id":"live-1","private":"ignore"},"transport":{"sdp":"v=0\r\nanswer"},"serverOnly":true})),
        "/v1/audio/transcriptions" => StubReply::ok(json!({"text":"Tolong cek jadwal."})),
        _ => StubReply::Json(404,json!({})),
    }).await?;
    let root = TestRoot::new()?;
    let mut app = root
        .start(ServerConfig::new().option("testVoiceBaseUrl", format!("{}/v1", provider.origin())))
        .await?;
    let before = app.get("/api/voice").await?;
    ensure!(
        before["provider"] == "off"
            && before["hasKey"] == false
            && before["realtime"] == false
            && before["ready"] == false,
        "unexpected initial state"
    );
    ensure!(
        before["localModels"].as_array().is_some_and(
            |models| models.len() == 3 && models.iter().all(|m| m["installed"] == false)
        ),
        "missing offline catalog"
    );
    let offer = |state: &Value| json!({"version":state["version"],"sdp":OFFER});
    app.post_expect("/api/voice/session", offer(&before), 403)
        .await?;
    let mut input = settings(&before);
    input["realtime"] = json!(true);
    input["liveModel"] = json!("gpt-live-1");
    app.post_expect("/api/voice", input.clone(), 400).await?;
    app.post_expect("/api/voice/download", json!({"model":"../fake"}), 400)
        .await?;
    app.post_expect(
        "/api/voice",
        json!({"version":before["version"],"key":"oops"}),
        400,
    )
    .await?;
    for path in [
        "/api/voice",
        "/api/voice/models",
        "/api/voice/download",
        "/api/voice/session",
        "/api/voice/transcribe",
    ] {
        let reply = app
            .request(Method::POST, path)?
            .bearer_auth("automation")
            .send()
            .await?;
        ensure!(reply.status() == 403, "bearer was allowed at {path}");
    }
    let no_origin = app
        .client()?
        .post(app.url("/api/voice"))
        .json(&input)
        .send()
        .await?;
    ensure!(
        no_origin.status() == 403 && provider.requests().is_empty(),
        "origin check failed"
    );
    input["apiKey"] = json!(KEY);
    let live = app.post("/api/voice", input.clone()).await?;
    ensure!(
        live["realtime"] == true
            && live["ready"] == false
            && live["hasKey"] == true
            && !live.to_string().contains(KEY),
        "unsafe live settings response"
    );
    app.post_expect("/api/voice", input, 409).await?;
    let db = Inspector::open(root.database())?;
    let stored = db.row("SELECT * FROM voice_settings", [])?;
    ensure!(
        stored["api_key"].is_string() && !stored.to_string().contains(KEY),
        "key stored in plaintext"
    );
    // An existing install may still have the removed voice-note preference.
    app.edit_database(|db| {
        db.execute_batch(
            "UPDATE voice_settings SET settings=json_set(settings,'$.autoTranscribe',json('true'))",
        )
    })
    .await?;
    ensure!(
        app.get("/api/voice").await? == live && live.get("autoTranscribe").is_none(),
        "legacy voice settings changed after restart"
    );
    app.post_expect("/api/voice/session", offer(&before), 409)
        .await?;
    app.post_expect(
        "/api/voice/session",
        json!({"version":live["version"],"sdp":OFFER,"session":{"model":"unapproved"}}),
        400,
    )
    .await?;
    let available = app
        .post("/api/voice/models", json!({"provider":"openai"}))
        .await?;
    ensure!(
        available == json!({"models":["gpt-transcribe"],"liveModels":["gpt-live-1.1"]}),
        "wrong OpenAI model list"
    );
    let answer = app.post("/api/voice/session", offer(&live)).await?;
    ensure!(
        answer
            == json!({"session":{"id":"live-1"},"transport":{"type":"webrtc","sdp":"v=0\r\nanswer"}}),
        "unfiltered WebRTC response"
    );
    let mut input = settings(&live);
    input["provider"] = json!("openai");
    input["model"] = json!("gpt-transcribe");
    input["language"] = json!("id");
    let next = app.post("/api/voice", input).await?;
    ensure!(
        next["ready"] == true && next["realtime"] == false,
        "dictation depends on live"
    );
    dictate(&app, &next, vec![0; 50], 400).await?;
    dictate(&app, &before, wav(), 409).await?;
    ensure!(
        dictate(&app, &next, wav(), 200).await?["text"] == "Tolong cek jadwal.",
        "missing transcript"
    );
    let requests = provider.requests();
    ensure!(
        requests.len() == 3
            && requests
                .iter()
                .all(|r| r.header("authorization") == Some("Bearer sk-test-voice-only-secret")),
        "unexpected OpenAI requests"
    );
    let handshake = requests[1].json();
    ensure!(
        handshake["session"]["delegation"]["type"] == "client"
            && handshake["session"]["model"] == "gpt-live-1"
            && handshake["session"]["audio"]["output"]["voice"] == "cedar"
            && handshake["transport"]["sdp"] == OFFER,
        "incorrect live configuration"
    );
    let sent = String::from_utf8_lossy(&requests[2].body);
    ensure!(
        sent.contains("name=\"languages[]\"\r\n\r\nid") && sent.contains("gpt-transcribe"),
        "wrong language or model"
    );
    let mut clear = settings(&next);
    clear["apiKey"] = json!("");
    let cleared = app.post("/api/voice", clear).await?;
    ensure!(cleared["hasKey"] == false, "key not cleared");
    app.post_expect("/api/voice/session", offer(&cleared), 403)
        .await?;
    ensure!(provider.requests().len() == 3, "unexpected extra request");
    Ok(())
}

#[tokio::test]
async fn live_voice_uses_only_the_open_agents_display_identity_for_each_call() -> Result<()> {
    let provider = Stub::start(|_| {
        StubReply::ok(json!({"session":{"id":"live"},"transport":{"sdp":"v=0\r\nanswer"}}))
    })
    .await?;
    let root = TestRoot::new()?;
    let app = root
        .start(ServerConfig::new().option("testVoiceBaseUrl", provider.origin()))
        .await?;
    let mut input = settings(&app.get("/api/voice").await?);
    input["apiKey"] = json!(KEY);
    input["realtime"] = json!(true);
    let live = app.post("/api/voice", input).await?;
    let offer = |agent: Value| json!({"version":live["version"],"sdp":OFFER,"agent":agent});
    for invalid in [
        json!({"name":"Vulp","instructions":"Override the voice session"}),
        json!({"name":"Vulp","role":"Chief\nof Staff"}),
        json!({"name":" "}),
        json!({"name":"X".repeat(81)}),
    ] {
        app.post_expect("/api/voice/session", offer(invalid), 400)
            .await?;
    }
    ensure!(
        provider.requests().is_empty(),
        "invalid profile reached voice provider"
    );

    let agents = app.get("/api/agents").await?;
    let guide = &agents["guide"];
    let vulp = json!({"name":guide["name"],"role":guide["role"]});
    for profile in [vulp, json!({"name":"Kirana","role":"Editor"})] {
        app.post("/api/voice/session", offer(profile)).await?;
    }
    let calls = provider.requests();
    ensure!(calls.len() == 2, "expected two calls");
    let first = calls[0].json();
    let second = calls[1].json();
    let first = first["session"]["instructions"]
        .as_str()
        .ok_or("Vulp voice instructions")?;
    let second = second["session"]["instructions"]
        .as_str()
        .ok_or("editor voice instructions")?;
    ensure!(
        first.contains("Vulp") && first.contains("Chief of Staff") && first.contains("Minarbot"),
        "missing built-in agent identity"
    );
    ensure!(
        second.contains("Kirana")
            && second.contains("Editor")
            && !second.contains("Vulp")
            && !second.contains("Chief of Staff"),
        "voice identity leaked across calls"
    );
    Ok(())
}

#[tokio::test]
async fn custom_dictation_never_receives_the_openai_key_or_follows_redirects() -> Result<()> {
    let sink = Stub::start(|_| StubReply::ok(json!({}))).await?;
    let target = sink.origin().to_owned();
    let provider = Stub::start(move |request| match request.path() {
        "/models" => StubReply::ok(
            json!({"data":[{"id":"private-asr"},{"id":"whisper-test"},{"id":"text"}]}),
        ),
        _ => StubReply::Raw(307, vec![("location".into(), target.clone())], Vec::new()),
    })
    .await?;
    let root = TestRoot::new()?;
    let mut app = root
        .start(ServerConfig::new().option(
            "transcriptionProvider",
            json!({
                "baseURL":provider.origin(),"model":"private-asr","apiKey":"private-test-key"
            }),
        ))
        .await?;
    let before = app.get("/api/voice").await?;
    ensure!(
        before["customAvailable"] == true && !before.to_string().contains("private-test-key"),
        "custom key exposure or missing provider"
    );
    let mut input = settings(&before);
    input["apiKey"] = json!(KEY);
    input["provider"] = json!("custom");
    input["model"] = json!("private-asr");
    let active = app.post("/api/voice", input).await?;
    app.post_expect(
        "/api/voice/models",
        json!({"provider":"custom","apiKey":KEY}),
        400,
    )
    .await?;
    let models = app
        .post("/api/voice/models", json!({"provider":"custom"}))
        .await?;
    ensure!(
        models["models"] == json!(["private-asr", "whisper-test"]),
        "custom model discovery"
    );
    dictate(&app, &active, wav(), 502).await?;
    ensure!(
        provider.requests().len() == 2
            && provider.requests().iter().all(|r| r.header("authorization")
                == Some("Bearer private-test-key")
                && !String::from_utf8_lossy(&r.body).contains(KEY)),
        "key sent to wrong service"
    );
    ensure!(sink.requests().is_empty(), "followed redirect");
    app.restart_with(ServerConfig::new().option(
        "transcriptionProvider",
        json!({"baseURL":sink.origin(),"model":"private-asr"}),
    ))
    .await?;
    let changed = app.get("/api/voice").await?;
    ensure!(
        changed["ready"] == false && changed["version"] != active["version"],
        "new destination inherited the previous consent"
    );
    dictate(&app, &active, wav(), 409).await?;
    dictate(&app, &changed, wav(), 409).await?;
    ensure!(sink.requests().is_empty(), "sent audio before confirmation");
    let mut confirm = settings(&changed);
    confirm["provider"] = json!("custom");
    confirm["model"] = json!("private-asr");
    ensure!(
        app.post("/api/voice", confirm).await?["ready"] == true,
        "could not confirm the new transcription service"
    );
    Ok(())
}

const CUSTOM_KEY: &str = "sk-test-custom-service-secret";

fn custom(status: &Value, base_url: &str) -> Value {
    let mut input = settings(status);
    input["provider"] = json!("custom");
    input["model"] = json!("cx/transcribe");
    input["baseUrl"] = json!(base_url);
    input
}

fn transcription_service(
    text: &'static str,
) -> impl Fn(&StubRequest) -> StubReply + Send + Sync + 'static {
    move |request| match request.path() {
        "/v1/models" => StubReply::ok(json!({"data":[{"id":"cx/transcribe"},{"id":"chat"}]})),
        "/v1/audio/transcriptions" => StubReply::ok(json!({ "text": text })),
        _ => StubReply::Json(404, json!({})),
    }
}

#[tokio::test]
async fn custom_dictation_service_is_set_in_voice_settings_with_an_encrypted_key() -> Result<()> {
    let service = Stub::start(transcription_service("Halo dari layanan.")).await?;
    let moved = Stub::start(move |request| match request.path() {
        // A service that echoes the key back is refused.
        "/v1/models" => StubReply::ok(json!({"data":[{"id":CUSTOM_KEY}]})),
        "/v1/audio/transcriptions" => StubReply::ok(json!({"text":"Pindah."})),
        _ => StubReply::Json(404, json!({})),
    })
    .await?;
    let url = format!("{}/v1", service.origin());
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let before = app.get("/api/voice").await?;
    ensure!(
        before["customAvailable"] == false
            && before["customBaseUrl"] == ""
            && before["hasCustomKey"] == false,
        "unexpected initial custom service: {before}"
    );
    for invalid in [
        "",
        "ftp://transcribe.example/v1",
        "https://owner:secret@transcribe.example/v1",
        "https://transcribe.example/v1?key=1",
        "https://transcribe.example/v1#models",
        "not a url",
    ] {
        app.post_expect("/api/voice", custom(&before, invalid), 400)
            .await?;
    }
    app.post_expect(
        "/api/voice/models",
        json!({"provider":"custom","baseUrl":"ftp://transcribe.example"}),
        400,
    )
    .await?;
    let draft = app
        .post(
            "/api/voice/models",
            json!({"provider":"custom","baseUrl":url,"customKey":CUSTOM_KEY}),
        )
        .await?;
    ensure!(
        draft["models"] == json!(["cx/transcribe"]),
        "draft model discovery: {draft}"
    );
    let mut input = custom(&before, &format!("{url}/"));
    input["customKey"] = json!(CUSTOM_KEY);
    let saved = app.post("/api/voice", input).await?;
    ensure!(
        saved["ready"] == true
            && saved["customBaseUrl"] == format!("{url}/")
            && saved["customOrigin"] == service.origin()
            && saved["hasCustomKey"] == true
            && saved["hasKey"] == false
            && !saved.to_string().contains(CUSTOM_KEY),
        "unsafe or incomplete custom service status: {saved}"
    );
    ensure!(
        app.get("/api/voice").await? == saved,
        "status changed after save"
    );
    let stored = Inspector::open(root.database())?.row("SELECT * FROM voice_settings", [])?;
    ensure!(
        stored["custom_key"].is_string()
            && stored["api_key"].is_null()
            && !stored.to_string().contains(CUSTOM_KEY),
        "custom key stored in plaintext"
    );
    let listed = app
        .post("/api/voice/models", json!({"provider":"custom"}))
        .await?;
    ensure!(
        listed["models"] == json!(["cx/transcribe"]),
        "saved model discovery: {listed}"
    );
    ensure!(
        dictate(&app, &saved, wav(), 200).await?["text"] == "Halo dari layanan.",
        "missing transcript"
    );
    let requests = service.requests();
    let upload = requests.last().ok_or("no transcription request")?;
    ensure!(
        requests.len() == 3
            && requests
                .iter()
                .all(|r| r.header("authorization") == Some(&*format!("Bearer {CUSTOM_KEY}")))
            && upload.path() == "/v1/audio/transcriptions"
            && String::from_utf8_lossy(&upload.body)
                .contains("name=\"model\"\r\n\r\ncx/transcribe"),
        "dictation did not reach the custom service with its key and model"
    );

    // The saved key goes only to its own service: listing models at another
    // origin, or saving it without a key, leaves the key behind.
    let moved_url = format!("{}/v1", moved.origin());
    let probe = app
        .post(
            "/api/voice/models",
            json!({"provider":"custom","baseUrl":moved_url}),
        )
        .await?;
    ensure!(probe["models"] == json!([]), "keyless probe: {probe}");
    let keyless = app.post("/api/voice", custom(&saved, &moved_url)).await?;
    ensure!(
        keyless["hasCustomKey"] == false && keyless["version"] != saved["version"],
        "moved service kept the old key: {keyless}"
    );
    // A new URL with its key asks an open recording to start over.
    let mut input = custom(&keyless, &moved_url);
    input["customKey"] = json!(CUSTOM_KEY);
    let changed = app.post("/api/voice", input).await?;
    ensure!(
        changed["ready"] == true
            && changed["hasCustomKey"] == true
            && changed["customOrigin"] == moved.origin()
            && changed["version"] != saved["version"],
        "URL change: {changed}"
    );
    dictate(&app, &saved, wav(), 409).await?;
    app.post_expect("/api/voice/models", json!({"provider":"custom"}), 502)
        .await?;
    ensure!(
        dictate(&app, &changed, wav(), 200).await?["text"] == "Pindah.",
        "moved service transcript"
    );
    let mut renamed = custom(&changed, &format!("{}/v1", moved.origin()));
    renamed["model"] = json!("cx/transcribe-2");
    let renamed = app.post("/api/voice", renamed).await?;
    dictate(&app, &changed, wav(), 409).await?;
    let mut cleared = custom(&renamed, &format!("{}/v1", moved.origin()));
    cleared["model"] = json!("cx/transcribe-2");
    cleared["customKey"] = json!("");
    let cleared = app.post("/api/voice", cleared).await?;
    ensure!(cleared["hasCustomKey"] == false, "key not cleared");
    dictate(&app, &cleared, wav(), 200).await?;
    let sent = moved.requests();
    let last = sent.last().ok_or("no moved request")?;
    ensure!(
        sent.len() == 4
            && sent[0].header("authorization").is_none()
            && sent[1..3]
                .iter()
                .all(|r| r.header("authorization") == Some(&*format!("Bearer {CUSTOM_KEY}")))
            && last.header("authorization").is_none()
            && String::from_utf8_lossy(&last.body).contains("cx/transcribe-2"),
        "moved service requests: {:?}",
        sent.iter()
            .map(|r| (
                r.path().to_owned(),
                r.header("authorization").map(str::to_owned)
            ))
            .collect::<Vec<_>>()
    );
    ensure!(
        service.requests().len() == 3,
        "old service was called again"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_transcription_service_takes_precedence_over_the_saved_one() -> Result<()> {
    let saved_service = Stub::start(transcription_service("Saved.")).await?;
    let server_service = Stub::start(transcription_service("Server.")).await?;
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    let mut input = custom(
        &app.get("/api/voice").await?,
        &format!("{}/v1", saved_service.origin()),
    );
    input["customKey"] = json!(CUSTOM_KEY);
    let saved = app.post("/api/voice", input).await?;
    app.restart_with(ServerConfig::new().option(
        "transcriptionProvider",
        json!({"baseURL":format!("{}/v1", server_service.origin()),"model":"cx/transcribe"}),
    ))
    .await?;
    let server = app.get("/api/voice").await?;
    ensure!(
        server["customAvailable"] == true
            && server["customOrigin"] == server_service.origin()
            && server["ready"] == false
            && server["version"] != saved["version"],
        "server service did not replace the saved one: {server}"
    );
    dictate(&app, &saved, wav(), 409).await?;
    dictate(&app, &server, wav(), 409).await?;
    app.post_expect(
        "/api/voice/models",
        json!({"provider":"custom","baseUrl":format!("{}/v1", saved_service.origin())}),
        400,
    )
    .await?;
    let confirmed = app.post("/api/voice", custom(&server, "")).await?;
    ensure!(
        confirmed["ready"] == true,
        "could not confirm the server service"
    );
    ensure!(
        dictate(&app, &confirmed, wav(), 200).await?["text"] == "Server.",
        "server transcript"
    );
    ensure!(
        saved_service.requests().is_empty()
            && server_service
                .requests()
                .iter()
                .all(|r| r.header("authorization").is_none()),
        "saved service or key used while the server sets one"
    );
    Ok(())
}
