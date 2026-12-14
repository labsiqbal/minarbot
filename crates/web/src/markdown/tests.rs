//! Parity fixtures: `parity.json` holds the expected blocks and HTML for each
//! input, recorded from the `marked` library.

use super::{blocks::markdown_blocks, html::render, Page, ParsedUrl, Urls};
use serde_json::Value;
use std::error::Error;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// WHATWG URL parsing, as the browser does it, for native tests.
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

/// Fixture strings are text, or runs of `[unit, count]` for long inputs.
fn unpack(value: &Value) -> Result<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Array(parts) => parts.iter().try_fold(String::new(), |mut out, part| {
            match part {
                Value::String(text) => out.push_str(text),
                Value::Array(run) => {
                    let unit = run.first().and_then(Value::as_str).ok_or("run unit")?;
                    let count = run.get(1).and_then(Value::as_u64).ok_or("run count")?;
                    out.push_str(&unit.repeat(usize::try_from(count)?));
                }
                _ => return Err("bad fixture part".into()),
            }
            Ok(out)
        }),
        _ => Err("bad fixture string".into()),
    }
}

/// The parity fixture.
fn fixture() -> Result<Value> {
    Ok(serde_json::from_str(include_str!("parity.json"))?)
}

/// Prints a short view of where two renderings first differ.
fn difference(expected: &str, actual: &str) -> String {
    let at = expected
        .bytes()
        .zip(actual.bytes())
        .take_while(|(left, right)| left == right)
        .count();
    let window = |text: &str| {
        let start = text.floor_char_boundary(at.saturating_sub(60));
        let end = text.ceil_char_boundary((at + 80).min(text.len()));
        text[start..end].to_owned()
    };
    format!(
        "expected …{:?}\n  actual …{:?}",
        window(expected),
        window(actual)
    )
}

