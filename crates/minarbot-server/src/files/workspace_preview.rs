//! Workspace HTML preview bundler: inlines local workspace stylesheets, CSS
//! `url(...)` assets, scripts, images, and media into a self-contained HTML
//! document served under a zero-network sandbox CSP.

use super::*;
use axum::{http::HeaderValue, response::IntoResponse};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::path::Path;

pub const MAX_HTML_BYTES: usize = 512 * 1024;
pub const MAX_ASSET_BYTES: usize = 512 * 1024;
pub const MAX_INLINED_BUDGET: usize = 2 * 1024 * 1024;

pub const WORKSPACE_PREVIEW_CSP: &str = "default-src 'none'; style-src 'unsafe-inline' data:; script-src 'unsafe-inline' data: blob:; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox allow-scripts; frame-ancestors 'self'";

#[derive(Debug)]
struct ParsedAttr {
    name: String,
    value: Option<String>,
    /// Byte span inside the opening tag covering the attribute's value token
    /// (including surrounding quotes if quoted).
    value_span: Option<(usize, usize)>,
}

fn parent_dir(relative_path: &str) -> &str {
    let trimmed = relative_path.trim_matches('/');
    match trimmed.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn percent_decode(input: &str) -> Option<String> {
    if !input.contains('%') {
        return Some(input.to_owned());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn has_uri_scheme(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
            return false;
        }
    }
    false
}

/// Resolves a workspace-local relative asset path against `base_dir` (which is
/// itself relative to `workspace_root`). Normalizes `.` segments and strictly
/// rejects `..`, absolute `/` paths, `//`, URI schemes (`http:`, `https:`,
/// `data:`, `javascript:`, etc.), backslashes, and control characters.
pub(crate) fn resolve_workspace_path(base_dir: &str, raw_ref: &str) -> Option<String> {
    let unescaped = raw_ref.trim().replace("&amp;", "&");
    if unescaped.is_empty()
        || unescaped.starts_with('#')
        || unescaped.starts_with('?')
        || unescaped.starts_with('/')
        || unescaped.starts_with('\\')
        || has_uri_scheme(&unescaped)
    {
        return None;
    }
    let without_hash = unescaped.split('#').next().unwrap_or("");
    let without_query = without_hash.split('?').next().unwrap_or("").trim();
    if without_query.is_empty() {
        return None;
    }
    let decoded = percent_decode(without_query)?;
    if decoded.starts_with('/')
        || decoded.starts_with('\\')
        || decoded
            .chars()
            .any(|c| c <= '\x1f' || c == '\x7f' || c == '\\')
        || has_uri_scheme(&decoded)
    {
        return None;
    }

    let mut segments = Vec::new();
    if !base_dir.is_empty() {
        for seg in base_dir.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return None;
            }
            segments.push(seg.to_owned());
        }
    }
    for seg in decoded.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        segments.push(seg.to_owned());
    }
    if segments.is_empty() {
        return None;
    }
    let joined = segments.join("/");
    (joined.encode_utf16().count() <= 2048).then_some(joined)
}

fn asset_mime(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "ico" => Some("image/x-icon"),
        "avif" => Some("image/avif"),
        "woff2" => Some("font/woff2"),
        "woff" => Some("font/woff"),
        "ttf" => Some("font/ttf"),
        "wav" => Some("audio/wav"),
        "mp3" => Some("audio/mpeg"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}

fn is_script_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("js") || e.eq_ignore_ascii_case("mjs"))
}

fn load_asset(
    workspace_root: &Path,
    resolved_rel: &str,
    used_budget: &mut usize,
) -> Option<Vec<u8>> {
    let (_, bytes) =
        workspace::download_bounded(workspace_root, resolved_rel, MAX_ASSET_BYTES).ok()?;
    if used_budget.saturating_add(bytes.len()) > MAX_INLINED_BUDGET {
        return None;
    }
    *used_budget += bytes.len();
    Some(bytes)
}

fn escape_closing_style_tag(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    let mut i = 0;
    while i + 7 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && css
                .get(i + 2..i + 7)
                .is_some_and(|s| s.eq_ignore_ascii_case("style"))
        {
            out.push_str(&css[last..i]);
            out.push_str("<\\/");
            out.push_str(&css[i + 2..i + 7]);
            i += 7;
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&css[last..]);
    out
}

