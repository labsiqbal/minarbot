//! Bare URLs in reply text become links, as GitHub-flavoured Markdown does:
//! `http://`, `https://`, `ftp://` and `www.` addresses, without the trailing
//! punctuation that ends the sentence around them.

use super::js_space;

/// Whether a `www.` address may start after this character.
pub(super) fn www_boundary(before: char) -> bool {
    js_space(before) || matches!(before, '*' | '_' | '~' | '(')
}

/// Where `text` may hold the start of an address, as byte offsets in order.
pub(super) fn candidates(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.char_indices().filter_map(move |(index, character)| {
        let rest = &text[index..];
        let starts = match character {
            'h' | 'H' => starts_ignore_case(rest, "http"),
            'f' | 'F' => starts_ignore_case(rest, "ftp://"),
            'w' => rest.starts_with("www."),
            _ => false,
        };
        starts.then_some(index)
    })
}

fn starts_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// The length of the address at the start of `text`, or `None`.
pub(super) fn address(text: &str) -> Option<usize> {
    let scheme = ["https://", "http://", "ftp://"]
        .into_iter()
        .find(|scheme| starts_ignore_case(text, scheme))
        .map(str::len)
        .or_else(|| text.starts_with("www.").then_some(4))?;
    let host = text[scheme..].chars().next()?;
    if !(host.is_ascii_alphanumeric() || host == '-') {
        return None;
    }
    let end = text
        .char_indices()
        .find(|(_, character)| js_space(*character) || *character == '<')
        .map_or(text.len(), |(index, _)| index);
    let mut address = &text[..end];
    loop {
        let trimmed = backpedal(address);
        if trimmed.len() == address.len() {
            return Some(address.len());
        }
        address = trimmed;
    }
}

const SENTENCE: &[u8] = b"?!.,:;*_'\"~)";

/// One pass of trailing-punctuation removal: keeps runs of ordinary
/// characters, balanced parentheses, `&` unless it starts a final entity, and
/// punctuation unless it ends the address.
fn backpedal(text: &str) -> &str {
    let bytes = text.as_bytes();
    let special = |byte: u8| b"?!.,:;*_'\"~()&".contains(&byte);
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if !special(byte) {
            while at < bytes.len() && !special(bytes[at]) {
                at += 1;
            }
        } else if byte == b'(' {
            match bytes[at + 1..].iter().position(|byte| *byte == b')') {
                Some(close) => at += close + 2,
                None => break,
            }
        } else if byte == b'&' {
            let rest = &bytes[at + 1..];
            let name = rest
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric())
                .count();
            if name > 0 && name + 1 == rest.len() && rest[name] == b';' {
                break;
            }
            at += 1;
        } else {
            let run = bytes[at..]
                .iter()
                .take_while(|byte| SENTENCE.contains(byte))
                .count();
            if at + run < bytes.len() {
                at += run;
            } else if run > 1 {
                at += run - 1;
            } else {
                break;
            }
        }
    }
    &text[..at]
}
