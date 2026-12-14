use std::collections::HashSet;

use super::delegations::open_workspace_file;
use crate::conversation::*;
use crate::text::starts_with_ignore_ascii_case as starts_with_ignore_case;

const ACCENT_FILE_EXTENSIONS: &[&str] = &[
    "html", "htm", "css", "js", "mjs", "cjs", "jsx", "ts", "tsx", "rs", "py", "go", "toml", "json",
    "yaml", "yml", "md", "sql", "sh", "svg", "png", "jpg", "jpeg", "webp", "txt", "xml", "pdf",
    "csv", "wasm", "lock",
];

const PATH_ROOT_PREFIXES: &[&str] = &[
    "crates/",
    "src/",
    "app/",
    "assets/",
    "docs/",
    "tests/",
    "scripts/",
    "desktop/",
    "public/",
    "components/",
    "styles/",
    "lib/",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RichToken {
    Plain(String),
    Mention(String),
    Broadcast(String),
    Tag(String, &'static str),
    AccentCode(String),
    FileRef { display: String, rel_path: String },
}

#[cfg(test)]
pub(super) fn tokenize_feed_text(text: &str) -> Vec<RichToken> {
    tokenize_feed_text_for(text, None)
}

pub(super) fn tokenize_feed_text_for(
    text: &str,
    known_members: Option<&HashSet<String>>,
) -> Vec<RichToken> {
    tokenize_feed_text_in(text, known_members, "")
}

pub(super) fn tokenize_feed_text_in(
    text: &str,
    known_members: Option<&HashSet<String>>,
    workspace_root: &str,
) -> Vec<RichToken> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    let flush_plain = |plain: &mut String, out: &mut Vec<RichToken>| {
        if !plain.is_empty() {
            out.push(RichToken::Plain(std::mem::take(plain)));
        }
    };

    while i < bytes.len() {
        let rest = &text[i..];

        // 1. Preserve full URLs as plain text so trailing filenames inside URLs aren't split.
        if is_token_boundary_before(text, i)
            && (starts_with_ignore_case(rest, "http://")
                || starts_with_ignore_case(rest, "https://")
                || starts_with_ignore_case(rest, "mailto:")
                || starts_with_ignore_case(rest, "ws://")
                || starts_with_ignore_case(rest, "wss://")
                || starts_with_ignore_case(rest, "conversation://"))
        {
            let url_len = rest.find(char::is_whitespace).unwrap_or(rest.len());
            plain.push_str(&rest[..url_len]);
            i += url_len;
            continue;
        }

        // 2. Backticked spans `...` (skipping triple-backtick fences).
        if bytes[i] == b'`' {
            if rest.starts_with("```") {
                plain.push_str("```");
                i += 3;
                continue;
            }
            let after_open = &text[i + 1..];
            if let Some(close_rel) = after_open.find('`') {
                let inner = &after_open[..close_rel];
                if !inner.is_empty() && !inner.contains('\n') && inner.len() <= 180 {
                    flush_plain(&mut plain, &mut out);
                    let trimmed_inner = inner.trim();
                    if let Some(rel_path) = parse_file_ref(trimmed_inner, workspace_root) {
                        out.push(RichToken::FileRef {
                            display: trimmed_inner.to_owned(),
                            rel_path,
                        });
                    } else {
                        out.push(RichToken::AccentCode(inner.to_owned()));
                    }
                    i += 1 + close_rel + 1;
                    continue;
                }
            }
        }

        // 3. @mention and @all tokens.
        if bytes[i] == b'@' {
            let prev_ok = i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric()
                    && bytes[i - 1] != b'_'
                    && bytes[i - 1] != b'-');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'-'
                        || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start {
                    let name = &text[start..end];
                    let is_all = name.eq_ignore_ascii_case("all");
                    let is_known =
                        known_members.is_none_or(|set| set.contains(&name.to_ascii_lowercase()));
                    if is_all || is_known {
                        flush_plain(&mut plain, &mut out);
                        let token = &text[i..end];
                        if is_all {
                            out.push(RichToken::Broadcast(token.to_owned()));
                        } else {
                            out.push(RichToken::Mention(token.to_owned()));
                        }
                        i = end;
                        continue;
                    }
                }
            }
        }

        // 4. Status tags: [done], [failed], [stopped], [waiting].
        if bytes[i] == b'[' {
            let matched = [
                ("[done]", "is-success"),
                ("[failed]", "is-danger"),
                ("[stopped]", "is-neutral"),
                ("[waiting]", "is-warn"),
            ]
            .into_iter()
            .find_map(|(pat, tone)| {
                crate::text::strip_prefix_ignore_ascii_case(rest, pat)
                    .map(|after| (rest.len() - after.len(), tone))
            });
            if let Some((len, tone)) = matched {
                flush_plain(&mut plain, &mut out);
                out.push(RichToken::Tag(
                    crate::text::head(rest, len).to_owned(),
                    tone,
                ));
                i += len;
                continue;
            }
        }

        // 5. Bare file paths & `file:line` references at token boundaries.
        if is_token_boundary_before(text, i) {
            let raw_len = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '<' | '>'))
                .unwrap_or(rest.len());
            if raw_len >= 3 {
                let candidate = strip_trailing_token_punct(&rest[..raw_len]);
                if candidate.len() >= 3 {
                    if let Some(rel_path) = parse_file_ref(candidate, workspace_root) {
                        flush_plain(&mut plain, &mut out);
                        out.push(RichToken::FileRef {
                            display: candidate.to_owned(),
                            rel_path,
                        });
                        i += candidate.len();
                        continue;
                    }
                }
            }
        }

        let ch = rest.chars().next().unwrap_or(' ');
        plain.push(ch);
        i += ch.len_utf8();
    }

    flush_plain(&mut plain, &mut out);
    out
}

