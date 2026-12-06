//! HTML escaping and character references in replies: text keeps references
//! it can show as written, and links decode them, so replies saved before the
//! Rust renderer read the same.

use super::legacy::LEGACY;

/// Escapes text for HTML content and double-quoted attributes.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(character),
        }
    }
    out
}

/// Escapes text, apostrophes included, for code and attributes.
pub(super) fn escape_all(text: &str) -> String {
    escape(text).replace('\'', "&#39;")
}

/// The length of a character reference at the start of `text` (`&#65;`,
/// `&#x41;` or `&name;`), which text keeps unescaped.
fn reference(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'&') {
        return None;
    }
    let (start, max, digit): (usize, usize, fn(&u8) -> bool) = match (bytes.get(1), bytes.get(2)) {
        (Some(b'#'), Some(b'x' | b'X')) => (3, 6, u8::is_ascii_hexdigit),
        (Some(b'#'), _) => (2, 7, u8::is_ascii_digit),
        _ => (1, usize::MAX, |byte: &u8| {
            byte.is_ascii_alphanumeric() || *byte == b'_'
        }),
    };
    let count = bytes[start..].iter().take_while(|byte| digit(byte)).count();
    (count > 0 && count <= max && bytes.get(start + count) == Some(&b';'))
        .then_some(start + count + 1)
}

/// Escapes text but keeps character references for the browser to decode.
pub(super) fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if let Some(length) = reference(rest) {
            out.push_str(&rest[..length]);
            rest = &rest[length..];
            continue;
        }
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(character),
        }
        rest = &rest[character.len_utf8()..];
    }
    out
}

/// Decodes numeric references that end in `;` and, when the text has one,
/// escapes each `&` that starts no reference, as Markdown text tokens were.
pub(super) fn numeric(text: &str) -> String {
    let numeric_at = |rest: &str| reference(rest).filter(|_| rest.as_bytes().get(1) == Some(&b'#'));
    if !text
        .char_indices()
        .any(|(index, _)| numeric_at(&text[index..]).is_some())
    {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if let Some(length) = numeric_at(rest) {
            let hex = matches!(rest.as_bytes()[2], b'x' | b'X');
            let digits = &rest[if hex { 3 } else { 2 }..length - 1];
            let value = u32::from_str_radix(digits, if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
            match value {
                38 => out.push_str("&amp;"),
                0 | 0xd800..=0xdfff => out.push('\u{fffd}'),
                _ => out.push(char::from_u32(value).unwrap_or('\u{fffd}')),
            }
            rest = &rest[length..];
            continue;
        }
        if character == '&' && reference(rest).is_none() {
            out.push_str("&amp;");
        } else {
            out.push(character);
        }
        rest = &rest[character.len_utf8()..];
    }
    out
}

/// Windows-1252 meanings the browser gives numeric references to C1 controls.
const C1: [u16; 32] = [
    0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
    0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc,
    0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
];

/// A named reference that needs its semicolon, from the Markdown parser's
/// own table of HTML entities.
fn named(name: &str) -> Option<String> {
    let source = format!("&{name};");
    let mut events = pulldown_cmark::Parser::new(&source);
    match (events.next(), events.next(), events.next(), events.next()) {
        (
            Some(pulldown_cmark::Event::Start(pulldown_cmark::Tag::Paragraph)),
            Some(pulldown_cmark::Event::Text(text)),
            Some(pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Paragraph)),
            None,
        ) if *text != *source => Some(text.into_string()),
        _ => None,
    }
}

/// Decodes character references as HTML text does: numeric ones with or
/// without `;`, named ones with `;`, and the legacy names without it.
pub(super) fn decode(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (consumed, decoded) = decode_one(rest);
        out.push_str(&decoded);
        rest = &rest[consumed..];
    }
    out.push_str(rest);
    out
}

/// Decodes the reference at the start of `text` (which starts with `&`),
/// returning how much it consumed.
fn decode_one(text: &str) -> (usize, String) {
    let bytes = text.as_bytes();
    if bytes.get(1) == Some(&b'#') {
        let hex = matches!(bytes.get(2), Some(b'x' | b'X'));
        let start = if hex { 3 } else { 2 };
        let count = bytes[start..]
            .iter()
            .take_while(|byte| {
                if hex {
                    byte.is_ascii_hexdigit()
                } else {
                    byte.is_ascii_digit()
                }
            })
            .count();
        if count == 0 {
            return (1, "&".into());
        }
        let digits = &text[start..start + count];
        let value = u32::from_str_radix(digits, if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
        let value = match value {
            0x80..=0x9f => u32::from(C1[(value - 0x80) as usize]),
            other => other,
        };
        let character = match value {
            0 | 0xd800..=0xdfff => '\u{fffd}',
            other => char::from_u32(other).unwrap_or('\u{fffd}'),
        };
        let semicolon = usize::from(bytes.get(start + count) == Some(&b';'));
        return (start + count + semicolon, character.to_string());
    }
    let name = bytes[1..]
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric())
        .count();
    if bytes.get(1 + name) == Some(&b';') {
        if let Some(decoded) = named(&text[1..1 + name]) {
            return (name + 2, decoded);
        }
    }
    let legacy = LEGACY
        .iter()
        .filter(|(legacy, _)| text[1..1 + name].starts_with(legacy))
        .max_by_key(|(legacy, _)| legacy.len());
    match legacy {
        Some((legacy, character)) => (1 + legacy.len(), character.to_string()),
        None => (1, "&".into()),
    }
}
