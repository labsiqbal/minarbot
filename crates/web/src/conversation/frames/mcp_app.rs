// Adapted from MIT-licensed code; notice and source in app/third-party/provenance.json.
//! MCP app messages: the JSON-RPC requests and notifications an app may
//! send, and the bounds each one must meet.

use super::data::{has_control, js_trim, utf16_len, Data, Host, Shape, Text};

pub(super) const MAX_HEIGHT: u32 = 2000;
pub(super) const PROTOCOL_VERSION: &str = "2026-01-26";
const MAX_METHOD: usize = 80;
const MAX_ID: usize = 128;
const MAX_RPC: usize = 64_000;
const MAX_MESSAGE: usize = 16_000;
const MAX_CONTEXT: usize = 4096;
const MAX_TOOL_NAME: usize = 256;
const MAX_ARGUMENTS: usize = 32_000;
const MAX_LINK: usize = 2048;
/// Requests an app may start per second, and may have open at once.
const REQUESTS_PER_SECOND: u32 = 12;
const OPEN_REQUESTS: usize = 4;

/// A request ID, compared as JavaScript's `Set` compares values.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum IdKey {
    Text(String),
    /// A string with lone surrogates, by its UTF-16 code units.
    Units(Vec<u16>),
    Number(i64),
}

/// A message relayed by the app's sandbox proxy.
#[derive(Clone, Debug)]
pub(super) enum Incoming<D> {
    /// The app navigated away; the frame is closed for good.
    Closed,
    Notification {
        method: String,
        params: D,
    },
    Request {
        /// The ID as sent, echoed in the reply.
        id: D,
        key: IdKey,
        method: String,
        params: D,
    },
}

/// Read one `message` event from the proxy frame. `params` is `undefined`
/// when the request has none, which reads as an empty object.
pub(super) fn read_message<D: Data>(
    data: &D,
    from_frame: bool,
    origin: &str,
    channel: &str,
) -> Option<Incoming<D>> {
    if !from_frame || origin != "null" || !data.record() || !data.get("channel").is(channel) {
        return None;
    }
    if data.get("closed").shape() == Shape::Bool(true) {
        return Some(Incoming::Closed);
    }
    let rpc = data.get("rpc");
    if !rpc.record() || !rpc.get("jsonrpc").is("2.0") {
        return None;
    }
    let method = rpc.get("method").text()?.value;
    let params = rpc.get("params");
    if utf16_len(&method) > MAX_METHOD
        || rpc.has("result")
        || rpc.has("error")
        || !matches!(params.shape(), Shape::Undefined | Shape::Record)
    {
        return None;
    }
    let id = rpc.get("id");
    let key = match id.shape() {
        Shape::Undefined => None,
        Shape::String => {
            let text = id.text()?;
            (utf16_len(&text.value) <= MAX_ID).then_some(())?;
            Some(match text.lone {
                Some(units) => IdKey::Units(units),
                None => IdKey::Text(text.value),
            })
        }
        Shape::Number(value) if safe_integer(value) => Some(IdKey::Number(value as i64)),
        _ => return None,
    };
    let text = rpc.json()?;
    if utf16_len(&text) > MAX_RPC || text.len() > MAX_RPC {
        return None;
    }
    Some(match key {
        None => Incoming::Notification { method, params },
        Some(key) => Incoming::Request {
            id,
            key,
            method,
            params,
        },
    })
}

/// `Number.isSafeInteger`.
fn safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// Text blocks: `[{type: 'text', text: string}, ...]`, holes allowed.
fn text_blocks<D: Data>(blocks: &[Option<D>]) -> Option<Vec<Option<Text>>> {
    blocks
        .iter()
        .map(|block| match block {
            None => Some(None),
            Some(block) if block.record() && block.get("type").is("text") => {
                block.get("text").text().map(Some)
            }
            Some(_) => None,
        })
        .collect()
}

