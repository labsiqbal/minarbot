// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! Find in conversation: text ranges of matches in the shown messages, painted with the CSS
//! Custom Highlight API as `message-find` and, for the selected match, `message-find-current`.
use super::wheel::{scroll_top, set_scroll_top};
use wasm_bindgen::{prelude::wasm_bindgen, JsCast, JsValue};
use web_sys::{Element, HtmlElement, Node, Range};

#[wasm_bindgen]
extern "C" {
    /// The CSS Custom Highlight API's `Highlight`, which web-sys offers only as an unstable API.
    type Highlight;

    #[wasm_bindgen(constructor)]
    fn new() -> Highlight;

    #[wasm_bindgen(method)]
    fn add(this: &Highlight, range: &Range);

    /// `CSS.highlights`, the document's registry of named highlights.
    type HighlightRegistry;

    #[wasm_bindgen(method)]
    fn set(this: &HighlightRegistry, name: &str, highlight: &Highlight);

    #[wasm_bindgen(method)]
    fn delete(this: &HighlightRegistry, name: &str) -> bool;
}

/// Message text the search covers: people's bubbles and rendered replies and reports.
const MESSAGES: &str = ".human-bubble, .message-body .markdown, .routine-report__body .markdown";
/// Controls and icons inside a message are not message text.
const SKIPPED: &str = "button, svg, .markdown-code__actions";
/// Block elements separate their text with line breaks, so a match never spans two blocks.
const BLOCKS: &str = "p, h1, h2, h3, h4, h5, h6, li, pre, blockquote, td, th, br";

/// `CSS.highlights`, where the browser supports custom highlights.
fn registry() -> Option<HighlightRegistry> {
    let css = js_sys::Reflect::get(&js_sys::global(), &"CSS".into()).ok()?;
    let key = JsValue::from_str("highlights");
    if !css.is_object() || !js_sys::Reflect::has(&css, &key).ok()? {
        return None;
    }
    js_sys::Reflect::get(&css, &key)
        .ok()
        .map(JsCast::unchecked_into)
}

/// Whitespace as JavaScript's `String.prototype.trim` removes it.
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

/// The query as a literal regular expression pattern.
fn escape(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() * 2);
    for char in query.chars() {
        if ".*+?^${}()|[]\\".contains(char) {
            pattern.push('\\');
        }
        pattern.push(char);
    }
    pattern
}

/// UTF-16 offsets of case-insensitive matches of `query` in `text`, as DOM ranges count them.
fn match_offsets(text: &str, query: &str) -> Vec<(u32, u32)> {
    if query.trim_matches(js_space).is_empty() {
        return Vec::new();
    }
    // The browser's Unicode case folding decides what matches, as it did before the port.
    let pattern = js_sys::RegExp::new(&escape(query), "giu");
    let matches = js_sys::JsString::from(text).match_all(&pattern);
    let mut offsets = Vec::new();
    while let Ok(step) = matches.next() {
        if step.done() {
            break;
        }
        let found = step.value().unchecked_into::<js_sys::RegExpMatchArray>();
        let start = found.index();
        let length = js_sys::Array::from(&found)
            .get(0)
            .dyn_into::<js_sys::JsString>()
            .map_or(0, |text| text.length());
        offsets.push((start, start + length));
    }
    offsets
}

struct TextNode {
    node: Node,
    start: u32,
    end: u32,
}

/// Collects the message's text nodes with their offsets in its block-separated text.
fn visit(node: &Node, nodes: &mut Vec<TextNode>, text: &mut String, length: &mut u32) {
    let element = node.dyn_ref::<Element>();
    if element.is_some_and(|element| element.matches(SKIPPED).unwrap_or(false)) {
        return;
    }
    let block = element.is_some_and(|element| element.matches(BLOCKS).unwrap_or(false));
    if block {
        text.push('\n');
        *length += 1;
    }
    if node.node_type() == Node::TEXT_NODE {
        let value = node.text_content().unwrap_or_default();
        let units = value.encode_utf16().count() as u32;
        nodes.push(TextNode {
            node: node.clone(),
            start: *length,
            end: *length + units,
        });
        text.push_str(&value);
        *length += units;
    }
    let mut child = node.first_child();
    while let Some(next) = child {
        visit(&next, nodes, text, length);
        child = next.next_sibling();
    }
    if block {
        text.push('\n');
        *length += 1;
    }
}

