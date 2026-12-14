//! Text helpers that never split a character. Messages, drafts and replies hold any
//! Unicode, so a byte offset taken from an ASCII pattern or a length limit must land on a
//! character boundary before it slices.

/// `text` without its leading `prefix`, which matches in any ASCII case.
pub(crate) fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}

/// Whether `text` starts with `prefix` in any ASCII case.
pub(crate) fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    strip_prefix_ignore_ascii_case(text, prefix).is_some()
}

/// The start of `text`, at most `max` bytes long and cut at a character boundary.
pub(crate) fn head(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max)).unwrap_or(text)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Multi-byte characters the helpers must never split: an emoji, a joined emoji
    /// sequence, a curly quote, `é` composed and decomposed, a CJK character and Hebrew.
    pub(crate) const WIDE: [&str; 7] = [
        "👍",
        "👩\u{200d}💻",
        "’",
        "\u{e9}",
        "e\u{301}",
        "漢",
        "\u{5e9}",
    ];

    /// `base` with each wide character put at each byte position from 0 to 8, where that
    /// position is a character boundary of `base`.
    pub(crate) fn variants(base: &str) -> Vec<String> {
        let mut out = Vec::new();
        for wide in WIDE {
            for at in 0..=8.min(base.len()) {
                if base.is_char_boundary(at) {
                    let mut text = base.to_owned();
                    text.insert_str(at, wide);
                    out.push(text);
                }
            }
            out.push(format!("{wide}{wide}{wide}"));
        }
        out
    }

    #[test]
    fn helpers_keep_characters_whole() -> Result<(), String> {
        for base in [
            "/swarm",
            "/swarm task",
            "[done] ok",
            "abcdefgh",
            "",
            "  /SWARM\tx",
        ] {
            for text in variants(base) {
                for prefix in ["/swarm", "[done]", "ab", ""] {
                    if let Some(rest) = strip_prefix_ignore_ascii_case(&text, prefix) {
                        if !text.ends_with(rest) || rest.len() + prefix.len() != text.len() {
                            return Err(format!("{text:?} without {prefix:?} gave {rest:?}"));
                        }
                    }
                    let starts = starts_with_ignore_ascii_case(&text, prefix);
                    if starts != text.to_ascii_lowercase().starts_with(prefix) {
                        return Err(format!("{text:?} starts with {prefix:?}: {starts}"));
                    }
                }
                for max in 0..=text.len() + 1 {
                    let cut = head(&text, max);
                    if !text.starts_with(cut) || cut.len() > max {
                        return Err(format!("{text:?} cut at {max} gave {cut:?}"));
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn helpers_match_ascii_in_any_case() -> Result<(), String> {
        let checks = [
            (
                strip_prefix_ignore_ascii_case("/SWARM go", "/swarm"),
                Some(" go"),
            ),
            (strip_prefix_ignore_ascii_case("’swarm", "/swarm"), None),
            (Some(head("ab👍cd", 3)), Some("ab")),
            (Some(head("ab👍cd", 6)), Some("ab👍")),
            (Some(head("abc", 8)), Some("abc")),
        ];
        for (index, (got, want)) in checks.into_iter().enumerate() {
            if got != want {
                return Err(format!("check {index}: {got:?}, want {want:?}"));
            }
        }
        Ok(())
    }
}
