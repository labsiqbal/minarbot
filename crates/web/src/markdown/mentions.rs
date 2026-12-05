//! Finds attachment names in reply text, so a mention links to its file.

use super::{marks::MARKS, utf16_len};

/// Attachment names, longest first, matched where they stand as whole words.
pub(super) struct Mentions {
    names: Vec<String>,
}

/// A letter or number as JavaScript's `\p{L}` and `\p{N}` see it.
fn letter_or_number(character: char) -> bool {
    character.is_alphanumeric()
        && MARKS
            .binary_search_by(|(first, last)| {
                if *last < character {
                    std::cmp::Ordering::Less
                } else if *first > character {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_err()
}

impl Mentions {
    /// Names longest first, with ties in attachment order; `None` without names.
    pub fn new<'a>(names: impl Iterator<Item = &'a str>) -> Option<Self> {
        let mut names = names
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        names.sort_by_key(|name| std::cmp::Reverse(utf16_len(name)));
        (!names.is_empty()).then_some(Self { names })
    }

    /// Splits text into plain parts and mentioned names, alternating and
    /// starting with a plain part, as `String.split` does with one capture.
    pub fn split<'t>(&self, text: &'t str) -> Vec<&'t str> {
        let mut parts = Vec::new();
        let mut plain = 0;
        let mut at = 0;
        while at < text.len() {
            if let Some(name) = self.at(text, at) {
                parts.push(&text[plain..at]);
                parts.push(&text[at..at + name.len()]);
                at += name.len();
                plain = at;
            } else {
                at += text[at..].chars().next().map_or(1, char::len_utf8);
            }
        }
        parts.push(&text[plain..]);
        parts
    }

    /// The first name, in order, that stands at `at`: not preceded by a word
    /// character, `.` or `-`, and not followed by a word character, `-`, or a
    /// `.` that starts another word.
    fn at(&self, text: &str, at: usize) -> Option<&str> {
        let before = text[..at].chars().next_back();
        if before.is_some_and(|character| {
            letter_or_number(character) || matches!(character, '_' | '.' | '-')
        }) {
            return None;
        }
        self.names.iter().map(String::as_str).find(|name| {
            let Some(rest) = text[at..].strip_prefix(name) else {
                return false;
            };
            let mut after = rest.chars();
            match after.next() {
                Some(next) if letter_or_number(next) || matches!(next, '_' | '-') => false,
                Some('.') => !after.next().is_some_and(letter_or_number),
                _ => true,
            }
        })
    }
}
