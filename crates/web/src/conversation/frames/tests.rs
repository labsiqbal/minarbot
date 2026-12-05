//! Parity tests for the frame bridges: each case is what the former
//! TypeScript bridge (`html-reply.ts`, `mcp-app-host.ts`) accepted or
//! rejected for the same message.

use serde_json::Value;

mod html;
mod mcp;

use super::data::{self, js_trim, Data, Host, Shape, Text, Url};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

const CHANNEL: &str = "6c0b8d1e-4a7f-4b0e-9f43-2d6a1c9e5b70";
const RENDER: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// A structured-clone value as a frame could post it.
#[derive(Clone, Debug)]
enum Fake {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    /// A string with lone surrogates, by UTF-16 code units.
    Lone(Vec<u16>),
    Arr(Vec<Option<Fake>>),
    Obj(Vec<(String, Fake)>),
    /// An object that is not plain, such as a `Map` or a `Date`.
    Map,
    /// A `bigint`: `JSON.stringify` throws on it.
    Big,
}

fn js(value: Value) -> Fake {
    match value {
        Value::Null => Fake::Null,
        Value::Bool(value) => Fake::Bool(value),
        Value::Number(value) => Fake::Num(value.as_f64().unwrap_or(f64::NAN)),
        Value::String(value) => Fake::Str(value),
        Value::Array(items) => Fake::Arr(items.into_iter().map(|item| Some(js(item))).collect()),
        Value::Object(fields) => Fake::Obj(
            fields
                .into_iter()
                .map(|(key, value)| (key, js(value)))
                .collect(),
        ),
    }
}

/// `{key: value, ...}` with `Fake` values.
fn obj(fields: &[(&str, Fake)]) -> Fake {
    Fake::Obj(
        fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
    )
}

fn json_string(units: &[u16]) -> String {
    let mut text = String::from("\"");
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(character) => {
                let escaped = serde_json::to_string(&character.to_string()).unwrap_or_default();
                text.push_str(&escaped[1..escaped.len() - 1]);
            }
            Err(error) => text.push_str(&format!("\\u{:04x}", error.unpaired_surrogate())),
        }
    }
    text.push('"');
    text
}

impl Data for Fake {
    fn shape(&self) -> Shape {
        match self {
            Self::Undefined => Shape::Undefined,
            Self::Null => Shape::Null,
            Self::Bool(value) => Shape::Bool(*value),
            Self::Num(value) => Shape::Number(*value),
            Self::Str(_) | Self::Lone(_) => Shape::String,
            Self::Arr(_) => Shape::Array,
            Self::Obj(_) => Shape::Record,
            Self::Map => Shape::Object,
            Self::Big => Shape::Other,
        }
    }

    fn get(&self, key: &str) -> Self {
        match self {
            Self::Obj(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map_or(Self::Undefined, |(_, value)| value.clone()),
            _ => Self::Undefined,
        }
    }

    fn has(&self, key: &str) -> bool {
        matches!(self, Self::Obj(fields) if fields.iter().any(|(name, _)| name == key))
    }

    fn text(&self) -> Option<Text> {
        match self {
            Self::Str(value) => Some(Text {
                value: value.clone(),
                lone: None,
            }),
            Self::Lone(units) => Some(Text {
                value: String::from_utf16_lossy(units),
                lone: Some(units.clone()),
            }),
            _ => None,
        }
    }

    fn items(&self) -> Vec<Option<Self>> {
        match self {
            Self::Arr(items) => items.clone(),
            _ => Vec::new(),
        }
    }

    fn json(&self) -> Option<String> {
        Some(match self {
            Self::Undefined | Self::Big => return None,
            Self::Null => "null".into(),
            Self::Bool(value) => value.to_string(),
            Self::Num(value) if !value.is_finite() => "null".into(),
            Self::Num(value) if value.fract() == 0.0 => format!("{}", *value as i64),
            Self::Num(value) => value.to_string(),
            Self::Str(value) => serde_json::to_string(value).ok()?,
            Self::Lone(units) => json_string(units),
            Self::Arr(items) => {
                let items = items
                    .iter()
                    .map(|item| match item {
                        None | Some(Self::Undefined) => Some("null".to_owned()),
                        Some(item) => item.json(),
                    })
                    .collect::<Option<Vec<_>>>()?;
                format!("[{}]", items.join(","))
            }
            Self::Obj(fields) => {
                let fields = fields
                    .iter()
                    .filter(|(_, value)| !matches!(value, Self::Undefined))
                    .map(|(key, value)| {
                        Some(format!(
                            "{}:{}",
                            serde_json::to_string(key).ok()?,
                            value.json()?
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?;
                format!("{{{}}}", fields.join(","))
            }
            Self::Map => "{}".into(),
        })
    }

    fn pretty_json(&self) -> Option<String> {
        serde_json::to_string_pretty(&serde_json::from_str::<Value>(&self.json()?).ok()?).ok()
    }
}

/// `JSON.parse` and a minimal `new URL` for the absolute URLs the tests use.
struct FakeHost;

impl Host for FakeHost {
    fn json_parses(&self, text: &str) -> bool {
        serde_json::from_str::<Value>(text).is_ok()
    }

    fn url(&self, text: &str) -> Option<Url> {
        let (scheme, rest) = text.split_once(':')?;
        if scheme.is_empty()
            || !scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        let Some(authority_and_path) = rest.strip_prefix("//") else {
            return Some(Url {
                protocol: format!("{scheme}:"),
                href: format!("{scheme}:{rest}"),
                credentials: false,
            });
        };
        let (authority, path) = authority_and_path
            .find('/')
            .map_or((authority_and_path, "/"), |index| {
                authority_and_path.split_at(index)
            });
        if authority.is_empty() || authority.contains(' ') {
            return None;
        }
        Some(Url {
            protocol: format!("{scheme}:"),
            href: format!("{scheme}://{}{path}", authority.to_ascii_lowercase()),
            credentials: authority.contains('@'),
        })
    }
}

#[test]
fn references_and_text_rules_match_the_browser() -> Result {
    assert!(data::uuid_v4(RENDER));
    for id in [
        "0F8FAD5B-D9CB-469F-A165-70867728950E",
        "0f8fad5b-d9cb-369f-a165-70867728950e",
        "0f8fad5b-d9cb-469f-c165-70867728950e",
        "0f8fad5b-d9cb-469f-a165-70867728950e\n",
        "0f8fad5bd9cb469fa16570867728950e",
        "",
    ] {
        assert!(!data::uuid_v4(id), "{id}");
    }
    assert!(data::reference(RENDER, "Chart"));
    assert!(data::reference(RENDER, &"é".repeat(200)));
    assert!(!data::reference(RENDER, &"é".repeat(201)));
    assert!(!data::reference(RENDER, " \u{feff}\u{3000}"));
    assert!(!data::reference("nope", "Chart"));
    assert_eq!(js_trim("\u{a0}\u{2028} x \u{85}"), "x \u{85}");
    assert!(data::has_control("\u{1f}") && !data::has_control("\t\n\r"));
    Ok(())
}
