//! Voice configuration and browser audio conversion for the composer.

use super::*;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;

pub(super) const TALK: &str = r#"<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" d="M5 10.5v6M10 8v11M15 11.5v4"/>
    <path d="M18.1 1.7c.65 2.7 1.5 3.55 4.2 4.2-2.7.65-3.55 1.5-4.2 4.2-.65-2.7-1.5-3.55-4.2-4.2 2.7-.65 3.55-1.5 4.2-4.2Z"/>
</svg>"#;
pub(super) const HANG_UP: &str = r#"<svg viewBox="0 0 24 24" width="20" height="20" fill="currentColor" aria-hidden="true"><path d="M1 13c0-3.2 5.2-6 11-6s11 2.8 11 6v1.7a1.8 1.8 0 0 1-2.2 1.75l-3.9-.9a1.8 1.8 0 0 1-1.4-1.76v-2.3a16 16 0 0 0-7 0v2.3a1.8 1.8 0 0 1-1.4 1.76l-3.9.9A1.8 1.8 0 0 1 1 14.7z"/></svg>"#;

pub(super) fn icon(svg: impl Into<String>, hint: &'static str) -> impl IntoView {
    let svg = svg.into();
    view! {
        <span class="voice-action__icon" aria-hidden="true" inner_html=svg></span>
        <span class="k-tooltip" aria-hidden="true">{hint}</span>
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Config {
    pub ready: bool,
    // An outstanding or failed settings request says nothing about the key.
    pub has_key: Option<bool>,
    pub realtime: bool,
    pub version: String,
}

// A paired agent uses the same voice service as a local agent. Only its
// conversation turns and attachments travel through the machine proxy.
pub(super) fn config() -> RwSignal<Config> {
    let config = RwSignal::new(Config::default());
    let generation = StoredValue::new(0u64);
    let reload = move || {
        generation.update_value(|value| *value += 1);
        let revision = generation.get_value();
        config.set(Config::default());
        leptos::task::spawn_local(async move {
            if let Ok(value) = get::<Config>("/api/voice").await {
                if !config.is_disposed() && generation.get_value() == revision {
                    config.set(value);
                }
            }
        });
    };
    reload();
    let listener = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("minarbot:voice-changed"),
        move |_| reload(),
    );
    on_cleanup(move || listener.remove());
    config
}

/// Mix to mono, average source samples over each 16 kHz frame, and write PCM WAV.
fn wav(channels: &[Vec<f32>], rate: f32) -> Result<Vec<u8>, String> {
    let length = channels.first().map_or(0, Vec::len);
    if channels.is_empty() || rate <= 0.0 || length == 0 {
        return Err("Recording is empty. Try recording again.".into());
    }
    if length as f64 / rate as f64 > 301.0 {
        return Err("Record up to five minutes at a time.".into());
    }
    // A recorder's final packet can run slightly past its stop timer.
    let length = length.min((rate as f64 * 300.0) as usize);
    let frames = (length as f64 * 16_000.0 / rate as f64).floor() as usize;
    let mut bytes = Vec::with_capacity(44 + frames * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames as u32 * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend_from_slice(&16_000u32.to_le_bytes());
    bytes.extend_from_slice(&32_000u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames as u32 * 2).to_le_bytes());
    for frame in 0..frames {
        let start = frame as f64 * rate as f64 / 16_000.0;
        let end = (frame + 1) as f64 * rate as f64 / 16_000.0;
        let mut sum = 0.0;
        for index in start.floor() as usize..(end.ceil() as usize).min(length) {
            let weight = (end.min((index + 1) as f64) - start.max(index as f64)) as f32;
            let sample: f32 = channels.iter().filter_map(|c| c.get(index)).sum();
            sum += sample / channels.len() as f32 * weight;
        }
        let value = (sum / (end - start) as f32).clamp(-1.0, 1.0);
        let pcm = (value * if value < 0.0 { 32768.0 } else { 32767.0 }) as i16;
        bytes.extend_from_slice(&pcm.to_le_bytes());
    }
    Ok(bytes)
}

async fn convert(audio: &web_sys::Blob) -> Result<Vec<u8>, JsValue> {
    // Offline decoding needs no speaker permission or autoplay activation and
    // resamples to 16 kHz through the browser's audio decoder.
    let context =
        web_sys::OfflineAudioContext::new_with_number_of_channels_and_length_and_sample_rate(
            1, 1, 16_000.0,
        )?;
    let bytes = JsFuture::from(audio.array_buffer()).await?;
    let buffer = JsFuture::from(context.decode_audio_data(&bytes.unchecked_into())?)
        .await?
        .unchecked_into::<web_sys::AudioBuffer>();
    let channels = (0..buffer.number_of_channels())
        .map(|index| buffer.get_channel_data(index))
        .collect::<Result<Vec<_>, _>>()?;
    wav(&channels, buffer.sample_rate()).map_err(JsValue::from)
}

pub(super) async fn transcribe(
    audio: web_sys::Blob,
    version: &str,
    abort: &web_sys::AbortController,
) -> Result<String, String> {
    let bytes = convert(&audio).await.map_err(|_| {
        "This browser could not prepare the recording for transcription. Try another browser."
            .to_owned()
    })?;
    if abort.signal().aborted() {
        return Err("Transcription cancelled.".into());
    }
    let body = js_sys::Uint8Array::from(bytes.as_slice());
    let request = Request::post("/api/voice/transcribe")
        .header("Content-Type", "audio/wav")
        .header("x-voice-version", version)
        .body(body)
        .map_err(|_| "Transcription could not be started.".to_owned())?;
    let limit = crate::net::dictation(bytes.len() as f64);
    let answer = crate::net::send(request, limit, Some(&abort.signal())).await;
    let value: Value = read(answer).map_err(|e| e.message)?;
    value["text"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "No speech was found. Try recording again.".into())
}

pub(super) fn append(chat: Chat, text: &str) {
    let mut draft = chat.draft.get_untracked();
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        draft.push(' ');
    }
    draft.push_str(text);
    chat.draft(draft);
}

#[cfg(test)]
mod tests {
    use super::wav;

    #[test]
    fn wav_mixes_stereo_and_resamples_to_pcm_16k() -> Result<(), String> {
        let bytes = wav(&[vec![1.0; 48_000], vec![-0.5; 48_000]], 48_000.0)?;
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[22..24], &1u16.to_le_bytes());
        assert_eq!(&bytes[24..28], &16_000u32.to_le_bytes());
        assert_eq!(&bytes[40..44], &32_000u32.to_le_bytes());
        assert_eq!(bytes.len(), 32_044);
        assert_eq!(&bytes[44..46], &8191i16.to_le_bytes());
        Ok(())
    }

    #[test]
    fn wav_rejects_empty_and_oversized_audio() -> Result<(), String> {
        assert!(wav(&[], 16_000.0).is_err());
        assert!(wav(&[vec![0.0; 302]], 1.0).is_err());
        Ok(())
    }
}
