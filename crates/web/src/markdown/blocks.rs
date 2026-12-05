// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! Splits a streaming reply into blocks, so finished blocks keep their DOM
//! while the last block still grows.

use super::{js_space, js_trim, utf16_len};

/// Replies longer than this render as escaped text, so they stay one block.
pub(super) const MAX_TEXT: usize = 64_000;

/// The reply as blocks; one block when it is too long or uses syntax that
/// ties blocks together.
pub(crate) fn markdown_blocks(text: &str) -> Vec<String> {
    if utf16_len(text) > MAX_TEXT {
        return vec![text.to_owned()];
    }
    split_blocks(text).unwrap_or_else(|| vec![text.to_owned()])
}

/// Splits at blank lines between closed blocks, or returns `None` for
/// document-wide syntax.
fn split_blocks(text: &str) -> Option<Vec<String>> {
    if text.contains('\r') || document_wide(text) {
        return None;
    }
    let mut blocks = Vec::new();
    let mut block_start = 0;
    let mut line_start = 0;
    let mut fence: Option<&str> = None;
    let mut fence_indent = 0;
    let mut after_blank = false;
    let mut insight: Option<&str> = None;
    for line in text.split('\n') {
        let opener = fence_opener(line);
        if let Some(open) = fence {
            // A line left of an indented fence may end the list item holding it, which isn't tracked.
            if prefix_has_text(line, fence_indent) {
                break;
            }
            if let Some(close) = opener {
                if close.as_bytes()[0] == open.as_bytes()[0]
                    && close.len() >= open.len()
                    && js_trim(line) == close
                {
                    fence = None;
                }
            }
        } else if insight.is_some() && insight_close(line) == insight {
            insight = None;
            after_blank = false;
        } else if js_trim(line).is_empty() {
            after_blank = true;
        } else {
            if after_blank && insight.is_none() && line_start > block_start && !continues(line) {
                blocks.push(text[block_start..line_start].to_owned());
                block_start = line_start;
            }
            after_blank = false;
            if insight.is_none() {
                insight = insight_open(line);
            }
            fence = opener;
            if let Some(open) = opener {
                fence_indent = line.find(open).unwrap_or_default();
            }
        }
        line_start += line.len() + 1;
    }
    blocks.push(text[block_start..].to_owned());
    Some(blocks)
}

/// Up to three spaces of indentation, as Markdown allows before block syntax.
fn indent(line: &str) -> (&str, &str) {
    let spaces = line
        .bytes()
        .take(3)
        .take_while(|byte| *byte == b' ')
        .count();
    line.split_at(spaces)
}

/// Definitions, footnotes, raw HTML, container directives and display math
/// can tie blocks together.
fn document_wide(text: &str) -> bool {
    // Lines start after any JavaScript line terminator; `\r` returned earlier.
    let starts = std::iter::once(0).chain(
        text.char_indices()
            .filter(|(_, character)| matches!(character, '\n' | '\u{2028}' | '\u{2029}'))
            .map(|(index, character)| index + character.len_utf8()),
    );
    text.contains("[^")
        || starts.into_iter().any(|start| {
            let rest = indent(&text[start..]).1;
            let mut chars = rest.chars();
            match chars.next() {
                Some('[') => {
                    let label = rest[1..].split(['\n', ']']).next().unwrap_or_default();
                    !label.is_empty() && rest[1 + label.len()..].starts_with("]:")
                }
                Some('<') => {
                    matches!(chars.next(), Some(next) if next.is_ascii_alphabetic() || matches!(next, '!' | '?' | '/'))
                }
                _ => rest.starts_with(":::") || rest.starts_with("$$"),
            }
        })
}

/// The run of three or more backticks or tildes that opens or closes a fence.
fn fence_opener(line: &str) -> Option<&str> {
    let rest = indent(line).1;
    let mark = *rest.as_bytes().first()?;
    if mark != b'`' && mark != b'~' {
        return None;
    }
    let run = rest.bytes().take_while(|byte| *byte == mark).count();
    (run >= 3).then(|| &rest[..run])
}

/// Whether the first `width` UTF-16 units of the line hold anything but
/// whitespace.
fn prefix_has_text(line: &str, width: usize) -> bool {
    let mut units = 0;
    for character in line.chars() {
        if units >= width {
            return false;
        }
        if !js_space(character) {
            return true;
        }
        units += character.len_utf16();
    }
    false
}

/// After a blank line these still continue the previous block: a list item or
/// indented content.
fn continues(line: &str) -> bool {
    let bytes = line.as_bytes();
    let marker = match bytes.first() {
        Some(b' ' | b'\t') => return true,
        Some(b'-' | b'*' | b'+') => 1,
        Some(byte) if byte.is_ascii_digit() => {
            let digits = bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits > 9 || !matches!(bytes.get(digits), Some(b'.' | b')')) {
                return false;
            }
            digits + 1
        }
        _ => return false,
    };
    matches!(bytes.get(marker), None | Some(b' ' | b'\t'))
}

/// Claude insight fences render as one callout, so they stay in one block
/// until the closing rule. Returns the opener's indentation.
fn insight_open(line: &str) -> Option<&str> {
    insight_line(line, "★ Insight", true)
}

fn insight_close(line: &str) -> Option<&str> {
    insight_line(line, "", false)
}

/// Matches `{indent}{tick}{label}[ \t]+─{3,}{tick}[ \t]*` (the gap only after
/// a label) and returns the indentation.
fn insight_line<'a>(line: &'a str, label: &str, gap: bool) -> Option<&'a str> {
    let (spaces, rest) = indent(line);
    let tick = rest.starts_with('`');
    let rest = rest.strip_prefix('`').unwrap_or(rest);
    let mut rest = rest.strip_prefix(label)?;
    if gap {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        if trimmed.len() == rest.len() {
            return None;
        }
        rest = trimmed;
    }
    let rule = rest.trim_start_matches('─');
    if (rest.len() - rule.len()) / '─'.len_utf8() < 3 {
        return None;
    }
    let rule = if tick { rule.strip_prefix('`')? } else { rule };
    rule.trim_start_matches([' ', '\t'])
        .is_empty()
        .then_some(spaces)
}