fn is_token_boundary_before(text: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    text[..byte_idx].chars().next_back().is_some_and(|prev| {
        prev.is_whitespace()
            || matches!(
                prev,
                '(' | '[' | '{' | '"' | '\'' | '<' | '—' | '–' | '·' | ',' | ';'
            )
    })
}

fn strip_trailing_token_punct(raw: &str) -> &str {
    let mut s = raw;
    loop {
        let prev = s;
        if s.ends_with("/...") {
            break;
        }
        s = s.trim_end_matches([',', ';', '!', '?']);
        if s.ends_with('.') && !s.ends_with("...") {
            s = &s[..s.len() - 1];
        }
        if s.ends_with(':') {
            s = &s[..s.len() - 1];
        }
        if s.ends_with(')') && count_byte(s, b')') > count_byte(s, b'(') {
            s = &s[..s.len() - 1];
        }
        if s.ends_with(']') && count_byte(s, b']') > count_byte(s, b'[') {
            s = &s[..s.len() - 1];
        }
        if s.ends_with('}') && count_byte(s, b'}') > count_byte(s, b'{') {
            s = &s[..s.len() - 1];
        }
        if s == prev {
            break;
        }
    }
    s
}

fn count_byte(s: &str, needle: u8) -> usize {
    s.bytes().filter(|&b| b == needle).count()
}

pub(super) fn parse_file_ref(candidate: &str, workspace_root: &str) -> Option<String> {
    if candidate.is_empty()
        || candidate.contains(char::is_whitespace)
        || candidate.contains("://")
        || candidate.starts_with(['-', '@', '#', ':', '=', '~'])
    {
        return None;
    }

    let path_part = if let Some((head, suffix)) = candidate.split_once(':') {
        if head.is_empty() || !is_valid_line_suffix(suffix) {
            return None;
        }
        head
    } else {
        candidate
    };

    if !path_part.bytes().any(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    if !path_part.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '*' | '{' | '}' | ',')
    }) {
        return None;
    }
    if count_byte(path_part, b'{') != count_byte(path_part, b'}') {
        return None;
    }
    if path_part.contains(',') && !path_part.contains('{') {
        return None;
    }

    let root = workspace_root.trim().trim_end_matches('/');
    if path_part.starts_with('/') {
        let under_workspace = path_part.starts_with("/workspace/")
            || (!root.is_empty()
                && path_part.starts_with(root)
                && path_part[root.len()..].starts_with('/'));
        if !under_workspace {
            return None;
        }
    }

    if !has_known_file_extension(path_part) && !looks_like_multi_segment_path(path_part) {
        return None;
    }

    let mut rel = path_part;
    if !root.is_empty() {
        if let Some(rest) = rel.strip_prefix(root) {
            if let Some(sub) = rest.strip_prefix('/') {
                rel = sub;
            }
        }
        if let Some(base) = root.rsplit('/').next().filter(|s| !s.is_empty()) {
            if let Some(rest) = rel.strip_prefix(base) {
                if let Some(sub) = rest.strip_prefix('/') {
                    rel = sub;
                }
            }
        }
    }
    if let Some(rest) = rel.strip_prefix("/workspace/") {
        rel = rest;
    }
    while let Some(rest) = rel.strip_prefix("./") {
        rel = rest;
    }
    if rel.is_empty() || rel == "." || rel == ".." {
        return None;
    }
    Some(rel.to_owned())
}

