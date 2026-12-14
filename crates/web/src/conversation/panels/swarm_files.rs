use std::collections::HashSet;

use crate::conversation::results;
use crate::text::strip_prefix_ignore_ascii_case as strip_ascii_prefix;
use serde_json::Value;

const FILE_EXTENSIONS: &[&str] = &[
    "md", "html", "htm", "css", "rs", "ts", "tsx", "js", "jsx", "json", "toml", "yaml", "yml",
    "py", "go", "sql", "sh", "svg", "xml", "txt", "png", "jpg", "jpeg", "webp", "pdf", "csv",
];

fn strip_workspace_label(text: &str) -> Option<&str> {
    for label in [
        "workspace folder",
        "working directory",
        "project folder",
        "workspace root",
        "workspace",
    ] {
        let Some(mut rest) = strip_ascii_prefix(text, label) else {
            continue;
        };
        let trimmed = rest.trim_start();
        if let Some(after_open) = trimmed.strip_prefix('(') {
            let Some((_, after_close)) = after_open.split_once(')') else {
                continue;
            };
            rest = after_close;
        }
        if let Some(after_colon) = rest.trim_start().strip_prefix(':') {
            return Some(after_colon);
        }
    }
    None
}

pub(super) fn clean_task_brief(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let mut trimmed = line.trim();
        loop {
            if let Some(rest) = strip_ascii_prefix(trimmed, "delegate:") {
                trimmed = rest.trim_start();
                continue;
            }
            if let Some(rest) = strip_workspace_label(trimmed) {
                let rest = rest.trim_start();
                let after_path = if let Some(quoted) = rest.strip_prefix('`') {
                    quoted.split_once('`').map(|(_, tail)| tail).unwrap_or("")
                } else if let Some(quoted) = rest.strip_prefix('"') {
                    quoted.split_once('"').map(|(_, tail)| tail).unwrap_or("")
                } else {
                    match rest.find(char::is_whitespace) {
                        Some(idx) => &rest[idx..],
                        None => "",
                    }
                };
                trimmed = after_path
                    .trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '-' | '—' | '·')
                    })
                    .trim_start();
                continue;
            }
            break;
        }
        if !trimmed.is_empty() {
            kept.push(trimmed);
        }
    }
    compact_line(&kept.join(" "), 180)
}

pub(super) fn compact_line(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    if let Some((head, _)) = out.rsplit_once(' ') {
        if head.chars().count() > max_chars / 2 {
            out = head.to_owned();
        }
    }
    out.push('…');
    out
}

pub(super) fn normalize_workspace_file(raw: &str) -> Option<String> {
    normalize_workspace_file_in(raw, "")
}

pub(super) fn normalize_workspace_file_in(raw: &str, workspace_root: &str) -> Option<String> {
    let mut token = raw
        .trim()
        .trim_matches(['`', '\'', '"', '(', ')', '[', ']', '<', '>'])
        .trim_end_matches([',', ';', '.']);
    if token.is_empty()
        || token.contains("://")
        || token.starts_with("http:")
        || token.starts_with("https:")
        || token.starts_with("mailto:")
        || token.starts_with('-')
    {
        return None;
    }
    if let Some(stripped) = token.strip_prefix("file://") {
        token = stripped;
    }
    let root = workspace_root.trim().trim_end_matches('/');
    if !root.is_empty() {
        if let Some(rest) = token.strip_prefix(root) {
            if let Some(sub) = rest.strip_prefix('/') {
                token = sub;
            }
        }
        if let Some(base) = root.rsplit('/').next().filter(|s| !s.is_empty()) {
            if let Some(rest) = token.strip_prefix(base) {
                if let Some(sub) = rest.strip_prefix('/') {
                    token = sub;
                }
            }
        }
    }
    if let Some(stripped) = token.strip_prefix("./") {
        token = stripped;
    }
    if let Some((head, suffix)) = token.rsplit_once(':') {
        if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit() || c == '-') {
            token = head;
        }
    }
    if token
        .split('/')
        .any(|seg| seg.contains("...") || seg.contains('…'))
    {
        return None;
    }
    if !results::valid_workspace_file_relpath(token) {
        return None;
    }
    if !looks_like_workspace_file(token) {
        return None;
    }
    Some(token.to_owned())
}

