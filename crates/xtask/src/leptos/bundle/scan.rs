//! Finds the import specifiers and the comments and whitespace of one
//! JavaScript module.
//!
//! The client's modules are the start script, wasm-bindgen's glue and
//! snippets, and the wasm-split chunk loader. Their imports are found with a
//! small lexer rather than a full parser: it skips comments, strings,
//! template literals and regular expressions, so a quoted path elsewhere is
//! never mistaken for an import.

use super::super::Result;
use std::ops::Range;

/// A string literal that names a module: `import ... from '<here>'`,
/// `export ... from '<here>'`, `import '<here>'` or `import('<here>')`.
#[derive(Debug, PartialEq)]
pub struct Import {
    /// The specifier's bytes, without the quotes.
    pub range: Range<usize>,
    pub specifier: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Start,
    Word(&'a str),
    Punct(u8),
    Value,
}

/// Words after which a `/` starts a regular expression, not a division.
const BEFORE_EXPRESSION: [&str; 14] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];

/// What [`scan`] finds in a module, in source order.
pub struct Scan {
    pub imports: Vec<Import>,
    /// Runs of comments and whitespace outside literals. Each can shrink
    /// to one newline, or one space when it spans no line break, without
    /// changing what the module means.
    pub trivia: Vec<Range<usize>>,
}

/// Lists every module specifier `source` imports, in source order.
#[cfg(test)]
pub fn imports(source: &str) -> Result<Vec<Import>> {
    Ok(scan(source)?.imports)
}

pub fn scan(source: &str) -> Result<Scan> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut trivia: Vec<Range<usize>> = Vec::new();
    let mut extend = |range: Range<usize>| match trivia.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => trivia.push(range),
    };
    // `{` and `${` both close with `}`; true marks a template substitution.
    let mut braces: Vec<bool> = Vec::new();
    let (mut last, mut before) = (Token::Start, Token::Start);
    // A dynamic import's specifier must be the whole argument.
    let mut dynamic: Option<usize> = None;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            extend(index..index + 1);
            index += 1;
            continue;
        }
        if bytes[index..].starts_with(b"//") {
            let end = bytes[index..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |end| index + end);
            extend(index..end);
            index = end;
            continue;
        }
        if bytes[index..].starts_with(b"/*") {
            let end = find(bytes, index + 2, b"*/").ok_or("Unterminated comment.")? + 2;
            extend(index..end);
            index = end;
            continue;
        }
        if let Some(start) = dynamic.take() {
            if !matches!(byte, b')' | b',') {
                return Err(format!(
                    "Dynamic import of {:?} is not a plain string.",
                    &source[start..index]
                )
                .into());
            }
        }
        let token = match byte {
            b'\'' | b'"' => {
                let end = string(bytes, index)?;
                let range = index + 1..end - 1;
                let import = match (before, last) {
                    (_, Token::Word("from" | "import")) => true,
                    (Token::Word("import"), Token::Punct(b'(')) => {
                        dynamic = Some(index);
                        true
                    }
                    _ => false,
                };
                if import {
                    let specifier = &source[range.clone()];
                    if specifier.contains('\\') {
                        return Err(format!("Escaped import specifier {specifier:?}.").into());
                    }
                    found.push(Import {
                        range,
                        specifier: specifier.to_owned(),
                    });
                }
                index = end;
                Token::Value
            }
            b'`' => {
                index = template(bytes, index + 1, &mut braces)?;
                Token::Value
            }
            b'}' if braces.last() == Some(&true) => {
                braces.pop();
                index = template(bytes, index + 1, &mut braces)?;
                Token::Value
            }
            b'/' if regex_allowed(last) => {
                index = regex(bytes, index)?;
                Token::Value
            }
            byte if word_byte(byte) => {
                let start = index;
                while index < bytes.len() && word_byte(bytes[index]) {
                    index += 1;
                }
                if byte.is_ascii_digit() {
                    Token::Value
                } else {
                    Token::Word(&source[start..index])
                }
            }
            byte => {
                match byte {
                    b'{' => braces.push(false),
                    b'}' => {
                        braces.pop().ok_or("Unbalanced braces.")?;
                    }
                    _ => {}
                }
                index += 1;
                Token::Punct(byte)
            }
        };
        // A property named `import` or `from` is not the keyword.
        let token = match (last, token) {
            (Token::Punct(b'.'), Token::Word(_)) => Token::Value,
            _ => token,
        };
        (before, last) = (last, token);
    }
    if !braces.is_empty() {
        return Err("Unbalanced braces.".into());
    }
    if dynamic.is_some() {
        return Err("Unterminated dynamic import.".into());
    }
    Ok(Scan {
        imports: found,
        trivia,
    })
}

fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

fn regex_allowed(last: Token) -> bool {
    match last {
        Token::Start => true,
        Token::Word(word) => BEFORE_EXPRESSION.contains(&word),
        Token::Punct(byte) => !matches!(byte, b')' | b']' | b'}'),
        Token::Value => false,
    }
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

/// Returns the index just past the string literal starting at `start`.
fn string(bytes: &[u8], start: usize) -> Result<usize> {
    let quote = bytes[start];
    let mut index = start + 1;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' => index += 2,
            b'\n' => break,
            byte if byte == quote => return Ok(index + 1),
            _ => index += 1,
        }
    }
    Err("Unterminated string.".into())
}

/// Scans template text from `index` to its closing backtick, or to a `${`,
/// which it records in `braces`. Returns the index after either.
fn template(bytes: &[u8], mut index: usize, braces: &mut Vec<bool>) -> Result<usize> {
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' => index += 2,
            b'`' => return Ok(index + 1),
            b'$' if bytes.get(index + 1) == Some(&b'{') => {
                braces.push(true);
                return Ok(index + 2);
            }
            _ => index += 1,
        }
    }
    Err("Unterminated template literal.".into())
}

/// Returns the index just past the regular expression starting at `start`,
/// flags included.
fn regex(bytes: &[u8], start: usize) -> Result<usize> {
    let mut index = start + 1;
    let mut class = false;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' => index += 2,
            b'\n' => break,
            b'[' => {
                class = true;
                index += 1;
            }
            b']' => {
                class = false;
                index += 1;
            }
            b'/' if !class => {
                index += 1;
                while bytes.get(index).copied().is_some_and(word_byte) {
                    index += 1;
                }
                return Ok(index);
            }
            _ => index += 1,
        }
    }
    Err("Unterminated regular expression.".into())
}
