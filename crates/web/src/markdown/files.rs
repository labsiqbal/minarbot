//! Links in a reply: where each may go, and the reply's attachments, which
//! open in the result panel when the text names or links them.

use super::{
    entity::{decode, escape},
    file_chips::{resolve_workspace_relpath, workspace_file_route},
    link::{is_loopback_http_url, markdown_link, result_target, ResultTarget},
    mentions::Mentions,
    Page,
};
use serde::Deserialize;
use std::collections::BTreeSet;

/// An attachment as the transcript stores it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct File {
    id: String,
    name: String,
    deleted: bool,
    thread: Option<String>,
}

/// The reply's attachments, when it has them, and which the text named.
pub(super) struct Files<'p> {
    /// `None` renders plain links; `Some`, even empty, renders result links.
    files: Option<Vec<File>>,
    mentions: Option<Mentions>,
    mentioned: BTreeSet<String>,
    scope: String,
    page: &'p Page<'p>,
    workspace_connected: bool,
    workspace_root: Option<String>,
}

impl<'p> Files<'p> {
    pub fn new(
        files: Option<&str>,
        scope: &str,
        page: &'p Page<'p>,
        workspace_connected: bool,
        workspace_root: Option<&str>,
    ) -> Self {
        let files = files
            .filter(|raw| !raw.is_empty())
            .map(|raw| serde_json::from_str::<Vec<File>>(raw).unwrap_or_default());
        let mentions = files
            .as_ref()
            .and_then(|files| Mentions::new(files.iter().map(|file| file.name.as_str())));
        Self {
            files,
            mentions,
            mentioned: BTreeSet::new(),
            scope: scope.to_owned(),
            page,
            workspace_connected,
            workspace_root: workspace_root
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }

    fn list(&self) -> &[File] {
        self.files.as_deref().unwrap_or_default()
    }

    fn scope_of(&self, file: &File) -> String {
        scope_of(&self.scope, file)
    }

    fn path(&self, file: &File) -> String {
        format!("{}/files/{}", self.scope_of(file), file.id)
    }

    /// Writes decoded text, linking attachment names outside link labels.
    /// Without attachments, `plain` writes the text instead.
    pub fn prose(
        &mut self,
        text: &str,
        inside_link: bool,
        plain: impl FnOnce() -> String,
    ) -> String {
        if self.files.is_none() {
            return plain();
        }
        let parts = match (&self.mentions, inside_link) {
            (Some(mentions), false) => mentions
                .split(text)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            _ => return escape(text),
        };
        let mut out = String::new();
        for (index, part) in parts.iter().enumerate() {
            let file = (index % 2 == 1)
                .then(|| self.list().iter().position(|file| file.name == *part))
                .flatten();
            match file {
                Some(file) => {
                    let path = self.path(&self.list()[file]);
                    out.push_str(&self.link(&path, &escape(part), Some(file), ""));
                }
                None => out.push_str(&escape(part)),
            }
        }
        out
    }

    /// Writes a Markdown link, which may point at an attachment by its path
    /// or by its name at the end of a relative path.
    pub fn link_token(&mut self, href: &str, label: &str, name: &str) -> String {
        let web = href
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http:"))
            || href
                .get(..6)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"));
        let file = self.list().iter().position(|file| {
            let path = self.path(file);
            markdown_link(href, &self.scope_of(file), self.page.origin, self.page.urls)
                .is_some_and(|target| target.href == path)
                || !web && href.ends_with(&format!("/{}", file.name))
        });
        match file {
            Some(file) => {
                let path = self.path(&self.list()[file]);
                self.link(&path, label, Some(file), name)
            }
            None => self.link(href, label, None, name),
        }
    }

    /// Writes a link to `href` around `label`, or only the label where the
    /// link may not go. With attachments, a plain click opens the link in
    /// the result panel.
    fn link(&mut self, href: &str, label: &str, file: Option<usize>, name: &str) -> String {
        let Self {
            files,
            mentioned,
            scope,
            page,
            workspace_connected,
            workspace_root,
            ..
        } = self;
        let file = file.and_then(|file| files.as_deref()?.get(file));
        if let Some(file) = file {
            mentioned.insert(file.id.clone());
            if file.deleted {
                return format!(
                    "<span class=\"message-muted\" aria-label=\"{} (deleted)\">{label} (deleted)</span>",
                    escape(&file.name)
                );
            }
        }
        let scope = file.map_or_else(|| scope.clone(), |file| scope_of(scope, file));
        let Some(target) = markdown_link(href, &scope, page.origin, page.urls) else {
            if *workspace_connected {
                let decoded_href = decode(href);
                if let Some(rel) =
                    resolve_workspace_relpath(&decoded_href, workspace_root.as_deref())
                {
                    if let Some(route) = workspace_file_route(&scope, &rel, page) {
                        return format!(
                            "<a href=\"{}\" data-minarbot-result title=\"{}\">{label}</a>",
                            escape(&route),
                            escape(&rel),
                        );
                    }
                }
            }
            return label.to_owned();
        };
        if files.is_none() {
            if (*workspace_connected || name != href)
                && target.external
                && is_loopback_http_url(&target.href, page.urls)
            {
                if let Some(url) = page.urls.parse(&target.href, Some(page.origin)) {
                    let candidate = ResultTarget {
                        view: "url",
                        path: url.href,
                        name: target.href.clone(),
                        agent: None,
                    };
                    if let Some(result) = serde_json::from_str(&candidate.json())
                        .ok()
                        .and_then(|value| result_target(&value, page.urls))
                    {
                        if let Some(route) =
                            page.urls.with_param(page.href, "result", &result.json())
                        {
                            let href = escape(&target.href);
                            let route = escape(&route);
                            return format!(
                                "<a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\" data-minarbot-result=\"{route}\" title=\"{href}\">{label}</a>"
                            );
                        }
                    }
                }
            }
            let attributes = if target.external {
                " target=\"_blank\" rel=\"noopener noreferrer\""
            } else if target.result.is_some() {
                ""
            } else {
                " download"
            };
            return format!(
                "<a href=\"{}\"{attributes}>{label}</a>",
                escape(&target.href)
            );
        }
        let candidate = match target.result.clone() {
            Some(result) => result,
            None if target.external => {
                let Some(url) = page.urls.parse(&target.href, Some(page.origin)) else {
                    return label.to_owned();
                };
                ResultTarget {
                    view: "url",
                    path: url.href,
                    name: target.href.clone(),
                    agent: None,
                }
            }
            None => {
                let name = file.map_or_else(
                    || if name.is_empty() { "File" } else { name },
                    |file| &file.name,
                );
                let path = target.href.replacen("/files/", "/panel/files/", 1);
                ResultTarget {
                    view: "file",
                    path,
                    name: name.to_owned(),
                    agent: None,
                }
            }
        };
        let result = serde_json::from_str(&candidate.json())
            .ok()
            .and_then(|value| result_target(&value, page.urls));
        let Some(result) = result else {
            return label.to_owned();
        };
        let Some(route) = page.urls.with_param(page.href, "result", &result.json()) else {
            return label.to_owned();
        };
        let href = escape(&target.href);
        let route = escape(&route);
        if target.external {
            // The link goes to the site itself, so every way the browser
            // opens a link elsewhere (Ctrl/Cmd+click, middle-click, the
            // context menu, copying its address) reaches the site. A plain
            // click previews it in the result panel through the route kept
            // here.
            return format!(
                "<a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\" data-minarbot-result=\"{route}\" title=\"{href}\">{label}</a>"
            );
        }
        format!("<a href=\"{route}\" data-minarbot-result title=\"{href}\">{label}</a>")
    }

    /// Links to the attachments the text never named, in one paragraph.
    pub fn remainder(&mut self) -> String {
        let unmentioned = (0..self.list().len())
            .filter(|index| !self.mentioned.contains(&self.list()[*index].id))
            .collect::<Vec<_>>();
        let links = unmentioned
            .into_iter()
            .map(|index| {
                let file = &self.list()[index];
                let (path, label) = (self.path(file), escape(&file.name));
                self.link(&path, &label, Some(index), "")
            })
            .collect::<Vec<_>>();
        if links.is_empty() {
            String::new()
        } else {
            format!("<p>{}</p>", links.join(", "))
        }
    }
}

/// Where a file's links resolve: its thread, or the reply's scope.
fn scope_of(scope: &str, file: &File) -> String {
    match file.thread.as_deref().filter(|thread| !thread.is_empty()) {
        Some(thread) => format!("/api/threads/{thread}"),
        None => scope.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{html, ParsedUrl, Urls};

    struct Native;

    impl Urls for Native {
        fn parse(&self, input: &str, base: Option<&str>) -> Option<ParsedUrl> {
            let url = match base {
                Some(base) => url::Url::parse(base).ok()?.join(input).ok()?,
                None => url::Url::parse(input).ok()?,
            };
            let empty_or = |value: Option<&str>, prefix: &str| {
                value
                    .filter(|value| !value.is_empty())
                    .map_or_else(String::new, |value| format!("{prefix}{value}"))
            };
            Some(ParsedUrl {
                href: url.as_str().to_owned(),
                origin: url.origin().ascii_serialization(),
                protocol: format!("{}:", url.scheme()),
                username: url.username().to_owned(),
                password: url.password().unwrap_or_default().to_owned(),
                pathname: url.path().to_owned(),
                search: empty_or(url.query(), "?"),
                hash: empty_or(url.fragment(), "#"),
            })
        }

        fn with_param(&self, href: &str, name: &str, value: &str) -> Option<String> {
            let mut url = url::Url::parse(href).ok()?;
            let mut pairs = url.query_pairs().into_owned().collect::<Vec<_>>();
            match pairs.iter().position(|(key, _)| key == name) {
                Some(first) => {
                    pairs[first].1 = value.to_owned();
                    let mut index = 0;
                    pairs.retain(|(key, _)| {
                        index += 1;
                        index - 1 == first || key != name
                    });
                }
                None => pairs.push((name.to_owned(), value.to_owned())),
            }
            url.query_pairs_mut().clear().extend_pairs(pairs);
            Some(format!(
                "{}?{}",
                url.path(),
                url.query().unwrap_or_default()
            ))
        }
    }

    #[test]
    fn loopback_links_emit_browser_result_route_without_attachments() {
        let page = Page {
            origin: "https://nuc.tailcf7779.ts.net",
            href: "https://nuc.tailcf7779.ts.net/agents/00000000-0000-4000-8000-0000000000a1",
            urls: &Native,
        };
        let scope = "/api/agents/00000000-0000-4000-8000-0000000000a1";

        assert!(is_loopback_http_url("http://localhost:3000", &Native));
        assert!(is_loopback_http_url("http://app.localhost:5173/", &Native));
        assert!(is_loopback_http_url("http://127.0.0.1:8000/docs", &Native));
        assert!(is_loopback_http_url("http://[::1]:8080/api", &Native));
        assert!(is_loopback_http_url("http://0.0.0.0:4000", &Native));
        assert!(!is_loopback_http_url("https://example.com", &Native));
        assert!(!is_loopback_http_url("https://127.example.com", &Native));
        assert!(!is_loopback_http_url("http://user@localhost:3000", &Native));

        let loopback_html = html::render_with_workspace(
            "Open [Preview app](http://localhost:3000) or [API](http://127.0.0.1:8000/docs).",
            scope,
            None,
            &page,
            true,
            None,
        );
        assert!(
            loopback_html.contains("data-minarbot-result="),
            "{loopback_html}"
        );
        assert!(
            loopback_html.contains("view%22%3A%22url"),
            "{loopback_html}"
        );
        assert!(
            loopback_html.contains("localhost%3A3000"),
            "{loopback_html}"
        );
        assert!(
            loopback_html.contains("127.0.0.1%3A8000%2Fdocs"),
            "{loopback_html}"
        );

        let external_html = html::render_with_workspace(
            "Read [Example](https://example.com).",
            scope,
            None,
            &page,
            true,
            None,
        );
        assert!(
            !external_html.contains("data-minarbot-result"),
            "{external_html}"
        );
        assert!(
            external_html.contains(
                "<a href=\"https://example.com/\" target=\"_blank\" rel=\"noopener noreferrer\">Example</a>"
            ),
            "{external_html}"
        );
    }
}