/// The text of a `ui/message` request: user-role text blocks, joined.
pub(super) fn message<D: Data>(params: &D) -> Option<Text> {
    if !params.get("role").is("user") {
        return None;
    }
    let content = params.get("content");
    let blocks = if content.shape() == Shape::Array {
        content.items()
    } else {
        vec![Some(content)]
    };
    let texts = text_blocks(&blocks).filter(|texts| !texts.is_empty())?;
    let joined = texts
        .iter()
        .map(|text| text.as_ref().map_or("", |text| text.value.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let text = js_trim(&joined);
    if text.is_empty() || utf16_len(text) > MAX_MESSAGE || has_control(text) {
        return None;
    }
    let well_formed = texts.iter().flatten().all(Text::well_formed);
    Some(Text {
        value: text.to_owned(),
        lone: (!well_formed).then(Vec::new),
    })
}

/// The context of a `ui/update-model-context` request as JSON, or an empty
/// string when it clears the context.
pub(super) fn context<D: Data>(params: &D) -> Option<String> {
    let content = params.get("content");
    let structured = params.get("structuredContent");
    let content_shape = content.shape();
    let structured_shape = structured.shape();
    let blocks = (content_shape == Shape::Array).then(|| content.items());
    if content_shape != Shape::Undefined && blocks.as_deref().and_then(text_blocks).is_none() {
        return None;
    }
    if !matches!(structured_shape, Shape::Undefined | Shape::Record) {
        return None;
    }
    if blocks.as_ref().is_none_or(Vec::is_empty) && structured_shape == Shape::Undefined {
        return Some(String::new());
    }
    // JSON.stringify({content, structuredContent}) leaves out undefined fields.
    let mut fields = Vec::new();
    if content_shape != Shape::Undefined {
        fields.push(format!("\"content\":{}", content.json()?));
    }
    if structured_shape != Shape::Undefined {
        fields.push(format!("\"structuredContent\":{}", structured.json()?));
    }
    let data = format!("{{{}}}", fields.join(","));
    (data.len() <= MAX_CONTEXT).then_some(data)
}

/// A `tools/call` request.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ToolCall {
    pub(super) name: String,
    /// `{"name":…,"arguments":…}` as the app sent them.
    name_json: String,
    arguments_json: String,
    /// The arguments as the approval prompt shows them.
    pub(super) arguments_pretty: String,
}

impl ToolCall {
    /// The request body; `approval` is the JSON of the approval ID.
    pub(super) fn body(&self, approval: Option<&str>) -> String {
        let approval = approval.map_or_else(String::new, |id| format!(",\"approval\":{id}"));
        format!(
            "{{\"name\":{},\"arguments\":{}{approval}}}",
            self.name_json, self.arguments_json
        )
    }
}

pub(super) fn tool<D: Data>(params: &D) -> Option<ToolCall> {
    let name = params.get("name");
    let name_text = name.text()?.value;
    let arguments = params.get("arguments");
    if js_trim(&name_text).is_empty()
        || utf16_len(&name_text) > MAX_TOOL_NAME
        || !matches!(arguments.shape(), Shape::Undefined | Shape::Record)
    {
        return None;
    }
    let (arguments_json, arguments_pretty) = if arguments.shape() == Shape::Undefined {
        ("{}".to_owned(), "{}".to_owned())
    } else {
        (arguments.json()?, arguments.pretty_json()?)
    };
    (arguments_json.len() <= MAX_ARGUMENTS).then(|| ToolCall {
        name_json: name.json().unwrap_or_default(),
        name: name_text,
        arguments_json,
        arguments_pretty,
    })
}

/// A `ui/open-link` URL: HTTP or HTTPS without credentials.
pub(super) fn link<D: Data>(value: &D, host: &impl Host) -> Option<String> {
    let text = value.text()?.value;
    if utf16_len(&text) > MAX_LINK {
        return None;
    }
    host.url(&text)
        .filter(|url| matches!(url.protocol.as_str(), "http:" | "https:") && !url.credentials)
        .map(|url| url.href)
}

/// `ui/notifications/size-changed`: the new frame height, if valid.
pub(super) fn height<D: Data>(params: &D) -> Option<u32> {
    let height = params
        .get("height")
        .number()
        .filter(|height| height.is_finite() && *height > 0.0)?;
    Some(height.ceil().clamp(80.0, f64::from(MAX_HEIGHT)) as u32)
}

/// Per-app request bounds: a rate per second, open requests and duplicate IDs.
#[derive(Default)]
pub(super) struct Requests {
    second: f64,
    count: u32,
    /// Open request IDs; at most [`OPEN_REQUESTS`].
    pub(super) pending: Vec<IdKey>,
}

/// What to do with a new request.
#[derive(Debug, PartialEq)]
pub(super) enum Admission {
    Run,
    /// The ID is already open: ignore the request.
    Duplicate,
    TooMany,
}

impl Requests {
    pub(super) fn admit(&mut self, key: &IdKey, now: f64) -> Admission {
        let second = (now / 1000.0).floor();
        if second != self.second {
            self.second = second;
            self.count = 0;
        }
        if self.pending.contains(key) {
            return Admission::Duplicate;
        }
        self.count += 1;
        if self.count > REQUESTS_PER_SECOND || self.pending.len() >= OPEN_REQUESTS {
            return Admission::TooMany;
        }
        self.pending.push(key.clone());
        Admission::Run
    }

    pub(super) fn finish(&mut self, key: &IdKey) {
        self.pending.retain(|open| open != key);
    }
}
