//! Read aloud preference and voice text: shared by Settings > General and
//! the conversation's **Listen** button, which read and write the same
//! browser storage.

use leptos::prelude::window;
use web_sys::SpeechSynthesisVoice;

/// Whether replies show **Listen** (`true` or `false` as JSON).
pub const ENABLED: &str = "minarbot.speech.enabled.v1";
/// The chosen local voice, as [`voice_key`].
pub const VOICE: &str = "minarbot.speech.voice.v1";
/// Fired on the window after [`save`] changes a preference: `storage`
/// events reach only other tabs, and an open conversation must follow
/// Settings > General in this one.
pub const SAVED: &str = "minarbot:speech-saved";
/// Longest saved voice key Minarbot accepts, in UTF-16 code units.
const MAX_VOICE: usize = 2000;
/// Longest answer read aloud, in UTF-16 code units.
const MAX_TEXT: usize = 64_000;
/// Characters per utterance: engines cut off or stall on long utterances.
const CHUNK: usize = 180;
/// A chunk ends at the last whitespace after this many characters.
const MIN_CHUNK: usize = 90;

/// The key that identifies a voice across sessions: its URI, name and
/// language as a JSON array.
pub fn voice_key(uri: &str, name: &str, lang: &str) -> String {
    serde_json::json!([uri, name, lang]).to_string()
}

pub fn key(voice: &SpeechSynthesisVoice) -> String {
    voice_key(&voice.voice_uri(), &voice.name(), &voice.lang())
}

/// Whitespace as JavaScript's `\s` and `trim` see it: Unicode White_Space
/// without U+0085, plus the byte order mark.
fn js_space(char: char) -> bool {
    (char.is_whitespace() && char != '\u{85}') || char == '\u{feff}'
}

/// Splits an answer into utterances of at most 180 characters, ending each
/// at whitespace when one falls after its 90th character. `None` when the
/// answer is blank or longer than 64,000 characters.
pub fn chunks(text: &str) -> Option<Vec<String>> {
    if !text.chars().any(|char| !js_space(char)) || text.encode_utf16().count() > MAX_TEXT {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + CHUNK).min(chars.len());
        if end < chars.len() {
            if let Some(split) = (start + MIN_CHUNK + 1..=end)
                .rev()
                .find(|split| js_space(chars[split - 1]))
            {
                end = split;
            }
        }
        chunks.push(chars[start..end].iter().collect());
        start = end;
    }
    Some(chunks)
}

/// The saved read aloud switch: off when unset, `None` when the value is
/// not a JSON boolean.
pub fn parse_enabled(raw: Option<&str>) -> Option<bool> {
    raw.map_or(Some(false), |raw| serde_json::from_str(raw).ok())
}

/// The saved voice key, or empty when it is unset or too long.
pub fn parse_voice(raw: Option<String>) -> String {
    raw.filter(|voice| voice.encode_utf16().count() <= MAX_VOICE)
        .unwrap_or_default()
}

/// The saved switch and voice, or `None` when storage cannot be read.
pub fn preference() -> Option<(bool, String)> {
    let storage = window().local_storage().ok().flatten()?;
    let enabled = parse_enabled(storage.get_item(ENABLED).ok()?.as_deref())?;
    let voice = parse_voice(storage.get_item(VOICE).ok()?);
    Some((enabled, voice))
}

