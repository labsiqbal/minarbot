//! Post-processes rendered Markdown HTML to add language-colored icons to file
//! links and safe inline file mentions (outside `<pre>` and existing `<a>` tags).

use super::{
    entity::{decode, escape},
    link::{is_id, result_target, ResultTarget},
    Page,
};

struct LangIcon {
    class: &'static str,
    paths: &'static str,
}

const RUST_PATHS: &str = r#"<circle cx="8" cy="8" r="4.5"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M12.6 3.4l-1.4 1.4M4.8 11.2l-1.4 1.4"/>"#;
const BRACES_PATHS: &str = r#"<path d="M5.5 3C4.2 3 4 3.8 4 4.8v1.7c0 .8-.5 1.3-1.2 1.5.7.2 1.2.7 1.2 1.5v1.7c0 1 .2 1.8 1.5 1.8"/><path d="M10.5 3c1.3 0 1.5.8 1.5 1.8v1.7c0 .8.5 1.3 1.2 1.5-.7.2-1.2.7-1.2 1.5v1.7c0 1-.2 1.8-1.5 1.8"/>"#;
const CODE_PATHS: &str = r#"<path d="M5.5 4.5L2 8l3.5 3.5M10.5 4.5L14 8l-3.5 3.5M9 3.5L7 12.5"/>"#;
const DOC_PATHS: &str = r#"<path d="M4 2.5h5.5L12.5 5.5v8a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-10a1 1 0 0 1 1-1z"/><path d="M9.5 2.5v3h3"/><path d="M5.5 8.5h5M5.5 11h3.5"/>"#;
const TERMINAL_PATHS: &str = r#"<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M4.8 6.5L7 8.2 4.8 10M8.5 10h2.7"/>"#;
const FILE_PATHS: &str = r#"<path d="M4 2.5h5.5L12.5 5.5v8a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-10a1 1 0 0 1 1-1z"/><path d="M9.5 2.5v3h3"/>"#;

fn icon_span(icon: &LangIcon) -> String {
    format!(
        "<span class=\"file-chip__icon file-chip__icon--{}\" aria-hidden=\"true\"><svg viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{}</svg></span>",
        icon.class, icon.paths
    )
}

/// Decorates file links and safe inline file mentions with compact language icons.
#[cfg(test)]
pub(super) fn decorate(html: &str, scope: &str, page: &Page) -> String {
    decorate_with_workspace(html, scope, page, true)
}

/// Decorates file links and safe inline file mentions with compact language
/// icons, emitting clickable workspace links only when `workspace_connected` is
/// true.
pub(super) fn decorate_with_workspace(
    html: &str,
    scope: &str,
    page: &Page,
    workspace_connected: bool,
) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    let mut rest = html;
    let mut pre_depth = 0usize;
    let mut a_depth = 0usize;

    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        rest = &rest[lt..];
        let Some(gt) = rest.find('>') else {
            out.push_str(rest);
            return out;
        };
        let tag = &rest[..=gt];
        let tag_name = tag_name(tag);

        if tag.starts_with("</") {
            if tag_name == "pre" {
                pre_depth = pre_depth.saturating_sub(1);
            } else if tag_name == "a" {
                a_depth = a_depth.saturating_sub(1);
            }
            out.push_str(tag);
            rest = &rest[gt + 1..];
            continue;
        }

        if tag_name == "pre" {
            pre_depth += 1;
            out.push_str(tag);
            rest = &rest[gt + 1..];
            continue;
        }

        if tag_name == "a" {
            if let Some(decorated) = try_decorate_anchor(tag, &rest[gt + 1..]) {
                out.push_str(&decorated.html);
                rest = decorated.after;
                continue;
            }
            if !tag.ends_with("/>") {
                a_depth += 1;
            }
            out.push_str(tag);
            rest = &rest[gt + 1..];
            continue;
        }

        if tag_name == "code" && pre_depth == 0 && a_depth == 0 {
            if let Some(close) = rest[gt + 1..].find("</code>") {
                let inner = &rest[gt + 1..gt + 1 + close];
                if !inner.contains('<') {
                    if let Some(chip) = try_chip_from_code(inner, scope, page, workspace_connected)
                    {
                        out.push_str(&chip);
                        rest = &rest[gt + 1 + close + "</code>".len()..];
                        continue;
                    }
                }
            }
        }

        out.push_str(tag);
        rest = &rest[gt + 1..];
    }
    out.push_str(rest);
    out
}