/// Rewrites local workspace `url(...)` references inside a CSS stylesheet or
/// `<style>` block to `url("data:<mime>;base64,...")`.
fn rewrite_css_urls(
    workspace_root: &Path,
    css_dir: &str,
    css: &str,
    used_budget: &mut usize,
) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        // Skip CSS comments `/* ... */`.
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // Skip quoted strings outside `url(...)`.
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        let preceded_by_ident =
            i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'-' | b'_'));
        if !preceded_by_ident
            && i + 4 <= bytes.len()
            && bytes[i..i + 3].eq_ignore_ascii_case(b"url")
            && bytes[i + 3] == b'('
        {
            let fn_start = i;
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let (raw_arg, close_paren) =
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    let mut k = val_start;
                    while k < bytes.len() && bytes[k] != quote {
                        if bytes[k] == b'\\' {
                            k = (k + 2).min(bytes.len());
                        } else {
                            k += 1;
                        }
                    }
                    if k >= bytes.len() {
                        break;
                    }
                    let val_end = k;
                    k += 1;
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < bytes.len() && bytes[k] == b')' {
                        (css.get(val_start..val_end), Some(k))
                    } else {
                        (None, None)
                    }
                } else {
                    let val_start = j;
                    let mut k = val_start;
                    while k < bytes.len() && bytes[k] != b')' {
                        k += 1;
                    }
                    if k < bytes.len() && bytes[k] == b')' {
                        (css.get(val_start..k).map(str::trim), Some(k))
                    } else {
                        (None, None)
                    }
                };

            if let (Some(arg), Some(end_idx)) = (raw_arg, close_paren) {
                if let Some(resolved) = resolve_workspace_path(css_dir, arg) {
                    if let Some(mime) = asset_mime(&resolved) {
                        if let Some(asset_bytes) =
                            load_asset(workspace_root, &resolved, used_budget)
                        {
                            out.push_str(&css[last..fn_start]);
                            out.push_str("url(\"data:");
                            out.push_str(mime);
                            out.push_str(";base64,");
                            out.push_str(&STANDARD.encode(&asset_bytes));
                            out.push_str("\")");
                            i = end_idx + 1;
                            last = i;
                            continue;
                        }
                    }
                }
                i = end_idx + 1;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&css[last..]);
    out
}

/// Finds the end index (inclusive `>`) of an opening HTML tag starting at
/// `start` (`bytes[start] == b'<'`), respecting quoted attribute strings.
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    let mut quote = 0u8;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds a case-insensitive closing tag `</tag_name...>` starting at or after
/// `from`, returning `(close_tag_start, close_tag_after_gt)`.
fn find_closing_tag(html: &str, from: usize, tag_name: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let tlen = tag_name.len();
    let mut i = from;
    while i + 2 + tlen < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tlen].eq_ignore_ascii_case(tag_name.as_bytes())
        {
            let mut j = i + 2 + tlen;
            if j < bytes.len() && (bytes[j] == b'>' || bytes[j].is_ascii_whitespace()) {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'>' {
                    return Some((i, j + 1));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_opening_tag(tag_raw: &str) -> Option<(String, Vec<ParsedAttr>, bool)> {
    let bytes = tag_raw.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'<' || bytes[bytes.len() - 1] != b'>' {
        return None;
    }
    let mut i = 1;
    if !bytes[i].is_ascii_alphabetic() {
        return None;
    }
    while i < bytes.len() - 1 && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
        i += 1;
    }
    let tag_name = tag_raw[1..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let end = bytes.len() - 1;
    let mut self_closing = false;

    while i < end {
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end {
            break;
        }
        if bytes[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }
        let name_start = i;
        while i < end && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'/' | b'>')
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let attr_name = tag_raw[name_start..i].to_ascii_lowercase();
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < end && bytes[i] == b'=' {
            i += 1;
            while i < end && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < end && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                let token_start = i;
                i += 1;
                let val_start = i;
                while i < end && bytes[i] != quote {
                    i += 1;
                }
                let val = tag_raw[val_start..i].to_owned();
                if i < end && bytes[i] == quote {
                    i += 1;
                }
                let token_end = i;
                attrs.push(ParsedAttr {
                    name: attr_name,
                    value: Some(val),
                    value_span: Some((token_start, token_end)),
                });
            } else {
                let token_start = i;
                while i < end && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    if bytes[i] == b'/' && i + 1 == end {
                        break;
                    }
                    i += 1;
                }
                let token_end = i;
                attrs.push(ParsedAttr {
                    name: attr_name,
                    value: Some(tag_raw[token_start..token_end].to_owned()),
                    value_span: Some((token_start, token_end)),
                });
            }
        } else {
            attrs.push(ParsedAttr {
                name: attr_name,
                value: None,
                value_span: None,
            });
        }
    }
    Some((tag_name, attrs, self_closing))
}

