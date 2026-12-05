//! Turns parser events into the inline items the renderer writes: text with
//! its source, and bare addresses found in that text.

use super::autolink;
use pulldown_cmark::{CowStr, Event, Tag, TagEnd};
use std::ops::Range;

/// Where a piece of text came from in the reply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    /// Source text as written.
    Plain,
    /// A backslash-escaped character, which stands alone.
    Escape,
    /// A character reference the parser decoded.
    Entity,
    /// A line break inside a paragraph.
    Break,
    /// Text the parser changed, or syntax left over around an address.
    Other,
}

#[derive(Debug)]
pub(super) enum Item<'a> {
    Event(Event<'a>, Range<usize>),
    Text {
        text: CowStr<'a>,
        range: Range<usize>,
        kind: Kind,
    },
    /// A bare address, by its source range.
    Address(Range<usize>),
}

impl Item<'_> {
    pub fn range(&self) -> Range<usize> {
        match self {
            Item::Event(_, range) | Item::Text { range, .. } | Item::Address(range) => {
                range.clone()
            }
        }
    }
}

/// For each `Start` item, the index of its `End`.
pub(super) fn partners(items: &[Item]) -> Vec<usize> {
    let mut partner = vec![usize::MAX; items.len()];
    let mut open = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            Item::Event(Event::Start(_), _) => open.push(index),
            Item::Event(Event::End(_), _) => {
                if let Some(start) = open.pop() {
                    partner[start] = index;
                }
            }
            _ => {}
        }
    }
    partner
}

/// Wraps parser events, marking where each text event came from. Text in code
/// blocks and image descriptions stays an event: it is never prose.
pub(super) fn items<'a>(source: &str, events: Vec<(Event<'a>, Range<usize>)>) -> Vec<Item<'a>> {
    let mut items = Vec::with_capacity(events.len());
    let mut literal = 0usize;
    let mut text_end = 0;
    for (event, range) in events {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. }) => literal += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Image) => literal = literal.saturating_sub(1),
            _ => {}
        }
        match event {
            Event::Text(text) if literal == 0 => {
                let raw = source.get(range.clone()).unwrap_or_default();
                let escaped = range.start > text_end
                    && source[..range.start].ends_with('\\')
                    && *text == *raw
                    && raw.starts_with(|character: char| character.is_ascii_punctuation());
                text_end = range.end;
                if escaped {
                    let split = range.start + 1;
                    items.push(Item::Text {
                        text: raw[..1].to_owned().into(),
                        range: range.start..split,
                        kind: Kind::Escape,
                    });
                    if split < range.end {
                        items.push(Item::Text {
                            text: raw[1..].to_owned().into(),
                            range: split..range.end,
                            kind: Kind::Plain,
                        });
                    }
                    continue;
                }
                let kind = if *text == *raw {
                    Kind::Plain
                } else if raw.starts_with('&') && raw.ends_with(';') {
                    Kind::Entity
                } else {
                    Kind::Other
                };
                items.push(Item::Text { text, range, kind });
            }
            Event::SoftBreak => items.push(Item::Text {
                text: "\n".into(),
                range,
                kind: Kind::Break,
            }),
            event => items.push(Item::Event(event, range)),
        }
    }
    items
}

/// Where text inside an open element must end: before its closing delimiter.
fn bound(source: &str, tag: &Tag, range: &Range<usize>) -> usize {
    let closing = match tag {
        Tag::Emphasis => 1,
        Tag::Strong => 2,
        Tag::Strikethrough => source[range.clone()]
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'~')
            .count(),
        _ => 0,
    };
    range.end.saturating_sub(closing)
}

