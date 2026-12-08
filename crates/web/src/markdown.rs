//! Renders assistant replies and workflow results from Markdown to HTML:
//! GitHub-flavoured Markdown with raw HTML and images shown as text, links
//! limited to what Minarbot can open, and attachment names linked to their
//! files.

mod autolink;
mod blocks;
mod entity;
mod file_chips;
mod files;
mod html;
mod items;
mod legacy;
mod link;
mod marks;
mod mentions;
#[cfg(test)]
mod tests;

pub(crate) use blocks::markdown_blocks;

/// The parts of a parsed URL that link checks read, as the browser's `URL`
/// reports them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ParsedUrl {
    pub href: String,
    pub origin: String,
    pub protocol: String,
    pub username: String,
    pub password: String,
    pub pathname: String,
    pub search: String,
    pub hash: String,
}

/// URL parsing, which the browser does in the app and tests do natively.
pub(crate) trait Urls {
    /// `new URL(input, base)`, or `None` where it throws.
    fn parse(&self, input: &str, base: Option<&str>) -> Option<ParsedUrl>;
    /// `href` with the query parameter `name` set to `value`, as its path and
    /// query.
    fn with_param(&self, href: &str, name: &str, value: &str) -> Option<String>;
}

/// The page a reply renders on: link targets compare with its origin, and
/// result links keep its location.
pub(crate) struct Page<'a> {
    pub origin: &'a str,
    pub href: &'a str,
    pub urls: &'a dyn Urls,
}

/// Renders a reply for the current page. With `files` (the reply's
/// attachments as JSON), links open in the result panel and attachment names
/// link to their files.
pub(crate) fn markdown(text: &str, scope: &str, files: Option<&str>) -> String {
    let (origin, href) = page_location();
    html::render(
        text,
        scope,
        files,
        &Page {
            origin: &origin,
            href: &href,
            urls: &Browser,
        },
    )
}

/// Renders a reply and decorates recognized file links and inline code file
/// mentions with language icons and workspace preview links.
pub(crate) fn markdown_reply(text: &str, scope: &str, files: Option<&str>) -> String {
    let (origin, href) = page_location();
    let page = Page {
        origin: &origin,
        href: &href,
        urls: &Browser,
    };
    let rendered = html::render(text, scope, files, &page);
    file_chips::decorate(&rendered, scope, &page)
}

fn page_location() -> (String, String) {
    let location = web_sys::window().map(|window| window.location());
    let origin = location
        .as_ref()
        .and_then(|location| location.origin().ok())
        .unwrap_or_default();
    let href = location
        .as_ref()
        .and_then(|location| location.href().ok())
        .unwrap_or_default();
    (origin, href)
}

/// The browser's own URL parser.
struct Browser;

impl Urls for Browser {
    fn parse(&self, input: &str, base: Option<&str>) -> Option<ParsedUrl> {
        let url = match base {
            Some(base) => web_sys::Url::new_with_base(input, base),
            None => web_sys::Url::new(input),
        }
        .ok()?;
        Some(ParsedUrl {
            href: url.href(),
            origin: url.origin(),
            protocol: url.protocol(),
            username: url.username(),
            password: url.password(),
            pathname: url.pathname(),
            search: url.search(),
            hash: url.hash(),
        })
    }

    fn with_param(&self, href: &str, name: &str, value: &str) -> Option<String> {
        let url = web_sys::Url::new(href).ok()?;
        url.search_params().set(name, value);
        Some(url.pathname() + &url.search())
    }
}

/// The length JavaScript reports for a string.
fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// JavaScript's `\s`.
fn js_space(character: char) -> bool {
    matches!(
        character,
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

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(js_space)
}
