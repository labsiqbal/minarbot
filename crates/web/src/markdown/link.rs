//! Which Markdown links Minarbot keeps: external pages, workspace routes that
//! open a result, and the conversation's own files.

use super::{entity::decode, utf16_len, Urls};
use serde_json::Value;

/// A result the right panel can open: a workspace file, a page or a computer.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ResultTarget {
    pub view: &'static str,
    pub path: String,
    pub name: String,
    pub agent: Option<String>,
}

impl ResultTarget {
    /// The `result` query value, with the keys in the order the app writes them.
    pub fn json(&self) -> String {
        let mut object = serde_json::Map::new();
        object.insert("view".into(), self.view.into());
        object.insert("path".into(), self.path.clone().into());
        object.insert("name".into(), self.name.clone().into());
        if let Some(agent) = &self.agent {
            object.insert("agent".into(), agent.clone().into());
        }
        Value::Object(object).to_string()
    }
}

/// A link Markdown may render: where it goes, whether it leaves the app, and
/// the result it opens.
#[derive(Debug, PartialEq)]
pub(super) struct LinkTarget {
    pub href: String,
    pub external: bool,
    pub result: Option<ResultTarget>,
}

const SETTINGS: [&str; 19] = [
    "general",
    "appearance",
    "providers",
    "engines",
    "skills",
    "connected-apps",
    "hub",
    "mcp",
    "machines",
    "devices",
    "computer",
    "updates",
    "usage",
    "data",
    "backup",
    "mcp-server",
    "email",
    "vault",
    "craft-anything",
];

/// Whether `value` is a lowercase-or-uppercase hex UUID (8-4-4-4-12).
pub(super) fn is_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Whether the value holds a control character, a space or a backslash.
fn unsafe_chars(value: &str) -> bool {
    value
        .chars()
        .any(|character| character <= ' ' || character == '\u{7f}' || character == '\\')
}

/// Whether `path`'s `/`-separated segments match `pattern`, where `{id}` is
/// any UUID and other segments match ignoring ASCII case.
fn segments(path: &str, pattern: &[&str]) -> bool {
    let mut parts = path.split('/');
    pattern.iter().all(|expected| {
        parts.next().is_some_and(|part| match *expected {
            "{id}" => is_id(part),
            _ => part.eq_ignore_ascii_case(expected),
        })
    }) && parts.next().is_none()
}

/// `URLSearchParams`: `+` is a space, `%XX` bytes decode as UTF-8.
pub(super) fn query_pairs(query: &str) -> Vec<(String, String)> {
    let query = query.strip_prefix('?').unwrap_or(query);
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (form_decode(name), form_decode(value))
        })
        .collect()
}