/// Saves one preference and announces it with [`SAVED`]; `false` when
/// storage refused it.
pub fn save(key: &str, value: &str) -> bool {
    let window = window();
    let saved = window
        .local_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.set_item(key, value).ok())
        .is_some();
    if saved {
        if let Ok(event) = web_sys::Event::new(SAVED) {
            let _ = window.dispatch_event(&event);
        }
    }
    saved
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

    // Expected values are the output of `JSON.stringify([uri, name, lang])`.
    #[test]
    fn voice_key_is_the_json_array_javascript_writes() -> Result {
        check(
            voice_key(
                "Google UK English Female",
                "Google UK English Female",
                "en-GB",
            ),
            r#"["Google UK English Female","Google UK English Female","en-GB"]"#.into(),
        )?;
        check(
            voice_key(
                "urn:moz-tts:speechd:Bahasa?id",
                "Bahasa \"Indonesia\"",
                "id-ID",
            ),
            r#"["urn:moz-tts:speechd:Bahasa?id","Bahasa \"Indonesia\"","id-ID"]"#.into(),
        )?;
        check(
            voice_key("a\\b/c", "tab\there\nnew\u{1}", "日本語"),
            r#"["a\\b/c","tab\there\nnew\u0001","日本語"]"#.into(),
        )
    }

    #[test]
    fn short_answers_are_one_chunk() -> Result {
        check(chunks("Hello there."), Some(vec!["Hello there.".into()]))?;
        check(chunks("  padded  "), Some(vec!["  padded  ".into()]))
    }

    #[test]
    fn blank_or_oversized_answers_are_refused() -> Result {
        check(chunks(""), None)?;
        check(chunks(" \n\t\u{3000}"), None)?;
        // JavaScript's trim removes the byte order mark but keeps U+0085.
        check(chunks("\u{feff}"), None)?;
        check(chunks("\u{85}"), Some(vec!["\u{85}".into()]))?;
        check(
            chunks(&"a".repeat(64_000)).map(|chunks| chunks.len()),
            Some(356),
        )?;
        check(chunks(&"a".repeat(64_001)), None)?;
        // The limit counts UTF-16 units: 32,001 emoji are 64,002 units.
        check(chunks(&"😀".repeat(32_001)), None)
    }

    #[test]
    fn long_answers_split_at_the_last_space_after_90_characters() -> Result {
        let words = "word ".repeat(50);
        let got = chunks(&words).ok_or("no chunks")?;
        // Array.from(text) slices: 180 characters end on a space at 180.
        check(got.iter().map(String::len).collect(), vec![180, 70])?;
        let text = format!("{} {}", "a".repeat(100), "b".repeat(150));
        check(
            chunks(&text),
            Some(vec![format!("{} ", "a".repeat(100)), "b".repeat(150)]),
        )?;
        // A space at or before character 90 does not count: a hard cut at 180.
        let text = format!("{} {}", "a".repeat(89), "b".repeat(200));
        check(
            chunks(&text),
            Some(vec![
                format!("{} {}", "a".repeat(89), "b".repeat(90)),
                "b".repeat(110),
            ]),
        )?;
        // The 91st character may be the split: the chunk then ends after it.
        let text = format!("{} {}", "a".repeat(90), "b".repeat(200));
        check(
            chunks(&text),
            Some(vec![
                format!("{} ", "a".repeat(90)),
                "b".repeat(180),
                "b".repeat(20),
            ]),
        )
    }

    #[test]
    fn chunks_count_code_points_not_bytes() -> Result {
        let text = "é".repeat(200);
        check(chunks(&text), Some(vec!["é".repeat(180), "é".repeat(20)]))?;
        let text = "😀".repeat(181);
        check(chunks(&text), Some(vec!["😀".repeat(180), "😀".into()]))
    }

    #[test]
    fn chunks_split_after_line_breaks_and_wide_spaces() -> Result {
        let text = format!("{}\n{}", "a".repeat(120), "b".repeat(100));
        check(
            chunks(&text),
            Some(vec![format!("{}\n", "a".repeat(120)), "b".repeat(100)]),
        )?;
        let text = format!("{}\u{3000}{}", "a".repeat(120), "b".repeat(100));
        check(
            chunks(&text),
            Some(vec![
                format!("{}\u{3000}", "a".repeat(120)),
                "b".repeat(100),
            ]),
        )?;
        // U+0085 is not whitespace to JavaScript: a hard cut instead.
        let text = format!("{}\u{85}{}", "a".repeat(120), "b".repeat(100));
        let got = chunks(&text).ok_or("no chunks")?;
        check(
            got.iter().map(|chunk| chunk.chars().count()).collect(),
            vec![180, 41],
        )
    }

    #[test]
    fn the_switch_is_off_unless_saved_as_a_json_boolean() -> Result {
        check(parse_enabled(None), Some(false))?;
        check(parse_enabled(Some("true")), Some(true))?;
        check(parse_enabled(Some("false")), Some(false))?;
        check(parse_enabled(Some(" true\n")), Some(true))?;
        check(parse_enabled(Some("\"true\"")), None)?;
        check(parse_enabled(Some("1")), None)?;
        check(parse_enabled(Some("null")), None)?;
        check(parse_enabled(Some("")), None)?;
        check(parse_enabled(Some("True")), None)
    }

    #[test]
    fn saved_voices_over_2000_units_are_dropped() -> Result {
        check(parse_voice(None), String::new())?;
        check(parse_voice(Some(String::new())), String::new())?;
        check(parse_voice(Some("v".repeat(2000))), "v".repeat(2000))?;
        check(parse_voice(Some("v".repeat(2001))), String::new())?;
        check(parse_voice(Some("😀".repeat(1001))), String::new())
    }
}