fn is_valid_line_suffix(suffix: &str) -> bool {
    if suffix.is_empty() {
        return false;
    }
    if suffix.eq_ignore_ascii_case("various") {
        return true;
    }
    let digits_part = suffix
        .strip_prefix('L')
        .or_else(|| suffix.strip_prefix('l'))
        .unwrap_or(suffix);
    digits_part.starts_with(|c: char| c.is_ascii_digit())
        && suffix
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '/' | ',' | ':' | 'L' | 'l'))
}

fn has_known_file_extension(path_part: &str) -> bool {
    let file_name = path_part.rsplit('/').next().unwrap_or(path_part);
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return false;
    }
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || stem.ends_with('.') {
        return false;
    }
    if !stem
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '*' | '{'))
    {
        return false;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if !ACCENT_FILE_EXTENSIONS.contains(&ext_lower.as_str()) {
        return false;
    }
    if !path_part.contains('/')
        && matches!(
            file_name.to_ascii_lowercase().as_str(),
            "docs.rs" | "crates.io" | "bun.sh" | "deno.sh" | "astral.sh"
        )
    {
        return false;
    }
    true
}

fn looks_like_multi_segment_path(path_part: &str) -> bool {
    if !path_part.contains('/') {
        return false;
    }
    if path_part.starts_with("./") || path_part.starts_with("/workspace/") {
        return true;
    }
    if PATH_ROOT_PREFIXES
        .iter()
        .any(|prefix| path_part.starts_with(prefix))
    {
        return true;
    }
    if path_part.contains('*') {
        return true;
    }
    // Require >= 2 slashes and lowercase/path-style segments so `CSS/JS` or `and/or` stay plain.
    let slash_count = count_byte(path_part, b'/');
    slash_count >= 2 && path_part.bytes().any(|b| b.is_ascii_lowercase())
}

pub(super) fn is_clickable_file_ref(rel_path: &str) -> bool {
    !rel_path.is_empty()
        && !rel_path.contains(['*', '{', '}'])
        && !rel_path.ends_with('/')
        && !rel_path
            .split('/')
            .any(|seg| seg == ".." || seg.contains("...") || seg.contains('…'))
        && results::valid_workspace_file_relpath(rel_path)
}

pub(super) fn referenced_file_keys(
    text: &str,
    known_members: Option<&HashSet<String>>,
    workspace_root: &str,
) -> HashSet<String> {
    let mut keys = HashSet::new();
    for tok in tokenize_feed_text_in(text, known_members, workspace_root) {
        if let RichToken::FileRef { rel_path, .. } = tok {
            if is_clickable_file_ref(&rel_path) {
                keys.insert(rel_path.to_ascii_lowercase());
            }
        }
    }
    keys
}

pub(super) fn render_rich_message(
    chat: Option<Chat>,
    text: &str,
    known_members: Option<&HashSet<String>>,
    workspace_root: &str,
) -> impl IntoView {
    render_rich_message_clamped(chat, text, known_members, workspace_root, None)
}

