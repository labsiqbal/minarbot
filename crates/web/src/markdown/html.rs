//! Writes the HTML for a reply, in the markup the transcript styles.

use super::{
    blocks::MAX_TEXT,
    entity::{decode, escape, escape_all, escape_text, numeric},
    files::Files,
    items::{addresses, items, partners, Item, Kind},
    utf16_len, Page,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Replies with more table cells than this (pipes per line times lines)
/// render as escaped text.
const MAX_CELLS: usize = 6_000;

/// Renders `text` as HTML. With `files`, the reply's attachments as JSON,
/// links open as results and attachment names link to their files; files the
/// text never mentions follow in a last paragraph.
pub(super) fn render(text: &str, scope: &str, files: Option<&str>, page: &Page) -> String {
    render_with_workspace(text, scope, files, page, false, None)
}

/// Renders `text` as HTML, optionally resolving relative and workspace-rooted
/// Markdown links to clickable workspace file results.
pub(super) fn render_with_workspace(
    text: &str,
    scope: &str,
    files: Option<&str>,
    page: &Page,
    workspace_connected: bool,
    workspace_root: Option<&str>,
) -> String {
    let mut files = Files::new(files, scope, page, workspace_connected, workspace_root);
    let (lines, columns) = shape(text);
    if utf16_len(text) > MAX_TEXT || columns * lines > MAX_CELLS {
        return escape(text) + &files.remainder();
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut parser = Parser::new_ext(text, options).into_offset_iter();
    let events = parser.by_ref().collect::<Vec<_>>();
    // Reference links take their target from the definition as written.
    let definitions = events
        .iter()
        .filter_map(|(event, _)| match event {
            Event::Start(Tag::Link { id, .. }) if !id.is_empty() => {
                let span = parser.reference_definitions().get(id)?.span.clone();
                Some((id.to_string(), span))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let items = addresses(text, items(text, events));
    let mut writer = Writer {
        source: text,
        files: &mut files,
        definitions,
        partner: partners(&items),
        out: String::new(),
        run: String::new(),
        links: Vec::new(),
        inside_link: false,
        code: None,
        html: None,
        table: Table::default(),
    };
    writer.write(&items);
    let out = writer.out;
    out + &files.remainder()
}

/// Lines (split at any line ending) and the most `|`-separated columns in one.
fn shape(text: &str) -> (usize, usize) {
    let (mut lines, mut columns, mut pipes) = (1, 1, 1);
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '|' => pipes += 1,
            '\r' | '\n' => {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines += 1;
                columns = columns.max(pipes);
                pipes = 1;
            }
            _ => {}
        }
    }
    (lines, columns.max(pipes))
}

#[derive(Default)]
struct Table {
    alignments: Vec<Alignment>,
    head: bool,
    rows: usize,
    cell: usize,
}

/// A link being written: its label so far is in `Writer::out`.
struct OpenLink {
    outer: String,
    href: String,
    name: String,
}

struct Writer<'s, 'f> {
    source: &'s str,
    files: &'f mut Files<'s>,
    definitions: Vec<(String, Range<usize>)>,
    partner: Vec<usize>,
    out: String,
    /// Text not yet written: consecutive text reads as one piece.
    run: String,
    links: Vec<OpenLink>,
    inside_link: bool,
    code: Option<(String, String)>,
    html: Option<(String, usize)>,
    table: Table,
}

impl Writer<'_, '_> {
    fn write(&mut self, items: &[Item]) {
        let mut index = 0;
        while index < items.len() {
            match &items[index] {
                Item::Text { text, range, kind } => {
                    if self.code.is_none() {
                        self.text(text, range, *kind);
                    }
                }
                Item::Address(range) => {
                    self.flush();
                    self.address(range.clone());
                }
                Item::Event(Event::Start(Tag::Image { .. }), range) => {
                    self.flush();
                    let end = self.partner[index];
                    let inner = if end > index + 1 && end < items.len() {
                        items[end - 1].range().end
                    } else {
                        range.start + 2
                    };
                    let description = unescape_brackets(
                        self.source.get(range.start + 2..inner).unwrap_or_default(),
                    );
                    self.out.push_str(&escape(&if description.is_empty() {
                        "[Image]".to_owned()
                    } else {
                        format!("[Image: {description}]")
                    }));
                    index = end.max(index);
                }
                // A task marker is a checkbox only when text follows it on its
                // line, so a bare `- [x]` stays text, and so does the line break
                // before the item's next line.
                Item::Event(Event::TaskListMarker(_), range)
                    if !task_text(self.source.get(range.end..).unwrap_or_default()) =>
                {
                    self.run
                        .push_str(self.source.get(range.clone()).unwrap_or_default());
                    if matches!(items.get(index + 1), Some(Item::Text { .. })) {
                        self.run.push('\n');
                    }
                }
                Item::Event(event, range) => {
                    self.flush();
                    // Where the element's content ends: after its last child.
                    let end = self.partner.get(index).copied().unwrap_or(usize::MAX);
                    let inner =
                        (end > index + 1 && end < items.len()).then(|| items[end - 1].range().end);
                    self.event(event, range.clone(), inner);
                }
            }
            index += 1;
        }
        self.flush();
    }

    /// Adds text to the current run; an escaped character stands alone.
    fn text(&mut self, text: &str, range: &Range<usize>, kind: Kind) {
        let raw = match kind {
            Kind::Entity => self.source.get(range.clone()).unwrap_or(text),
            _ => text,
        };
        if kind == Kind::Escape {
            self.flush();
            let html = self
                .files
                .prose(&decode(raw), self.inside_link, || escape_text(raw));
            self.out.push_str(&html);
        } else {
            self.run.push_str(raw);
        }
    }

    fn flush(&mut self) {
        if self.run.is_empty() {
            return;
        }
        let raw = numeric(&std::mem::take(&mut self.run));
        let html = self
            .files
            .prose(&decode(&raw), self.inside_link, || escape_text(&raw));
        self.out.push_str(&html);
    }

    fn event(&mut self, event: &Event, range: Range<usize>, inner: Option<usize>) {
        match event {
            Event::Start(tag) => self.start(tag, range, inner),
            Event::End(tag) => self.end(*tag),
            Event::Text(text) => {
                if let Some((_, code)) = &mut self.code {
                    code.push_str(text);
                }
            }
            Event::Code(text) => {
                let html = self
                    .files
                    .prose(text, self.inside_link, || escape_all(text));
                self.out.push_str(&format!("<code>{html}</code>"));
            }
            Event::Html(text) => {
                if let Some((html, _)) = &mut self.html {
                    html.push_str(text);
                }
            }
            Event::InlineHtml(text) => self.out.push_str(&escape(text)),
            Event::HardBreak => self.out.push_str("<br>"),
            Event::Rule => self.out.push_str("<hr>\n"),
            Event::TaskListMarker(checked) => self.out.push_str(if *checked {
                "<input checked=\"\" disabled=\"\" type=\"checkbox\"> "
            } else {
                "<input disabled=\"\" type=\"checkbox\"> "
            }),
            _ => {}
        }
    }

    fn start(&mut self, tag: &Tag, range: Range<usize>, inner: Option<usize>) {
        match tag {
            Tag::Paragraph => self.out.push_str("<p>"),
            Tag::Heading { level, .. } => self.out.push_str(&format!("<{level}>")),
            Tag::BlockQuote(_) => self.out.push_str("<blockquote>\n"),
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split(super::js_space)
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::HtmlBlock => self.html = Some((String::new(), range.end)),
            Tag::List(Some(1)) => self.out.push_str("<ol>\n"),
            Tag::List(Some(start)) => self.out.push_str(&format!("<ol start=\"{start}\">\n")),
            Tag::List(None) => self.out.push_str("<ul>\n"),
            Tag::Item => self.out.push_str("<li>"),
            Tag::Table(alignments) => {
                self.table = Table {
                    alignments: alignments.clone(),
                    ..Table::default()
                };
                self.out.push_str("<table>\n");
            }
            Tag::TableHead => {
                self.table.head = true;
                self.table.cell = 0;
                self.out.push_str("<thead>\n<tr>\n");
            }
            Tag::TableRow => {
                if self.table.rows == 0 {
                    self.out.push_str("<tbody>");
                }
                self.table.rows += 1;
                self.table.cell = 0;
                self.out.push_str("<tr>\n");
            }
            Tag::TableCell => {
                let name = if self.table.head { "th" } else { "td" };
                let align = match self.table.alignments.get(self.table.cell) {
                    Some(Alignment::Left) => " align=\"left\"",
                    Some(Alignment::Center) => " align=\"center\"",
                    Some(Alignment::Right) => " align=\"right\"",
                    _ => "",
                };
                self.out.push_str(&format!("<{name}{align}>"));
            }
            Tag::Emphasis => self.out.push_str("<em>"),
            Tag::Strong => self.out.push_str("<strong>"),
            Tag::Strikethrough => self.out.push_str("<del>"),
            Tag::Link {
                link_type,
                dest_url,
                id,
                ..
            } => {
                let (href, name) = self.link_source(*link_type, dest_url, id, range, inner);
                let outer = std::mem::take(&mut self.out);
                self.links.push(OpenLink { outer, href, name });
                self.inside_link = true;
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.out.push_str("</p>\n"),
            TagEnd::Heading(level) => self.out.push_str(&format!("</{level}>\n")),
            TagEnd::BlockQuote(_) => self.out.push_str("</blockquote>\n"),
            TagEnd::CodeBlock => {
                let (language, code) = self.code.take().unwrap_or_default();
                let code = match code.strip_suffix('\n') {
                    Some(code) => format!("{code}\n"),
                    None if code.is_empty() => code,
                    None => format!("{code}\n"),
                };
                let class = if language.is_empty() {
                    String::new()
                } else {
                    format!(" class=\"language-{}\"", escape_all(&language))
                };
                self.out.push_str(&format!(
                    "<pre><code{class}>{}</code></pre>\n",
                    escape_all(&code)
                ));
            }
            TagEnd::HtmlBlock => {
                let (mut html, end) = self.html.take().unwrap_or_default();
                if self.blank_after(&html, end) {
                    html.truncate(html.trim_end_matches('\n').len());
                }
                self.out.push_str(&escape(&html));
            }
            TagEnd::List(ordered) => self
                .out
                .push_str(if ordered { "</ol>\n" } else { "</ul>\n" }),
            TagEnd::Item => self.out.push_str("</li>\n"),
            TagEnd::Table => {
                if self.table.rows > 0 {
                    self.out.push_str("</tbody>");
                }
                self.out.push_str("</table>\n");
            }
            TagEnd::TableHead => {
                self.table.head = false;
                self.out.push_str("</tr>\n</thead>\n");
            }
            TagEnd::TableRow => self.out.push_str("</tr>\n"),
            TagEnd::TableCell => {
                self.out.push_str(if self.table.head {
                    "</th>\n"
                } else {
                    "</td>\n"
                });
                self.table.cell += 1;
            }
            TagEnd::Emphasis => self.out.push_str("</em>"),
            TagEnd::Strong => self.out.push_str("</strong>"),
            TagEnd::Strikethrough => self.out.push_str("</del>"),
            TagEnd::Link => {
                self.inside_link = false;
                if let Some(link) = self.links.pop() {
                    let label = std::mem::replace(&mut self.out, link.outer);
                    let html = self.files.link_token(&link.href, &label, &link.name);
                    self.out.push_str(&html);
                }
            }
            _ => {}
        }
    }

    /// An HTML block followed by a blank line drops its trailing newlines.
    fn blank_after(&self, html: &str, end: usize) -> bool {
        let after = self.source.get(end..).unwrap_or_default();
        let comment = ["<!", "<?"]
            .iter()
            .any(|start| html.trim_start().starts_with(start))
            || ["<script", "<pre", "<style", "<textarea"]
                .iter()
                .any(|start| {
                    html.trim_start()
                        .get(..start.len())
                        .is_some_and(|tag| tag.eq_ignore_ascii_case(start))
                });
        if comment {
            return after.starts_with('\n');
        }
        let line = after.split('\n').next().unwrap_or_default();
        line.len() < after.len() && line.trim_matches([' ', '\t']).is_empty()
    }

    /// A bare or angle-bracket address: its source is both label and target.
    fn address(&mut self, range: Range<usize>) {
        let raw = self.source.get(range).unwrap_or_default();
        let href = if raw.starts_with("www.") {
            format!("http://{raw}")
        } else {
            raw.to_owned()
        };
        let label = self.files.prose(&decode(raw), true, || escape_text(raw));
        let html = self.files.link_token(&href, &label, raw);
        self.out.push_str(&html);
    }

    /// The link's target as written and its label's source.
    fn link_source(
        &self,
        link_type: LinkType,
        dest: &str,
        id: &str,
        range: Range<usize>,
        inner: Option<usize>,
    ) -> (String, String) {
        let source = self.source;
        let label_start = range.start + 1;
        if matches!(link_type, LinkType::Autolink | LinkType::Email) {
            let raw = source
                .get(label_start..range.end.saturating_sub(1))
                .unwrap_or(dest)
                .to_owned();
            let href = if link_type == LinkType::Email {
                format!("mailto:{raw}")
            } else {
                raw.clone()
            };
            return (href, raw);
        }
        let label = source
            .get(label_start..inner.unwrap_or(label_start))
            .unwrap_or_default();
        let name = unescape_brackets(label);
        let href = match link_type {
            // The label ends where its last child does, or at once when empty.
            LinkType::Inline => source
                .get(inner.unwrap_or(label_start)..)
                .and_then(|rest| rest.strip_prefix("]("))
                .and_then(destination)
                .or_else(|| source.get(range.clone()).and_then(inline_destination))
                .unwrap_or_else(|| dest.to_owned()),
            _ => self
                .definitions
                .iter()
                .find(|(label, _)| label.as_str() == id)
                .and_then(|(_, span)| source.get(span.clone()))
                .and_then(definition_destination)
                .unwrap_or_else(|| dest.to_owned()),
        };
        (href, name)
    }
}

/// Undoes `\[` and `\]` in a label's source, as link and image text read.
fn unescape_brackets(text: &str) -> String {
    text.replace("\\[", "[").replace("\\]", "]")
}

/// Undoes backslash escapes of ASCII punctuation.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// The destination of an inline link as written, escapes undone.
fn inline_destination(link: &str) -> Option<String> {
    let mut depth = 0usize;
    let bytes = link.as_bytes();
    let mut at = 0;
    // The label's closing bracket, skipping escapes, code and nested brackets.
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        at += 1;
    }
    let rest = link.get(at + 1..)?.strip_prefix('(')?;
    destination(rest)
}

/// A reference definition's destination as written, escapes undone.
fn definition_destination(definition: &str) -> Option<String> {
    let colon = definition.find("]:")?;
    destination(&definition[colon + 2..])
}

/// The destination at the start of `text`, after spaces and one line break.
fn destination(text: &str) -> Option<String> {
    let text = text.trim_start_matches([' ', '\t']);
    let text = text
        .strip_prefix('\n')
        .unwrap_or(text)
        .trim_start_matches([' ', '\t']);
    if let Some(rest) = text.strip_prefix('<') {
        let mut escaped = false;
        for (index, character) in rest.char_indices() {
            match character {
                '>' if !escaped => return Some(unescape(&rest[..index])),
                '\n' | '<' if !escaped => return None,
                _ => {}
            }
            escaped = character == '\\' && !escaped;
        }
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if !escaped {
            match character {
                '(' => depth += 1,
                ')' if depth == 0 => return Some(unescape(&text[..index])),
                ')' => depth -= 1,
                _ if character.is_ascii_whitespace() || character.is_ascii_control() => {
                    return Some(unescape(&text[..index]))
                }
                _ => {}
            }
        }
        escaped = character == '\\' && !escaped;
    }
    Some(unescape(text))
}

/// Whether text follows a task marker on its line: `[ \t]+\S`.
fn task_text(after: &str) -> bool {
    let rest = after.trim_start_matches([' ', '\t']);
    rest.len() < after.len()
        && rest
            .chars()
            .next()
            .is_some_and(|character| !super::js_space(character))
}
