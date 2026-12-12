//! Post-processes rendered Markdown HTML to wrap tables in a scrollable
//! `.markdown-table` container and fenced/indented code blocks in a
//! `.markdown-code` container with a language label and Copy button.

/// Wraps `<table>` in `.markdown-table` and `<pre><code>` in `.markdown-code`
/// with header actions.
pub(super) fn enhance(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    let mut rest = html;
    let mut pre_depth = 0usize;

    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        rest = &rest[lt..];

        if pre_depth == 0 && rest.starts_with("<pre><code") {
            if let Some((wrapped, after)) = wrap_code_block(rest) {
                out.push_str(&wrapped);
                rest = after;
                continue;
            }
        }

        let Some(gt) = rest.find('>') else {
            out.push_str(rest);
            return out;
        };
        let tag = &rest[..=gt];
        let name = tag_name(tag);

        if tag.starts_with("</") {
            if name == "pre" {
                pre_depth = pre_depth.saturating_sub(1);
                out.push_str(tag);
            } else if name == "table" && pre_depth == 0 {
                out.push_str(tag);
                out.push_str("</div>");
            } else {
                out.push_str(tag);
            }
            rest = &rest[gt + 1..];
            continue;
        }

        if name == "pre" {
            pre_depth += 1;
            out.push_str(tag);
        } else if name == "table" && pre_depth == 0 {
            out.push_str("<div class=\"markdown-table\">");
            out.push_str(tag);
        } else {
            out.push_str(tag);
        }
        rest = &rest[gt + 1..];
    }

    out.push_str(rest);
    out
}

fn wrap_code_block(rest: &str) -> Option<(String, &str)> {
    let after_pre = rest.strip_prefix("<pre>")?;
    let code_gt = after_pre.find('>')?;
    let code_open = &after_pre[..=code_gt];
    let after_code_open = &after_pre[code_gt + 1..];
    let close_pos = after_code_open.find("</code></pre>")?;
    let inner = &after_code_open[..close_pos];
    let after = &after_code_open[close_pos + "</code></pre>".len()..];

    let lang = extract_language(code_open).unwrap_or_default();
    let wrapped = format!(
        "<div class=\"markdown-code\"><div class=\"markdown-code__actions\"><span class=\"markdown-code__lang\">{lang}</span><button type=\"button\" class=\"k-btn k-btn--sm k-btn--ghost markdown-code__copy\" data-copy-code=\"\" aria-label=\"Copy code\">Copy</button></div><pre>{code_open}{inner}</code></pre></div>"
    );
    Some((wrapped, after))
}

fn extract_language(code_open_tag: &str) -> Option<&str> {
    let prefix = "class=\"language-";
    let start = code_open_tag.find(prefix)? + prefix.len();
    let end = code_open_tag[start..].find('"')?;
    Some(&code_open_tag[start..start + end])
}

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('<')
        .trim_start_matches('/')
        .split([' ', '\t', '\n', '\r', '>', '/'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_tables_in_scrollable_container() {
        let html = "<p>Hi</p>\n<table>\n<thead><tr><th>A</th></tr></thead>\n<tbody><tr><td>1</td></tr></tbody></table>\n";
        let out = enhance(html);
        assert!(out.contains("<div class=\"markdown-table\"><table>"));
        assert!(out.contains("</table></div>"));
    }

    #[test]
    fn wraps_fenced_and_plain_code_blocks_with_copy_button() {
        let rust = "<pre><code class=\"language-rust\">fn main() {}\n</code></pre>\n";
        let out_rust = enhance(rust);
        assert!(out_rust.contains("<div class=\"markdown-code\">"));
        assert!(out_rust.contains("<span class=\"markdown-code__lang\">rust</span>"));
        assert!(out_rust.contains("data-copy-code=\"\""));
        assert!(out_rust.contains(">Copy</button>"));
        assert!(out_rust
            .contains("<pre><code class=\"language-rust\">fn main() {}\n</code></pre></div>"));

        let plain = "<pre><code>echo hi\n</code></pre>\n";
        let out_plain = enhance(plain);
        assert!(out_plain.contains("<span class=\"markdown-code__lang\"></span>"));
        assert!(out_plain.contains("data-copy-code=\"\""));
    }
}