struct DecoratedAnchor<'a> {
    html: String,
    after: &'a str,
}

fn try_decorate_anchor<'a>(open_tag: &str, after_open: &'a str) -> Option<DecoratedAnchor<'a>> {
    if !open_tag.contains("data-minarbot-result") || open_tag.contains("target=\"_blank\"") {
        return None;
    }
    let close = after_open.find("</a>")?;
    let inner = &after_open[..close];
    if inner.contains('<') {
        return None;
    }
    let label = decode(inner);
    let title = attr_value(open_tag, "title").map(|v| decode(&v));
    let candidate = title
        .as_deref()
        .filter(|t| !t.is_empty() && classify_token(t).is_some())
        .or_else(|| {
            let trimmed = label.trim();
            classify_token(trimmed).map(|_| trimmed)
        })?;
    let icon = classify_token(candidate)?;
    let updated_tag = add_class(open_tag, "file-chip");
    let html = format!(
        "{updated_tag}{}<span class=\"file-chip__name\">{inner}</span></a>",
        icon_span(&icon)
    );
    Some(DecoratedAnchor {
        html,
        after: &after_open[close + "</a>".len()..],
    })
}

fn try_chip_from_code(
    inner_html: &str,
    scope: &str,
    page: &Page,
    workspace_connected: bool,
) -> Option<String> {
    let decoded = decode(inner_html);
    let (token, _line_suffix) = split_line_suffix(&decoded);
    let icon = classify_token(token)?;

    if workspace_connected && is_safe_workspace_relpath(token) && is_valid_scope(scope) {
        let panel_path = format!(
            "{scope}/panel/workspace/file?path={}",
            encode_query_component(token)
        );
        let candidate = ResultTarget {
            view: "file",
            path: panel_path,
            name: token.to_owned(),
            agent: None,
        };
        if let Some(route) = serde_json::from_str(&candidate.json())
            .ok()
            .and_then(|value| result_target(&value, page.urls))
            .and_then(|result| page.urls.with_param(page.href, "result", &result.json()))
        {
            return Some(format!(
                "<a class=\"file-chip\" href=\"{}\" data-minarbot-result title=\"{}\">{}<span class=\"file-chip__name\">{inner_html}</span></a>",
                escape(&route),
                escape(token),
                icon_span(&icon),
            ));
        }
    }

    Some(format!(
        "<span class=\"file-chip file-chip--inline\" title=\"{}\">{}<span class=\"file-chip__name\">{inner_html}</span></span>",
        escape(token),
        icon_span(&icon),
    ))
}

fn split_line_suffix(token: &str) -> (&str, Option<&str>) {
    let Some((head, tail)) = token.rsplit_once(':') else {
        return (token, None);
    };
    let valid_line = !tail.is_empty()
        && tail.split('-').enumerate().all(|(idx, part)| {
            idx < 2 && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
        });
    if valid_line && !head.is_empty() {
        (head, Some(tail))
    } else {
        (token, None)
    }
}