#[test]
fn replies_render_as_before() -> Result {
    let fixture = fixture()?;
    let scope = fixture["scope"].as_str().ok_or("scope")?;
    let origin = fixture["origin"].as_str().ok_or("origin")?;
    let mut failures = Vec::new();
    for case in fixture["cases"].as_array().ok_or("cases")? {
        let text = unpack(&case["text"])?;
        let href = case["href"]
            .as_str()
            .or(fixture["href"].as_str())
            .ok_or("href")?;
        let page = Page {
            origin,
            href,
            urls: &Native,
        };
        let expected = unpack(&case["html"])?;
        let actual = render(&text, scope, case["files"].as_str(), &page);
        if normalize(&expected) != normalize(&actual) {
            failures.push(format!(
                "{}: {}",
                case["name"],
                difference(&normalize(&expected), &normalize(&actual))
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of the replies differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}

#[test]
fn workflow_results_render_as_before() -> Result {
    let fixture = fixture()?;
    let scope = fixture["workflowScope"].as_str().ok_or("workflow scope")?;
    let page = Page {
        origin: fixture["origin"].as_str().ok_or("origin")?,
        href: fixture["href"].as_str().ok_or("href")?,
        urls: &Native,
    };
    for case in fixture["workflow"].as_array().ok_or("workflow")? {
        let text = unpack(&case["text"])?;
        let expected = unpack(&case["html"])?;
        let actual = render(&text, scope, None, &page);
        assert_eq!(
            normalize(&expected),
            normalize(&actual),
            "{}",
            difference(&expected, &actual)
        );
    }
    Ok(())
}

/// A web link in a transcript points at the site itself and opens in a new
/// tab, so Ctrl+click, middle-click, the context menu and "Copy link address"
/// all reach the site; the result route it previews in on a plain click rides
/// along in `data-minarbot-result`.
#[test]
fn transcript_web_links_go_to_the_site_and_carry_their_preview_route() -> Result {
    let fixture = fixture()?;
    let page = Page {
        origin: fixture["origin"].as_str().ok_or("origin")?,
        href: fixture["href"].as_str().ok_or("href")?,
        urls: &Native,
    };
    let scope = fixture["scope"].as_str().ok_or("scope")?;
    let site = "/sites/0b7a1c2d-3e4f-4a5b-8c6d-7e8f9a0b1c2d";
    let html = render(
        &format!("[docs](https://example.com/a?b=1&c=2) and [site]({site})"),
        scope,
        Some("[]"),
        &page,
    );
    let route = |path: &str, name: &str| -> Result<String> {
        let result = serde_json::json!({"view": "url", "path": path, "name": name}).to_string();
        let route = Native
            .with_param(page.href, "result", &result)
            .ok_or("route")?;
        Ok(route.replace('&', "&amp;"))
    };
    let docs = "https://example.com/a?b=1&amp;c=2";
    let expected = format!(
        "<p><a href=\"{docs}\" target=\"_blank\" rel=\"noopener noreferrer\" data-minarbot-result=\"{}\" title=\"{docs}\">docs</a> \
         and <a href=\"{site}\" target=\"_blank\" rel=\"noopener noreferrer\" data-minarbot-result=\"{}\" title=\"{site}\">site</a></p>\n",
        route("https://example.com/a?b=1&c=2", "https://example.com/a?b=1&c=2")?,
        route(&format!("{}{site}", page.origin), site)?,
    );
    assert_eq!(html, expected, "{}", difference(&expected, &html));
    Ok(())
}

#[test]
fn streaming_replies_split_into_the_same_blocks() -> Result {
    for case in fixture()?["blocks"].as_array().ok_or("blocks")? {
        let text = unpack(&case["text"])?;
        let expected = case["blocks"]
            .as_array()
            .ok_or("blocks")?
            .iter()
            .map(unpack)
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(markdown_blocks(&text), expected, "{text:?}");
    }
    Ok(())
}

/// Rewrites HTML so renderings that the browser shows the same compare equal.
/// The earlier renderer kept a paragraph's leading and trailing spaces, as in
/// `<p>   text   </p>`; spaces at the edges of a block element collapse, so
/// they are dropped here. Every other character must match.
fn normalize(html: &str) -> String {
    const BLOCKS: [&str; 10] = ["p", "li", "h1", "h2", "h3", "h4", "h5", "h6", "td", "th"];
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>').map(|close| open + close + 1) else {
            break;
        };
        let tag = &rest[open..close];
        let name = tag
            .trim_start_matches(['<', '/'])
            .split([' ', '>'])
            .next()
            .unwrap_or_default();
        let block = BLOCKS.contains(&name);
        out.push_str(&rest[..open]);
        if block && tag.starts_with("</") {
            out.truncate(out.trim_end_matches([' ', '\t']).len());
        }
        out.push_str(tag);
        rest = &rest[close..];
        if block && !tag.starts_with("</") {
            rest = rest.trim_start_matches([' ', '\t']);
        }
    }
    out.push_str(rest);
    out
}

/// Markdown, entities, links, mentions and file chips render any text without splitting a
/// character, wherever a multi-byte character falls.
#[test]
fn replies_render_any_text() -> Result {
    let page = Page {
        origin: "http://127.0.0.1:4317",
        href: "http://127.0.0.1:4317/agents/a",
        urls: &Native,
    };
    for base in [
        "**bold** _em_ ~~s~~ `code`",
        "&amp;&#38;&#x26;&copy &nbsp;",
        "see https://a.b/c, www.x.y and [l](u)",
        "```rs\nfn x() {}\n```",
        "- [x] done\n> quote\n# head",
        "<a href=\"x\">a</a> <b>",
        "[^1]: note\n[r]: http://r",
        "src/app.rs:12 file://localhost/a",
        "\\*esc\\_",
    ] {
        for text in crate::text::tests::variants(base) {
            render(&text, "agents/a", Some("[]"), &page);
            markdown_blocks(&text);
        }
    }
    Ok(())
}