fn find_attr<'a>(attrs: &'a [ParsedAttr], name: &str) -> Option<&'a ParsedAttr> {
    attrs.iter().find(|a| a.name == name)
}

fn replace_attr_value(tag_raw: &str, span: (usize, usize), new_value: &str) -> String {
    let mut out = String::with_capacity(tag_raw.len() + new_value.len() + 2);
    out.push_str(&tag_raw[..span.0]);
    out.push('"');
    out.push_str(new_value);
    out.push('"');
    out.push_str(&tag_raw[span.1..]);
    out
}

/// Validates and bundles a workspace `.html` / `.htm` file, inlining workspace-
/// relative CSS stylesheets, CSS `url(...)` assets, JS scripts (`data:` URLs
/// preserving `defer` and `type="module"`), and `<img>` / `<source>` media.
pub fn bundle(
    workspace_root: &Path,
    relative_path: &str,
    name: &str,
    bytes: &[u8],
) -> Result<String> {
    let lower_name = name.to_ascii_lowercase();
    if !lower_name.ends_with(".html") && !lower_name.ends_with(".htm") {
        return Err(error(
            415,
            "Visual preview only supports .html or .htm files.",
        ));
    }
    if bytes.len() > MAX_HTML_BYTES {
        return Err(error(413, "HTML preview limit is 512 KiB."));
    }
    let html = std::str::from_utf8(bytes)
        .map_err(|_| error(415, "HTML file must use UTF-8."))?
        .trim_start_matches('\u{feff}');

    let html_dir = parent_dir(relative_path);
    let mut used_budget = 0usize;
    let raw_bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() + 4096);
    let mut last = 0usize;
    let mut i = 0usize;

    while i < raw_bytes.len() {
        // Skip HTML comments `<!-- ... -->` verbatim.
        if raw_bytes[i..].starts_with(b"<!--") {
            if let Some(rel_end) = html[i + 4..].find("-->") {
                i = i + 4 + rel_end + 3;
                continue;
            } else {
                break;
            }
        }
        if raw_bytes[i] != b'<'
            || i + 1 >= raw_bytes.len()
            || !raw_bytes[i + 1].is_ascii_alphabetic()
        {
            i += 1;
            continue;
        }
        let Some(tag_end) = find_tag_end(html, i) else {
            break;
        };
        let tag_raw = &html[i..=tag_end];
        let Some((tag_name, attrs, self_closing)) = parse_opening_tag(tag_raw) else {
            i = tag_end + 1;
            continue;
        };

        match tag_name.as_str() {
            "link" => {
                let is_stylesheet = find_attr(&attrs, "rel")
                    .and_then(|a| a.value.as_deref())
                    .is_some_and(|rel| {
                        let tokens: Vec<_> = rel.split_ascii_whitespace().collect();
                        tokens.iter().any(|t| t.eq_ignore_ascii_case("stylesheet"))
                            && !tokens.iter().any(|t| {
                                t.eq_ignore_ascii_case("preload")
                                    || t.eq_ignore_ascii_case("alternate")
                            })
                    });
                if is_stylesheet {
                    if let Some(href) = find_attr(&attrs, "href").and_then(|a| a.value.as_deref()) {
                        if let Some(css_rel) = resolve_workspace_path(html_dir, href) {
                            if let Some(css_bytes) =
                                load_asset(workspace_root, &css_rel, &mut used_budget)
                            {
                                if let Ok(css_str) = std::str::from_utf8(&css_bytes) {
                                    let css_clean = css_str.trim_start_matches('\u{feff}');
                                    let css_dir = parent_dir(&css_rel);
                                    let rewritten = rewrite_css_urls(
                                        workspace_root,
                                        css_dir,
                                        css_clean,
                                        &mut used_budget,
                                    );
                                    let safe_css = escape_closing_style_tag(&rewritten);
                                    out.push_str(&html[last..i]);
                                    out.push_str("<style>\n");
                                    out.push_str(&safe_css);
                                    out.push_str("\n</style>");
                                    i = tag_end + 1;
                                    last = i;
                                    continue;
                                }
                            }
                        }
                    }
                }
                i = tag_end + 1;
            }
            "style" if !self_closing => {
                if let Some((close_start, close_after)) =
                    find_closing_tag(html, tag_end + 1, "style")
                {
                    let css_body = &html[tag_end + 1..close_start];
                    let rewritten =
                        rewrite_css_urls(workspace_root, html_dir, css_body, &mut used_budget);
                    let safe_css = escape_closing_style_tag(&rewritten);
                    out.push_str(&html[last..=tag_end]);
                    out.push_str(&safe_css);
                    out.push_str(&html[close_start..close_after]);
                    i = close_after;
                    last = i;
                    continue;
                }
                i = tag_end + 1;
            }
            "script" => {
                if let Some(src_attr) = find_attr(&attrs, "src") {
                    if let (Some(src_val), Some(span)) =
                        (src_attr.value.as_deref(), src_attr.value_span)
                    {
                        if let Some(js_rel) = resolve_workspace_path(html_dir, src_val) {
                            if is_script_path(&js_rel) {
                                if let Some(js_bytes) =
                                    load_asset(workspace_root, &js_rel, &mut used_budget)
                                {
                                    let data_url = format!(
                                        "data:text/javascript;base64,{}",
                                        STANDARD.encode(&js_bytes)
                                    );
                                    let replaced_tag = replace_attr_value(tag_raw, span, &data_url);
                                    out.push_str(&html[last..i]);
                                    out.push_str(&replaced_tag);
                                    last = tag_end + 1;
                                }
                            }
                        }
                    }
                }
                if !self_closing {
                    if let Some((_, close_after)) = find_closing_tag(html, tag_end + 1, "script") {
                        i = close_after;
                        continue;
                    }
                }
                i = tag_end + 1;
            }
            "img" | "source" => {
                if let Some(src_attr) = find_attr(&attrs, "src") {
                    if let (Some(src_val), Some(span)) =
                        (src_attr.value.as_deref(), src_attr.value_span)
                    {
                        if let Some(asset_rel) = resolve_workspace_path(html_dir, src_val) {
                            if let Some(mime) = asset_mime(&asset_rel) {
                                if let Some(asset_bytes) =
                                    load_asset(workspace_root, &asset_rel, &mut used_budget)
                                {
                                    let data_url = format!(
                                        "data:{mime};base64,{}",
                                        STANDARD.encode(&asset_bytes)
                                    );
                                    let replaced_tag = replace_attr_value(tag_raw, span, &data_url);
                                    out.push_str(&html[last..i]);
                                    out.push_str(&replaced_tag);
                                    i = tag_end + 1;
                                    last = i;
                                    continue;
                                }
                            }
                        }
                    }
                }
                i = tag_end + 1;
            }
            _ => {
                i = tag_end + 1;
            }
        }
    }

    out.push_str(&html[last..]);
    Ok(out)
}

/// Serves a bundled workspace HTML preview with `text/html; charset=utf-8` (no
/// `Content-Disposition` attachment) and a zero-network sandbox CSP header.
pub fn render(bundled_html: String) -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        bundled_html,
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(WORKSPACE_PREVIEW_CSP),
    );
    response
}

#[cfg(test)]
#[path = "workspace_preview_tests.rs"]
mod tests;