fn classify_token(token: &str) -> Option<LangIcon> {
    if token.is_empty()
        || token.len() > 260
        || token.starts_with('-')
        || token.contains("://")
        || token.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    ';' | '|' | '&' | '$' | '=' | '(' | ')' | '<' | '>' | '"' | '\'' | '*' | '?'
                )
        })
    {
        return None;
    }
    let trimmed = token.trim_end_matches('/');
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    if matches!(
        base,
        "Cargo.toml" | "Cargo.lock" | "package.json" | "tsconfig.json" | "Dockerfile" | "Makefile"
    ) {
        return Some(icon_for_name(base));
    }
    let (_, ext) = base.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "rs" => Some(LangIcon {
            class: "rust",
            paths: RUST_PATHS,
        }),
        "css" | "scss" => Some(LangIcon {
            class: "css",
            paths: BRACES_PATHS,
        }),
        "ts" | "tsx" => Some(LangIcon {
            class: "ts",
            paths: CODE_PATHS,
        }),
        "js" | "jsx" | "mjs" | "cjs" | "json" => Some(LangIcon {
            class: "js",
            paths: BRACES_PATHS,
        }),
        "md" | "mdx" | "txt" => Some(LangIcon {
            class: "md",
            paths: DOC_PATHS,
        }),
        "toml" | "yaml" | "yml" | "lock" => Some(LangIcon {
            class: "config",
            paths: BRACES_PATHS,
        }),
        "html" | "htm" | "svg" | "xml" => Some(LangIcon {
            class: "html",
            paths: CODE_PATHS,
        }),
        "sql" => Some(LangIcon {
            class: "sql",
            paths: DOC_PATHS,
        }),
        "py" => Some(LangIcon {
            class: "py",
            paths: CODE_PATHS,
        }),
        "go" => Some(LangIcon {
            class: "go",
            paths: CODE_PATHS,
        }),
        "sh" | "bash" | "zsh" => Some(LangIcon {
            class: "shell",
            paths: TERMINAL_PATHS,
        }),
        "png" | "jpg" | "jpeg" | "webp" | "pdf" | "csv" => Some(LangIcon {
            class: "file",
            paths: FILE_PATHS,
        }),
        _ => None,
    }
}

fn icon_for_name(base: &str) -> LangIcon {
    match base {
        "Cargo.toml" | "Cargo.lock" => LangIcon {
            class: "config",
            paths: BRACES_PATHS,
        },
        "package.json" | "tsconfig.json" => LangIcon {
            class: "js",
            paths: BRACES_PATHS,
        },
        _ => LangIcon {
            class: "shell",
            paths: TERMINAL_PATHS,
        },
    }
}