fn message_ranges(root: &HtmlElement, query: &str) -> Vec<Range> {
    let mut ranges = Vec::new();
    let Ok(messages) = root.query_selector_all(MESSAGES) else {
        return ranges;
    };
    for index in 0..messages.length() {
        let Some(message) = messages.item(index) else {
            continue;
        };
        if message
            .dyn_ref::<Element>()
            .and_then(|element| element.closest("[hidden]").ok().flatten())
            .is_some()
        {
            continue;
        }
        let (mut nodes, mut text, mut length) = (Vec::new(), String::new(), 0);
        visit(&message, &mut nodes, &mut text, &mut length);
        for (start, end) in match_offsets(&text, query) {
            let first = nodes.iter().find(|item| item.end > start);
            let last = nodes.iter().find(|item| item.end >= end);
            let (Some(first), Some(last)) = (first, last) else {
                continue;
            };
            let (Some(from), Some(to)) =
                (start.checked_sub(first.start), end.checked_sub(last.start))
            else {
                continue;
            };
            let Ok(range) = leptos::prelude::document().create_range() else {
                continue;
            };
            if range.set_start(&first.node, from).is_ok() && range.set_end(&last.node, to).is_ok() {
                ranges.push(range);
            }
        }
    }
    ranges
}

/// Finds `query` in the messages under `viewport` and highlights every match.
pub(super) fn find_matches(viewport: &HtmlElement, query: &str) -> Vec<Range> {
    let ranges = message_ranges(viewport, query);
    if let Some(registry) = registry() {
        let highlight = Highlight::new();
        for range in &ranges {
            highlight.add(range);
        }
        registry.set("message-find", &highlight);
    }
    ranges
}

/// The number at the start of a CSS length, or NaN, as JavaScript's `parseFloat` reads it.
fn parse_float(value: &str) -> f64 {
    let value = value.trim_start_matches(js_space);
    let bytes = value.as_bytes();
    let mut end = 0;
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    let whole = digits(end);
    end += whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = digits(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(end + 1 + sign);
        if exponent > 0 {
            end += 1 + sign + exponent;
        }
    }
    value[..end].parse().unwrap_or(f64::NAN)
}

/// Marks `range` as the current match and, with `scroll`, brings it below the transcript's
/// floating header.
pub(super) fn select_match(viewport: &HtmlElement, range: Option<&Range>, scroll: bool) {
    if let Some(registry) = registry() {
        let highlight = Highlight::new();
        if let Some(range) = range {
            highlight.add(range);
        }
        registry.set("message-find-current", &highlight);
    }
    let Some(range) = range.filter(|_| scroll) else {
        return;
    };
    let padding = leptos::prelude::window()
        .get_computed_style(viewport)
        .ok()
        .flatten()
        .and_then(|style| style.get_property_value("scroll-padding-top").ok())
        .map_or(f64::NAN, |value| parse_float(&value));
    let offset = range.get_bounding_client_rect().top()
        - viewport.get_bounding_client_rect().top()
        - padding
        - 16.0;
    set_scroll_top(viewport, scroll_top(viewport) + offset);
}

/// Removes both find highlights.
pub(super) fn clear_matches() {
    if let Some(registry) = registry() {
        registry.delete("message-find");
        registry.delete("message-find-current");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_lengths_parse_like_parse_float() {
        assert_eq!(parse_float("116px"), 116.0);
        assert_eq!(parse_float(" 60.5px"), 60.5);
        assert_eq!(parse_float("-.5e1px"), -5.0);
        assert_eq!(parse_float("1e"), 1.0);
        assert!(parse_float("auto").is_nan());
        assert!(parse_float(".").is_nan());
    }

    #[test]
    fn queries_match_literally() {
        assert_eq!(
            escape("a.b*(c)[d]{e}|f^$\\?+"),
            "a\\.b\\*\\(c\\)\\[d\\]\\{e\\}\\|f\\^\\$\\\\\\?\\+"
        );
        assert!(" \u{feff}\u{3000}".trim_matches(js_space).is_empty());
    }
}