fn form_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|digit| (*digit as char).to_digit(16))
        };
        match byte {
            b'+' => out.push(b' '),
            b'%' => match (hex(index + 1), hex(index + 2)) {
                (Some(high), Some(low)) => {
                    out.push((high * 16 + low) as u8);
                    index += 2;
                }
                _ => out.push(byte),
            },
            _ => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a location means for links: whether it is a route, and its result.
#[derive(Debug, Default)]
struct Route {
    not_found: bool,
    result: Option<ResultTarget>,
}

fn base_route(location: &str, urls: &dyn Urls) -> Route {
    let mut parts = location.split('?');
    let path = parts.next().unwrap_or_default();
    let query = parts.next().unwrap_or_default();
    let found = Route::default();
    if path == "/" {
        return found;
    }
    if let Some(section) = path.strip_prefix("/settings/") {
        if SETTINGS.contains(&section) {
            let from = query_pairs(query)
                .into_iter()
                .find(|(name, _)| name == "from")
                .map_or_else(|| "/".to_owned(), |(_, value)| value);
            let inner = route(&from, urls);
            return if !from.starts_with("/settings/") && !inner.not_found {
                Route {
                    not_found: false,
                    result: inner.result,
                }
            } else {
                found
            };
        }
    }
    let known = segments(path, &["", "agents", "{id}", "inbox"])
        || segments(path, &["", "agents", "{id}"])
        || segments(path, &["", "agents", "{id}", "conversations", "{id}"])
        || segments(path, &["", "rooms", "{id}"])
        || segments(path, &["", "projects", "{id}"])
        || segments(path, &["", "machines", "{id}", "agents", "{id}"])
        || matches!(path, "/routines" | "/workflows" | "/calendar");
    Route {
        not_found: !known,
        result: None,
    }
}

/// Parses an app location, as the client router does, for its result.
fn route(location: &str, urls: &dyn Urls) -> Route {
    let route = base_route(location, urls);
    let query = location.split('?').nth(1).unwrap_or_default();
    let results = query_pairs(query)
        .into_iter()
        .filter(|(name, _)| name == "result")
        .map(|(_, value)| value)
        .collect::<Vec<_>>();
    match results.as_slice() {
        [] => route,
        [value] => match serde_json::from_str::<Value>(value)
            .ok()
            .and_then(|value| result_target(&value, urls))
        {
            Some(result) => Route {
                result: Some(result),
                ..route
            },
            None => Route {
                not_found: true,
                ..route
            },
        },
        _ => Route {
            not_found: true,
            ..route
        },
    }
}

/// Validates a result the panel may open, normalizing page URLs.
pub(super) fn result_target(value: &Value, urls: &dyn Urls) -> Option<ResultTarget> {
    let object = value.as_object()?;
    let path = object.get("path")?.as_str()?;
    let name = object.get("name")?.as_str()?;
    if utf16_len(path) > 4096 || unsafe_chars(path) || utf16_len(name) > 1024 {
        return None;
    }
    let view = object.get("view").and_then(Value::as_str);
    let target = |view, path: String, agent| ResultTarget {
        view,
        path,
        name: name.to_owned(),
        agent,
    };
    match view {
        Some("file") => {
            let scopes = ["agents", "channels", "threads"]
                .iter()
                .any(|scope| segments(path, &["", "api", scope, "{id}", "panel", "files", "{id}"]));
            (scopes || valid_workspace_preview(path)).then(|| target("file", path.to_owned(), None))
        }
        Some(view @ ("url" | "computer")) => {
            let url = urls.parse(path, None)?;
            if !matches!(url.protocol.as_str(), "http:" | "https:")
                || !url.username.is_empty()
                || !url.password.is_empty()
            {
                return None;
            }
            if view == "url" {
                return Some(target("url", url.href, None));
            }
            match object.get("agent") {
                None => Some(target("computer", url.href, None)),
                Some(Value::String(agent)) if is_id(agent) => {
                    Some(target("computer", url.href, Some(agent.clone())))
                }
                Some(_) => None,
            }
        }
        _ => None,
    }
}

fn valid_workspace_preview(path: &str) -> bool {
    let Some((pathname, query)) = path.split_once('?') else {
        return false;
    };
    let valid_route = ["agents", "channels", "threads"].iter().any(|scope| {
        segments(
            pathname,
            &["", "api", scope, "{id}", "panel", "workspace", "file"],
        )
    });
    if !valid_route {
        return false;
    }
    let pairs = query_pairs(query);
    if pairs.len() != 1 || pairs[0].0 != "path" {
        return false;
    }
    let rel = &pairs[0].1;
    !rel.is_empty()
        && utf16_len(rel) <= 1024
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.bytes().any(|b| b < b' ' || b == 127)
        && !rel.split('/').any(|seg| seg == "..")
}

/// Where a Markdown link may go, or `None` to render only its label. The
/// value is the link's source text, so its character references decode first.
pub(super) fn markdown_link(
    value: &str,
    scope: &str,
    origin: &str,
    urls: &dyn Urls,
) -> Option<LinkTarget> {
    let mut value = decode(value);
    if unsafe_chars(&value) {
        return None;
    }
    let scheme = value.split_once("://").map(|(scheme, _)| scheme);
    if matches!(scheme, Some(scheme) if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
    {
        let url = urls.parse(&value, None)?;
        if !url.username.is_empty() || !url.password.is_empty() {
            return None;
        }
        if url.origin != origin {
            return Some(LinkTarget {
                href: url.href,
                external: true,
                result: None,
            });
        }
        value = format!("{}{}{}", url.pathname, url.search, url.hash);
    }
    if value.starts_with('/') && !value.starts_with("//") {
        let route = route(&value, urls);
        if let (false, Some(result)) = (route.not_found, route.result) {
            return Some(LinkTarget {
                href: value,
                external: false,
                result: Some(result),
            });
        }
    }
    let file = value
        .strip_prefix(scope)
        .and_then(|rest| rest.strip_prefix("/files/"))
        .is_some_and(|id| {
            id.len() == 36
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        });
    if file {
        return Some(LinkTarget {
            href: value,
            external: false,
            result: None,
        });
    }
    if value.strip_prefix("/sites/").is_some_and(site_id) {
        return Some(LinkTarget {
            href: value,
            external: true,
            result: None,
        });
    }
    None
}

/// A published site's lowercase version-4 UUID.
fn site_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    is_id(id)
        && !id.bytes().any(|byte| byte.is_ascii_uppercase())
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

fn is_ipv4_loopback(host: &str) -> bool {
    let mut parts = host.split('.');
    let (Some(a), Some(b), Some(c), Some(d), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    a.parse::<u8>() == Ok(127)
        && b.parse::<u8>().is_ok()
        && c.parse::<u8>().is_ok()
        && d.parse::<u8>().is_ok()
}

/// Whether `href` parses as a credential-free `http:` or `https:` URL pointing
/// at a loopback address (`localhost`, `*.localhost`, `0.0.0.0`, `::1`, or
/// `127.0.0.0/8`).
pub(super) fn is_loopback_http_url(href: &str, urls: &dyn Urls) -> bool {
    let Some(url) = urls.parse(href, None) else {
        return false;
    };
    if !matches!(url.protocol.as_str(), "http:" | "https:")
        || !url.username.is_empty()
        || !url.password.is_empty()
    {
        return false;
    }
    let Some((_, host_port)) = url.origin.split_once("://") else {
        return false;
    };
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return false;
        };
        &rest[..end]
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => host_port,
        }
    };
    let lower = host.to_ascii_lowercase();
    lower == "localhost"
        || lower
            .strip_suffix(".localhost")
            .is_some_and(|sub| !sub.is_empty())
        || lower == "0.0.0.0"
        || lower == "::1"
        || is_ipv4_loopback(&lower)
}