pub(super) fn render_rich_message_clamped(
    chat: Option<Chat>,
    text: &str,
    known_members: Option<&HashSet<String>>,
    workspace_root: &str,
    clamped: Option<Signal<bool>>,
) -> impl IntoView {
    let tokens = if workspace_root.is_empty() {
        tokenize_feed_text_for(text, known_members)
    } else {
        tokenize_feed_text_in(text, known_members, workspace_root)
    };
    view! {
        <p class="swarm-rich-text" class:is-clamped=move || clamped.is_some_and(|s| s.get())>
            {tokens.into_iter().map(|tok| match tok {
                RichToken::Plain(s) => view! { <span>{s}</span> }.into_any(),
                RichToken::Mention(s) => view! { <span class="swarm-mention">{s}</span> }.into_any(),
                RichToken::Broadcast(s) => view! { <span class="swarm-mention is-all">{s}</span> }.into_any(),
                RichToken::Tag(s, tone) => view! { <span class=format!("swarm-inline-tag {tone}")>{s}</span> }.into_any(),
                RichToken::AccentCode(s) => view! { <code class="swarm-accent-token">{s}</code> }.into_any(),
                RichToken::FileRef { display, rel_path } => {
                    if let Some(chat) = chat.filter(|_| is_clickable_file_ref(&rel_path)) {
                        let title = format!("Open {rel_path}");
                        view! {
                            <button type="button" class="swarm-accent-file" title=title
                                on:click=move |_| open_workspace_file(chat, &rel_path)>
                                {display}
                            </button>
                        }
                        .into_any()
                    } else {
                        view! { <code class="swarm-accent-file is-static">{display}</code> }.into_any()
                    }
                }
            }).collect_view()}
        </p>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_text_survives_any_text() -> Result<(), Box<dyn std::error::Error>> {
        for base in [
            "[done] ok",
            "@all [waiting] x",
            "`code` src/app.rs:12",
            "https://a.b/c d",
            "[DONE]",
        ] {
            for text in crate::text::tests::variants(base) {
                let tokens = tokenize_feed_text(&text);
                let joined: String = tokens
                    .iter()
                    .map(|token| match token {
                        RichToken::Plain(text)
                        | RichToken::Mention(text)
                        | RichToken::Broadcast(text)
                        | RichToken::Tag(text, _) => text.clone(),
                        RichToken::AccentCode(text) => format!("`{text}`"),
                        RichToken::FileRef { display, .. } => display.clone(),
                    })
                    .collect();
                if joined.len() > text.len() + 2 {
                    return Err(format!("{text:?} tokenized to {joined:?}").into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn tokenizes_mentions_broadcasts_and_status_tags() -> Result<(), Box<dyn std::error::Error>> {
        let tokens =
            tokenize_feed_text("@coordinator [done] Built tokens.css, cc @all and @page-markup.");
        assert!(tokens.contains(&RichToken::Mention("@coordinator".into())));
        assert!(tokens.contains(&RichToken::Tag("[done]".into(), "is-success")));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "tokens.css".into(),
            rel_path: "tokens.css".into(),
        }));
        assert!(tokens.contains(&RichToken::Broadcast("@all".into())));
        assert!(tokens.contains(&RichToken::Mention("@page-markup".into())));
        Ok(())
    }

    #[test]
    fn tokenizes_bare_file_refs_line_ranges_and_strips_prefixes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let text = "Patched index.html, layout.css:557-, index.html:163/170, ./tokens.css, and (/workspace/synth.js:various).";
        let tokens = tokenize_feed_text(text);
        assert!(tokens.contains(&RichToken::FileRef {
            display: "index.html".into(),
            rel_path: "index.html".into(),
        }));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "layout.css:557-".into(),
            rel_path: "layout.css".into(),
        }));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "index.html:163/170".into(),
            rel_path: "index.html".into(),
        }));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "./tokens.css".into(),
            rel_path: "tokens.css".into(),
        }));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "/workspace/synth.js:various".into(),
            rel_path: "synth.js".into(),
        }));
        Ok(())
    }

    #[test]
    fn tokenizes_backticked_file_globs_and_accent_code() -> Result<(), Box<dyn std::error::Error>> {
        let text =
            "Check `crates/web/src/conversation*`, `app.js`, and `run_shell` with `--color-brand`.";
        let tokens = tokenize_feed_text(text);
        assert!(tokens.contains(&RichToken::FileRef {
            display: "crates/web/src/conversation*".into(),
            rel_path: "crates/web/src/conversation*".into(),
        }));
        assert!(!is_clickable_file_ref("crates/web/src/conversation*"));
        assert!(tokens.contains(&RichToken::FileRef {
            display: "app.js".into(),
            rel_path: "app.js".into(),
        }));
        assert!(is_clickable_file_ref("app.js"));
        assert!(tokens.contains(&RichToken::AccentCode("run_shell".into())));
        assert!(tokens.contains(&RichToken::AccentCode("--color-brand".into())));
        Ok(())
    }

    #[test]
    fn ignores_urls_ratios_and_english_slashes() -> Result<(), Box<dyn std::error::Error>> {
        let text =
            "Verified http://127.0.0.1:4327/index.html with CSS/JS and/or 10/10 checks on docs.rs.";
        let tokens = tokenize_feed_text(text);
        let has_any_file = tokens
            .iter()
            .any(|tok| matches!(tok, RichToken::FileRef { .. }));
        assert!(!has_any_file);
        Ok(())
    }
}
