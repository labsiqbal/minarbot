// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! The values a frame sends through `postMessage`, seen the way the bridge
//! checks them.
//!
//! A sandboxed frame controls every byte of what it posts, so the checks
//! follow JavaScript's own rules: `typeof`, plain-object prototypes, array
//! holes, UTF-16 lengths and `JSON.stringify`. [`Data`] keeps those rules in
//! one place, so the validators in `html_reply` and `mcp_app` stay pure and
//! the unit tests can drive them with hostile values.

use wasm_bindgen::{JsCast, JsValue};

/// How a received value answers `typeof` and the plain-object test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shape {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String,
    Array,
    /// A plain object: its prototype is `Object.prototype`.
    Record,
    /// Any other object (`Map`, `Date`, typed arrays, boxed primitives, ...).
    Object,
    /// `bigint` and other primitives a structured clone can carry.
    Other,
}

/// A received string. `value` replaces lone surrogates with U+FFFD, which
/// keeps every length, trim and pattern check the bridge makes unchanged.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Text {
    pub(super) value: String,
    /// The original UTF-16 code units when the string has lone surrogates.
    pub(super) lone: Option<Vec<u16>>,
}

impl Text {
    pub(super) fn well_formed(&self) -> bool {
        self.lone.is_none()
    }
}

/// A received value: `JsValue` in the browser, a model in the unit tests.
pub(super) trait Data: Clone {
    fn shape(&self) -> Shape;
    /// `value[key]`, or `undefined` for a primitive.
    fn get(&self, key: &str) -> Self;
    /// `key in value` for an object.
    fn has(&self, key: &str) -> bool;
    /// The string itself, for `typeof value === 'string'`.
    fn text(&self) -> Option<Text>;
    /// Array items; `None` is a hole of a sparse array.
    fn items(&self) -> Vec<Option<Self>>;
    /// `JSON.stringify(value)`: `None` when it throws or yields `undefined`.
    fn json(&self) -> Option<String>;
    /// `JSON.stringify(value, null, 2)`.
    fn pretty_json(&self) -> Option<String>;

    fn record(&self) -> bool {
        self.shape() == Shape::Record
    }
    fn number(&self) -> Option<f64> {
        match self.shape() {
            Shape::Number(value) => Some(value),
            _ => None,
        }
    }
    /// Strict equality with a string.
    fn is(&self, expected: &str) -> bool {
        self.text().is_some_and(|text| text.value == expected)
    }
}

/// Browser services the validators need: `JSON.parse` and `new URL`.
pub(super) trait Host {
    fn json_parses(&self, text: &str) -> bool;
    fn url(&self, text: &str) -> Option<Url>;
}

/// A parsed URL.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Url {
    pub(super) protocol: String,
    pub(super) href: String,
    /// The URL has a user name or a password.
    pub(super) credentials: bool,
}

/// `String.prototype.length`.
pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `String.prototype.trim`: JavaScript's whitespace, which differs from
/// Rust's (U+FEFF is trimmed, U+0085 is not).
pub(super) fn js_trim(text: &str) -> &str {
    text.trim_matches(|character: char| {
        matches!(
            character,
            '\u{9}'..='\u{d}'
                | ' '
                | '\u{a0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
        )
    })
}

/// `/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/`: control characters other than tab,
/// line feed and carriage return.
pub(super) fn has_control(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(character, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
    })
}

/// A lowercase version 4 UUID, as the server issues for replies and apps.
pub(super) fn uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    let hex = |byte: &u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte);
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => hex(byte),
        })
}

/// A reply or app reference the client is willing to frame: a server UUID
/// and a title of 1 to 200 characters.
pub(super) fn reference(id: &str, title: &str) -> bool {
    uuid_v4(id) && !js_trim(title).is_empty() && title.chars().count() <= 200
}

impl Data for JsValue {
    fn shape(&self) -> Shape {
        if self.is_undefined() {
            Shape::Undefined
        } else if self.is_null() {
            Shape::Null
        } else if let Some(value) = self.as_bool() {
            Shape::Bool(value)
        } else if let Some(value) = self.as_f64() {
            Shape::Number(value)
        } else if self.is_string() {
            Shape::String
        } else if js_sys::Array::is_array(self) {
            Shape::Array
        } else if self.is_object() {
            let plain = js_sys::Object::get_prototype_of(&js_sys::Object::new());
            if JsValue::from(js_sys::Object::get_prototype_of(self)) == JsValue::from(plain) {
                Shape::Record
            } else {
                Shape::Object
            }
        } else {
            Shape::Other
        }
    }

    fn get(&self, key: &str) -> Self {
        if self.is_object() {
            js_sys::Reflect::get(self, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
        } else {
            JsValue::UNDEFINED
        }
    }

    fn has(&self, key: &str) -> bool {
        self.is_object() && js_sys::Reflect::has(self, &JsValue::from_str(key)).unwrap_or(false)
    }

    fn text(&self) -> Option<Text> {
        let string = self.dyn_ref::<js_sys::JsString>()?;
        let lone = (!string.is_valid_utf16()).then(|| string.iter().collect());
        Some(Text {
            value: self.as_string().unwrap_or_default(),
            lone,
        })
    }

    fn items(&self) -> Vec<Option<Self>> {
        let Some(array) = self.dyn_ref::<js_sys::Array>() else {
            return Vec::new();
        };
        (0..array.length())
            .map(|index| {
                js_sys::Reflect::has(array, &JsValue::from(index))
                    .unwrap_or(false)
                    .then(|| array.get(index))
            })
            .collect()
    }

    fn json(&self) -> Option<String> {
        js_sys::JSON::stringify(self)
            .ok()
            .and_then(|text| JsValue::from(text).as_string())
    }

    fn pretty_json(&self) -> Option<String> {
        js_sys::JSON::stringify_with_replacer_and_space(self, &JsValue::NULL, &JsValue::from(2))
            .ok()
            .and_then(|text| JsValue::from(text).as_string())
    }
}

/// The page itself as the [`Host`].
pub(super) struct Browser;

impl Host for Browser {
    fn json_parses(&self, text: &str) -> bool {
        js_sys::JSON::parse(text).is_ok()
    }

    fn url(&self, text: &str) -> Option<Url> {
        let url = web_sys::Url::new(text).ok()?;
        Some(Url {
            protocol: url.protocol(),
            href: url.href(),
            credentials: !url.username().is_empty() || !url.password().is_empty(),
        })
    }
}

/// The message of a thrown value: `error.message` for an `Error`, else `fallback`.
pub(super) fn error_message(error: &JsValue, fallback: &str) -> String {
    error.dyn_ref::<js_sys::Error>().map_or_else(
        || fallback.to_owned(),
        |error| String::from(error.message()),
    )
}
