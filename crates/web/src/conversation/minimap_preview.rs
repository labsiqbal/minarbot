// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! The reply line of a minimap preview: the reply's Markdown read as plain text. Markup never
//! reaches the DOM; the preview only shows the words.
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// How much of a reply the preview reads, in UTF-16 code units as JavaScript strings count.
const PREVIEW_UNITS: usize = 1500;

/// The first `units` UTF-16 code units of `text`, never splitting a character.
fn head(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, char) in text.char_indices() {
        used += char.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

/// Whitespace as JavaScript's `\s` matches it.
fn js_space(char: char) -> bool {
    matches!(
        char,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Collapses every whitespace run to one space and trims the ends.
fn compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split(js_space).filter(|word| !word.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Numeric references to C1 controls mean the Windows-1252 characters, as HTML reads them.
const WINDOWS_1252: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// Decodes character references in code and raw HTML, which Markdown leaves as written.
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest[1..]
            .find(';')
            .map(|end| end + 1)
            .filter(|end| *end <= 33)
        else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let number = if let Some(hex) = name
            .strip_prefix(['#'])
            .and_then(|value| value.strip_prefix(['x', 'X']))
        {
            (!hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| u32::from_str_radix(hex, 16).unwrap_or(u32::MAX))
        } else if let Some(digits) = name.strip_prefix('#') {
            (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| digits.parse().unwrap_or(u32::MAX))
        } else {
            None
        };
        let decoded = match (name, number) {
            (_, Some(0)) => Some('\u{fffd}'),
            (_, Some(code @ 0x80..=0x9f)) => Some(WINDOWS_1252[code as usize - 0x80]),
            (_, Some(code)) => Some(char::from_u32(code).unwrap_or('\u{fffd}')),
            ("amp", None) => Some('&'),
            ("lt", None) => Some('<'),
            ("gt", None) => Some('>'),
            ("quot", None) => Some('"'),
            ("apos", None) => Some('\''),
            ("nbsp", None) => Some('\u{a0}'),
            _ => None,
        };
        match decoded {
            Some(char) => {
                out.push(char);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Plain text of a reply for the minimap preview: block text set apart by spaces, list items
/// and table cells joined by spaces, links and images by their text, definitions dropped.
pub(super) fn preview_text(text: &str) -> String {
    let source = head(text, PREVIEW_UNITS);
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = String::new();
    // Whether the next list item or table cell is the first of its list or table.
    let mut first = Vec::<bool>::new();
    let mut code = false;
    let separate = |out: &mut String, first: &mut Vec<bool>| {
        if let Some(first) = first.last_mut() {
            if !std::mem::replace(first, false) {
                out.push(' ');
            }
        }
    };
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::BlockQuote(_)) => {
                out.push(' ')
            }
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::BlockQuote(_)) => {
                out.push(' ')
            }
            Event::Start(Tag::CodeBlock(_)) => {
                code = true;
                out.push(' ');
            }
            Event::End(TagEnd::CodeBlock) => {
                code = false;
                out.push(' ');
            }
            Event::Start(Tag::List(_) | Tag::Table(_)) => first.push(true),
            Event::End(TagEnd::List(_) | TagEnd::Table) => {
                first.pop();
            }
            Event::Start(Tag::Item | Tag::TableCell) => separate(&mut out, &mut first),
            Event::Text(text) if code => out.push_str(&decode(&text)),
            Event::Text(text) => out.push_str(&text),
            Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => {
                out.push_str(&decode(&text));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak | Event::Rule => out.push(' '),
            // The checkbox reads as written, such as `[ ] ` or `[x] `.
            Event::TaskListMarker(_) => {
                out.push_str(source.get(range).unwrap_or_default());
                out.push(' ');
            }
            _ => {}
        }
    }
    compact(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_survive_any_text() -> Result<(), String> {
        for base in [
            "&amp; &#x26; &lt;b&gt;",
            "**a** `b` [c](d)",
            "x".repeat(1499).as_str(),
        ] {
            for text in crate::text::tests::variants(base) {
                let preview = preview_text(&text);
                if preview.encode_utf16().count() > PREVIEW_UNITS {
                    return Err(format!("{text:?} previewed as {preview:?}"));
                }
            }
        }
        Ok(())
    }

    /// Replies and the preview text the minimap shows for each.
    const PARITY: &str = include_str!("fixtures/minimap_preview.json");

    /// Where CommonMark and the `marked` lexer that recorded `PARITY` disagree: a table whose rows
    /// have no outer pipes does not interrupt a paragraph, references without a semicolon stay as
    /// written, and code decodes numeric references and only the common named ones.
    const DIFFERENCES: [(&str, &str); 2] = [
        (
            "A table without leading pipes\nx | y\n- | -\n1 | 2",
            "A table without leading pipes x | y | - 1 | 2",
        ),
        (
            "&copy 2024 and `&hearts;` and &ampx",
            "&copy 2024 and &hearts; and &ampx",
        ),
    ];

    #[test]
    fn preview_matches_the_typescript_minimap() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<(String, String)> = serde_json::from_str(PARITY)?;
        assert!(!cases.is_empty());
        let mismatches = cases
            .iter()
            .map(|(reply, expected)| {
                let known = DIFFERENCES.iter().find(|(known, _)| known == reply);
                (reply, known.map_or(expected.as_str(), |(_, rust)| rust))
            })
            .filter(|(reply, expected)| preview_text(reply) != *expected)
            .map(|(reply, expected)| {
                format!("{reply:?}: {:?} != {expected:?}", preview_text(reply))
            })
            .collect::<Vec<_>>();
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
        Ok(())
    }

    #[test]
    fn code_references_decode_as_html_reads_them() {
        assert_eq!(
            decode("&#x80;&#150;&#0;&#xD800;&#99999999999;&amp;&bogus; & &#;"),
            "\u{20ac}\u{2013}\u{fffd}\u{fffd}\u{fffd}&&bogus; & &#;"
        );
    }

    #[test]
    fn preview_reads_the_first_1500_units() {
        let long = format!("{}{}", "a".repeat(1499), "😀b");
        assert_eq!(head(&long, PREVIEW_UNITS).len(), 1499);
        assert_eq!(preview_text(&"word ".repeat(400)).len(), 1499);
    }
}