fn is_safe_workspace_relpath(token: &str) -> bool {
    token.contains('/')
        && !token.starts_with('/')
        && !token.contains('\\')
        && !token
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn is_valid_scope(scope: &str) -> bool {
    let parts: Vec<_> = scope.split('/').collect();
    matches!(
        parts.as_slice(),
        ["", "api", "agents" | "channels" | "threads", id] if is_id(id)
    )
}

fn encode_query_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('<')
        .trim_start_matches('/')
        .split([' ', '\t', '\n', '\r', '>', '/'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let pattern = format!("{name}=\"");
    let start = tag.find(&pattern)? + pattern.len();
    let end = tag[start..].find('"')?;
    Some(tag[start..start + end].to_owned())
}

fn add_class(open_tag: &str, class: &str) -> String {
    if let Some(pos) = open_tag.find("class=\"") {
        let after = pos + "class=\"".len();
        if let Some(end) = open_tag[after..].find('"') {
            let existing = &open_tag[after..after + end];
            if existing.split_whitespace().any(|c| c == class) {
                return open_tag.to_owned();
            }
            return format!(
                "{}{} {}{}",
                &open_tag[..after],
                existing,
                class,
                &open_tag[after + end..]
            );
        }
    }
    if let Some(gt) = open_tag.rfind('>') {
        format!(
            "{} class=\"{class}\">",
            open_tag[..gt].trim_end_matches(' ')
        )
    } else {
        open_tag.to_owned()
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
            Some(ParsedUrl {
                href: url.as_str().to_owned(),
                origin: url.origin().ascii_serialization(),
                protocol: format!("{}:", url.scheme()),
                username: url.username().to_owned(),
                password: url.password().unwrap_or_default().to_owned(),
                pathname: url.path().to_owned(),
                search: url.query().map_or_else(String::new, |q| format!("?{q}")),
                hash: url.fragment().map_or_else(String::new, |h| format!("#{h}")),
            })
        }

        fn with_param(&self, href: &str, name: &str, value: &str) -> Option<String> {
            let mut url = url::Url::parse(href).ok()?;
            let mut pairs = url.query_pairs().into_owned().collect::<Vec<_>>();
            pairs.retain(|(k, _)| k != name);
            pairs.push((name.to_owned(), value.to_owned()));
            url.query_pairs_mut().clear().extend_pairs(pairs);
            Some(format!(
                "{}?{}",
                url.path(),
                url.query().unwrap_or_default()
            ))
        }
    }

    fn page() -> Page<'static> {
        Page {
            origin: "https://minarbot.local",
            href: "https://minarbot.local/agents/00000000-0000-4000-8000-0000000000a1",
            urls: &Native,
        }
    }

    #[test]
    fn decorates_bare_file_mentions_and_leaves_commands_plain() {
        let scope = "/api/agents/00000000-0000-4000-8000-0000000000a1";
        let page = page();
        let rendered = html::render(
            "Updated `vnc.rs` and `computer-viewer.css`, then ran `cargo fmt --check` and visited `example.com`.",
            scope,
            None,
            &page,
        );
        let out = decorate(&rendered, scope, &page);
        assert!(out.contains("file-chip file-chip--inline"));
        assert!(out.contains("file-chip__icon--rust"));
        assert!(out.contains("file-chip__icon--css"));
        assert!(out.contains("<span class=\"file-chip__name\">vnc.rs</span>"));
        assert!(out.contains("<code>cargo fmt --check</code>"));
        assert!(out.contains("<code>example.com</code>"));
    }

    #[test]
    fn turns_relative_workspace_paths_into_clickable_panel_links() {
        let scope = "/api/agents/00000000-0000-4000-8000-0000000000a1";
        let page = page();
        let rendered = html::render(
            "Check `crates/web/src/conversation/turn.rs:42` and skip `../secret.rs`.",
            scope,
            None,
            &page,
        );
        let out = decorate(&rendered, scope, &page);
        assert!(out.contains("<a class=\"file-chip\""));
        assert!(out.contains("data-minarbot-result"));
        assert!(out.contains("panel%2Fworkspace%2Ffile%3Fpath%3Dcrates%252Fweb%252Fsrc%252Fconversation%252Fturn.rs"));
        assert!(out.contains("<span class=\"file-chip__name\">crates/web/src/conversation/turn.rs:42</span>"));
        // Path traversal never becomes a clickable workspace link.
        assert!(!out.contains("secret.rs\" data-minarbot-result"));
        assert!(out.contains("file-chip--inline"));
    }

    #[test]
    fn leaves_pre_code_blocks_and_external_links_untouched() {
        let scope = "/api/agents/00000000-0000-4000-8000-0000000000a1";
        let page = page();
        let rendered = html::render(
            "```rust\n// vnc.rs\n```\n\nRead [docs.md](https://example.com/docs.md).",
            scope,
            Some("[]"),
            &page,
        );
        let out = decorate(&rendered, scope, &page);
        assert!(!out.contains("file-chip"));
        assert!(out.contains("target=\"_blank\""));
    }

    #[test]
    fn renders_non_clickable_chip_when_workspace_is_disconnected() {
        let scope = "/api/agents/00000000-0000-4000-8000-0000000000a1";
        let page = page();
        let rendered = html::render(
            "Check `crates/web/src/conversation/turn.rs:42`.",
            scope,
            None,
            &page,
        );
        let out = decorate_with_workspace(&rendered, scope, &page, false);
        assert!(!out.contains("<a class=\"file-chip\""));
        assert!(!out.contains("data-minarbot-result"));
        assert!(out.contains("file-chip file-chip--inline"));
        assert!(out.contains("crates/web/src/conversation/turn.rs:42"));
    }
}