pub(super) fn dedupe_workspace_files<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    workspace_root: &str,
    limit: usize,
) -> Vec<String> {
    let mut normalized = Vec::new();
    let mut seen_exact = HashSet::new();
    for raw in paths {
        if let Some(clean) = normalize_workspace_file_in(raw, workspace_root) {
            let key = clean.to_ascii_lowercase();
            if seen_exact.insert(key) {
                normalized.push(clean);
            }
        }
    }
    let root_names: HashSet<String> = normalized
        .iter()
        .filter(|path| !path.contains('/'))
        .map(|path| path.to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    for path in normalized {
        if out.len() >= limit {
            break;
        }
        if path.contains('/') {
            let base = file_basename(&path).to_ascii_lowercase();
            if root_names.contains(&base) {
                continue;
            }
        }
        out.push(path);
    }
    out
}

fn looks_like_workspace_file(path: &str) -> bool {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return false;
    }
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || stem.ends_with('.') {
        return false;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if !FILE_EXTENSIONS.contains(&ext_lower.as_str()) {
        return false;
    }
    if !path.contains('/')
        && matches!(ext_lower.as_str(), "rs" | "sh" | "py" | "md" | "go")
        && matches!(
            file_name.to_ascii_lowercase().as_str(),
            "docs.rs" | "crates.io" | "bun.sh" | "deno.sh" | "astral.sh"
        )
    {
        return false;
    }
    true
}

pub(super) fn extract_files_from_exchange(
    value: &Value,
    include_text_mentions: bool,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |candidate: &str| {
        if out.len() >= 12 {
            return;
        }
        if let Some(clean) = normalize_workspace_file(candidate) {
            if seen.insert(clean.clone()) {
                out.push(clean);
            }
        }
    };

    if let Some(files) = value["files"].as_array() {
        for item in files {
            if let Some(path) = item.as_str() {
                push(path);
            }
        }
    }

    if include_text_mentions {
        for field in ["reply", "task"] {
            if let Some(text) = value[field].as_str() {
                scan_text_file_mentions(text, &mut push);
            }
        }
    }

    out
}

fn scan_text_file_mentions(text: &str, push: &mut impl FnMut(&str)) {
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some((_, after_open)) = rest.split_once('`') {
            let Some((code, after_close)) = after_open.split_once('`') else {
                break;
            };
            if !code.is_empty() && !code.contains(char::is_whitespace) {
                push(code);
            }
            rest = after_close;
        }
        let mut link_rest = line;
        while let Some((_, after_link)) = link_rest.split_once("](") {
            let Some((target, remainder)) = after_link.split_once(')') else {
                break;
            };
            let target = target.split_whitespace().next().unwrap_or_default();
            if !target.is_empty() {
                push(target);
            }
            link_rest = remainder;
        }
    }
}

pub(super) fn file_basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn task_briefs_and_lines_survive_any_text() -> Result<(), Box<dyn std::error::Error>> {
        for base in [
            "Delegate: Workspace folder: /w x",
            "delegate:do it",
            "Workspace: `a.rs` then",
            "see src/app.rs:12 now",
        ] {
            for text in crate::text::tests::variants(base) {
                clean_task_brief(&text);
                normalize_workspace_file(&text);
                let mut seen = Vec::new();
                scan_text_file_mentions(&text, &mut |path| seen.push(path.to_owned()));
                for max in 0..=12 {
                    let line = compact_line(&text, max);
                    if line.chars().count() > max.max(1) {
                        return Err(format!("{text:?} compacted to {max}: {line:?}").into());
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn cleans_delegate_and_workspace_boilerplate() -> Result<(), Box<dyn std::error::Error>> {
        let cleaned = clean_task_brief(
            "Delegate: Workspace folder: /home/iqbal/demo\nWrite the launch brief in brief.md",
        );
        assert_eq!(cleaned, "Write the launch brief in brief.md");
        let inline = clean_task_brief(
            "Workspace folder: /home/iqbal/demo. Build index.html with responsive styles.",
        );
        assert_eq!(inline, "Build index.html with responsive styles.");
        Ok(())
    }

    #[test]
    fn extracts_explicit_and_mentioned_workspace_files() -> Result<(), Box<dyn std::error::Error>> {
        let exchange = json!({
            "id": "ex-1",
            "name": "Sora",
            "status": "done",
            "files": ["brief.md", "./index.html", "../escape.txt"],
            "reply": "Created `brief.md`, updated [styles](./assets/styles.css), and checked `src/app.rs:42`. Ignore https://example.com/page.html and `docs.rs`."
        });
        let files = extract_files_from_exchange(&exchange, true);
        assert_eq!(
            files,
            vec!["brief.md", "index.html", "src/app.rs", "assets/styles.css"]
        );
        Ok(())
    }

    #[test]
    fn dedupes_ellipsis_and_workspace_prefixed_file_chips() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = "/home/iqbal/scratch/pulse-swarm-demo";
        let files = dedupe_workspace_files(
            [
                "tokens.css",
                ".../scratch/pulse-swarm-demo/tokens.css",
                "pulse-swarm-demo/tokens.css",
                "/home/iqbal/scratch/pulse-swarm-demo/app.js",
                "src/mod.rs",
                "tests/mod.rs",
            ],
            root,
            12,
        );
        assert_eq!(
            files,
            vec!["tokens.css", "app.js", "src/mod.rs", "tests/mod.rs"]
        );
        Ok(())
    }
}