/// Finds bare addresses in prose and turns them into `Address` items. An
/// address runs to the next space as written, so it may cover what the parser
/// read as emphasis or code; those become text again, and an element that
/// opens inside the address and closes after it keeps only its closing
/// delimiter, as text.
pub(super) fn addresses<'a>(source: &'a str, items: Vec<Item<'a>>) -> Vec<Item<'a>> {
    let partner = partners(&items);
    let ranges = items.iter().map(Item::range).collect::<Vec<_>>();
    let mut slots = items.into_iter().map(Some).collect::<Vec<_>>();
    // For an element that opens inside an address and closes after it: the
    // source its `End` writes as text.
    let mut closing: Vec<Option<Range<usize>>> = vec![None; slots.len()];
    let mut out: Vec<Item<'a>> = Vec::with_capacity(slots.len());
    // Open elements: where their text ends, and whether they are links.
    let mut open: Vec<(usize, bool)> = Vec::new();
    // An `<a>` tag written in the reply turns off bare addresses until `</a>`.
    let mut anchor = false;
    let mut skip_to = 0;
    let mut index = 0;
    let mut pending: Option<Item<'a>> = None;
    loop {
        let (item, at) = match pending.take() {
            Some(item) => (item, None),
            None => match slots.get_mut(index).and_then(Option::take) {
                Some(item) => {
                    index += 1;
                    (item, Some(index - 1))
                }
                None if index < slots.len() => {
                    index += 1;
                    continue;
                }
                None => break,
            },
        };
        let range = item.range();
        let ends = matches!(item, Item::Event(Event::End(_), _));
        if range.start < skip_to && !ends {
            match item {
                Item::Event(Event::Start(_), range) => {
                    let start = at.unwrap_or_default();
                    let end = partner.get(start).copied().unwrap_or(usize::MAX);
                    if end == usize::MAX {
                        continue;
                    }
                    if range.end > skip_to {
                        let inner = if end > start + 1 {
                            ranges[end - 1].end
                        } else {
                            skip_to
                        };
                        closing[end] = Some(inner.max(skip_to)..range.end);
                    } else {
                        index = end + 1;
                    }
                }
                Item::Text {
                    range,
                    kind: Kind::Plain | Kind::Other,
                    ..
                } if range.end > skip_to => {
                    let text = source[skip_to..range.end].to_owned().into();
                    pending = Some(Item::Text {
                        text,
                        range: skip_to..range.end,
                        kind: Kind::Plain,
                    });
                }
                Item::Event(Event::Code(_), range) if range.end > skip_to => {
                    let text = source[skip_to..range.end].to_owned().into();
                    out.push(Item::Text {
                        text,
                        range: skip_to..range.end,
                        kind: Kind::Other,
                    });
                }
                _ => {}
            }
            continue;
        }
        match &item {
            Item::Event(Event::Start(tag), range) => {
                let link = matches!(tag, Tag::Link { .. } | Tag::Image { .. });
                open.push((bound(source, tag, range), link));
            }
            Item::Event(Event::End(_), _) => {
                if let Some(literal) = at.and_then(|at| closing[at].take()) {
                    if !literal.is_empty() {
                        let text = source[literal.clone()].to_owned().into();
                        out.push(Item::Text {
                            text,
                            range: literal,
                            kind: Kind::Other,
                        });
                    }
                    continue;
                }
                open.pop();
            }
            Item::Event(Event::InlineHtml(html), _) => {
                let tag = html.as_bytes();
                if tag.len() >= 3 && tag[..3].eq_ignore_ascii_case(b"<a ") {
                    anchor = true;
                } else if tag.len() >= 4 && tag[..4].eq_ignore_ascii_case(b"</a>") {
                    anchor = false;
                }
            }
            Item::Text {
                text,
                range,
                kind: Kind::Plain,
            } if !anchor && !open.iter().any(|(_, link)| *link) => {
                if let Some((offset, start, end)) =
                    find_address(source, text, range, &open, out.last())
                {
                    if offset > 0 {
                        let text = text[..offset].to_owned().into();
                        out.push(Item::Text {
                            text,
                            range: range.start..start,
                            kind: Kind::Plain,
                        });
                    }
                    out.push(Item::Address(start..end));
                    if end < range.end {
                        let text = source[end..range.end].to_owned().into();
                        pending = Some(Item::Text {
                            text,
                            range: end..range.end,
                            kind: Kind::Plain,
                        });
                    } else {
                        skip_to = end;
                    }
                    continue;
                }
            }
            _ => {}
        }
        out.push(item);
    }
    out
}

/// The first address in `text`: its offset in the text and its source range.
fn find_address(
    source: &str,
    text: &str,
    range: &Range<usize>,
    open: &[(usize, bool)],
    last: Option<&Item>,
) -> Option<(usize, usize, usize)> {
    let limit = open.last().map_or(source.len(), |(limit, _)| *limit);
    // Text that follows other text continues it; anything else starts anew.
    let fresh = !matches!(last, Some(Item::Text { kind, .. }) if *kind != Kind::Escape);
    autolink::candidates(text).find_map(|offset| {
        let start = range.start + offset;
        let before = source[..start].chars().next_back();
        if text[offset..].starts_with("www.")
            && !(offset == 0 && fresh)
            && !before.is_some_and(autolink::www_boundary)
        {
            return None;
        }
        let length = autolink::address(&source[start..limit.max(start)])?;
        Some((offset, start, start + length))
    })
}
