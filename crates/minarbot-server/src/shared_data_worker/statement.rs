//! One statement per request: where the first statement ends, what may follow
//! it, and how the request's parameters bind to it.

use super::Failure;
use rusqlite::{types::Value as Sql, Statement};
use serde_json::Value;

pub(super) const ONE_STATEMENT: &str = "You can only execute one statement at a time.";

/// Where SQLite stops reading the first statement of `sql`: just past the
/// semicolon that ends it, or the end of the text. Leading semicolons are
/// empty statements SQLite skips, and a trigger's body keeps its own
/// semicolons up to `END`. Text SQLite cannot read is left to SQLite to
/// report, so only text that prepares needs an exact answer here.
pub(super) fn first_statement_end(sql: &str) -> usize {
    let bytes = sql.as_bytes();
    let mut state = State::Start;
    let mut at = 0;
    while at < bytes.len() {
        let (length, token) = token(&bytes[at..]);
        at += length.max(1);
        state = match (state, token) {
            (_, Token::Space) => state,
            (State::Start, Token::Semi) => State::Start,
            (State::Trigger | State::TriggerSemi, Token::Semi) => State::TriggerSemi,
            (_, Token::Semi) => return at,
            (state, token) => state.next(token),
        };
    }
    bytes.len()
}

/// Whether the text after the first statement holds anything but spaces
/// and comments.
pub(super) fn has_more(tail: &str) -> bool {
    let bytes = tail.as_bytes();
    let mut at = 0;
    while let Some(&c) = bytes.get(at) {
        match c {
            b' ' | b'\t' | b'\x0c' | b'\n' | b'\r' => at += 1,
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                match bytes[at + 2..].iter().position(|&c| c == b'\n') {
                    Some(end) => at += 2 + end + 1,
                    None => return false,
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                match bytes[at + 2..].windows(2).position(|w| w == b"*/") {
                    Some(end) => at += 2 + end + 2,
                    None => return false,
                }
            }
            _ => return true,
        }
    }
    false
}

/// The statement states SQLite's own check for a complete statement uses.
#[derive(Clone, Copy)]
enum State {
    Start,
    Normal,
    Explain,
    Create,
    Trigger,
    TriggerSemi,
    End,
}

impl State {
    fn next(self, token: Token) -> Self {
        use State::*;
        match (self, token) {
            (Start, Token::Explain) => Explain,
            (Start | Explain, Token::Create) => Create,
            (Explain, Token::Other) => Explain,
            (Create, Token::Temp) => Create,
            (Create, Token::Trigger) => Trigger,
            (TriggerSemi, Token::End) => End,
            (Trigger | TriggerSemi | End, _) => Trigger,
            _ => Normal,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Token {
    Space,
    Semi,
    Explain,
    Create,
    Temp,
    Trigger,
    End,
    Other,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn is_id(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// The length and kind of the token at the start of `z`, as SQLite's
/// tokenizer reads it.
fn token(z: &[u8]) -> (usize, Token) {
    let at = |i: usize| z.get(i).copied().unwrap_or(0);
    match at(0) {
        b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' => (
            z.iter().position(|&c| !is_space(c)).unwrap_or(z.len()),
            Token::Space,
        ),
        b'-' if at(1) == b'-' => (
            z.iter().position(|&c| c == b'\n').unwrap_or(z.len()),
            Token::Space,
        ),
        b'/' if at(1) == b'*' && at(2) != 0 => {
            let end = z[2..].windows(2).position(|w| w == b"*/");
            (end.map_or(z.len(), |end| end + 4), Token::Space)
        }
        b';' => (1, Token::Semi),
        delimiter @ (b'\'' | b'"' | b'`') => {
            let mut i = 1;
            while i < z.len() {
                if z[i] == delimiter {
                    if at(i + 1) == delimiter {
                        i += 1;
                    } else {
                        return (i + 1, Token::Other);
                    }
                }
                i += 1;
            }
            (z.len(), Token::Other)
        }
        b'[' => (
            z.iter()
                .position(|&c| c == b']')
                .map_or(z.len(), |end| end + 1),
            Token::Other,
        ),
        b'?' => (
            1 + z[1..].iter().take_while(|c| c.is_ascii_digit()).count(),
            Token::Other,
        ),
        b'$' | b'@' | b':' | b'#' => (variable(z), Token::Other),
        b'x' | b'X' if at(1) == b'\'' => {
            let mut i = 2 + z[2..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
            if at(i) != b'\'' || !i.is_multiple_of(2) {
                while at(i) != 0 && at(i) != b'\'' {
                    i += 1;
                }
            }
            (if at(i) != 0 { i + 1 } else { i }, Token::Other)
        }
        c if is_id(c) => {
            let length = z.iter().position(|&c| !is_id(c)).unwrap_or(z.len());
            let word = &z[..length];
            let keyword = |name: &[u8]| word.eq_ignore_ascii_case(name);
            let token = if keyword(b"create") {
                Token::Create
            } else if keyword(b"trigger") {
                Token::Trigger
            } else if keyword(b"temp") || keyword(b"temporary") {
                Token::Temp
            } else if keyword(b"end") {
                Token::End
            } else if keyword(b"explain") {
                Token::Explain
            } else {
                Token::Other
            };
            (length, token)
        }
        _ => (1, Token::Other),
    }
}

/// A named parameter (`:a`, `@a`, `$a`, `#a`), with the Tcl forms `$a(...)`
/// and `$a::b` whose text may hold a semicolon.
fn variable(z: &[u8]) -> usize {
    let at = |i: usize| z.get(i).copied().unwrap_or(0);
    let mut letters = 0;
    let mut i = 1;
    while i < z.len() {
        let c = z[i];
        if is_id(c) {
            letters += 1;
        } else if c == b'(' && letters > 0 {
            i += 1;
            while at(i) != 0 && !is_space(at(i)) && at(i) != b')' {
                i += 1;
            }
            if at(i) == b')' {
                i += 1;
            }
            return i;
        } else if c == b':' && at(i + 1) == b':' {
            i += 1;
        } else {
            break;
        }
        i += 1;
    }
    i
}

/// Binds the request's parameters: a list (or text, one character each) by
/// position, an object by name.
pub(super) fn bind(
    statement: Option<&mut Statement<'_>>,
    parameters: Option<&Value>,
) -> Result<(), Failure> {
    let needed = statement.as_ref().map_or(0, |s| s.parameter_count());
    let empty = Value::Array(Vec::new());
    let positional: Vec<Value> = match parameters.unwrap_or(&empty) {
        Value::Array(items) => items.clone(),
        Value::String(text) => text.chars().map(|c| Value::String(c.into())).collect(),
        Value::Object(names) => {
            let Some(statement) = statement else {
                return Ok(());
            };
            for index in 1..=needed {
                let Some(name) = statement.parameter_name(index) else {
                    return Err(Failure::Answer(format!(
                        "Binding {index} has no name, but you supplied a dictionary (which has only names)."
                    )));
                };
                let key = name.get(1..).unwrap_or_default().to_owned();
                let Some(value) = names.get(&key) else {
                    return Err(Failure::Answer(format!(
                        "You did not supply a value for binding parameter :{key}."
                    )));
                };
                bind_one(statement, index, value)?;
            }
            return Ok(());
        }
        _ => {
            return Err(Failure::Answer(
                "parameters are of unsupported type".to_owned(),
            ))
        }
    };
    if positional.len() != needed {
        return Err(Failure::Answer(format!(
            "Incorrect number of bindings supplied. The current statement uses {needed}, and there are {} supplied.",
            positional.len()
        )));
    }
    if let Some(statement) = statement {
        for (index, value) in positional.iter().enumerate() {
            bind_one(statement, index + 1, value)?;
        }
    }
    Ok(())
}

/// Binds one JSON value: booleans as 0 or 1, numbers as integers when written
/// without a fraction or exponent.
pub(super) fn bind_one(
    statement: &mut Statement<'_>,
    index: usize,
    value: &Value,
) -> Result<(), Failure> {
    statement.raw_bind_parameter(index, sql_value(index, value)?)?;
    Ok(())
}

/// The SQLite value for a JSON value bound at `index`.
pub(super) fn sql_value(index: usize, value: &Value) -> Result<Sql, Failure> {
    Ok(match value {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            Sql::Integer(n.as_i64().ok_or_else(|| {
                Failure::Answer("Python int too large to convert to SQLite INTEGER".to_owned())
            })?)
        }
        Value::Number(n) => Sql::Real(n.as_f64().unwrap_or(0.0)),
        Value::String(text) => Sql::Text(text.clone()),
        Value::Array(_) | Value::Object(_) => {
            let kind = if value.is_array() { "list" } else { "dict" };
            return Err(Failure::Answer(format!(
                "Error binding parameter {index}: type '{kind}' is not supported"
            )));
        }
    })
}

/// The error for a text value that is not UTF-8, as the worker first wrote
/// it: at most 198 bytes, the text up to its first NUL, and every byte past
/// ASCII shown as a replacement character.
pub(super) fn undecodable(column: &str, text: &[u8]) -> String {
    let text = text.split(|&b| b == 0).next().unwrap_or_default();
    let mut message = b"Could not decode to UTF-8 column '".to_vec();
    message.extend_from_slice(column.as_bytes());
    message.extend_from_slice(b"' with text '");
    message.extend_from_slice(text);
    message.push(b'\'');
    message.truncate(198);
    message
        .iter()
        .map(|&b| {
            if b.is_ascii() {
                char::from(b)
            } else {
                '\u{fffd}'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_statement_ends_where_sqlite_stops_reading() {
        for (sql, first) in [
            ("SELECT 1", "SELECT 1"),
            ("SELECT 1; SELECT 2", "SELECT 1;"),
            (";;SELECT 1; x", ";;SELECT 1;"),
            ("SELECT 'a;b'; x", "SELECT 'a;b';"),
            ("SELECT 'it''s;'; x", "SELECT 'it''s;';"),
            ("SELECT \"a;\", `b;`, [c;]; x", "SELECT \"a;\", `b;`, [c;];"),
            ("SELECT 1 -- ;\n; x", "SELECT 1 -- ;\n;"),
            ("SELECT 1 /* ; */; x", "SELECT 1 /* ; */;"),
            ("SELECT $a(;), :b::c(;); x", "SELECT $a(;), :b::c(;);"),
            ("SELECT $a( ;); x", "SELECT $a( ;"),
            ("SELECT x'3b'; x", "SELECT x'3b';"),
            ("SELECT a$b; x", "SELECT a$b;"),
            (
                "CREATE TEMP TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; SELECT CASE WHEN 1 THEN 2 END; END; x",
                "CREATE TEMP TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; SELECT CASE WHEN 1 THEN 2 END; END;",
            ),
            ("EXPLAIN CREATE TRIGGER t BEGIN SELECT 1; END; x", "EXPLAIN CREATE TRIGGER t BEGIN SELECT 1; END;"),
            ("CREATE TABLE trigger(a); x", "CREATE TABLE trigger(a);"),
            ("CREATE TABLE \"trigger\"(a); x", "CREATE TABLE \"trigger\"(a);"),
            ("-- only", "-- only"),
        ] {
            assert_eq!(&sql[..first_statement_end(sql)], first, "{sql:?}");
        }
    }

    #[test]
    fn only_spaces_and_comments_may_follow() {
        for tail in [
            "",
            " \t\n\r\x0c",
            "-- note",
            "-- a\n /* b */ ",
            "/* open",
            "--",
        ] {
            assert!(!has_more(tail), "{tail:?}");
        }
        for tail in [";", "\x0b", " x", "-- a\n;", "/* b */;", "-", "/"] {
            assert!(has_more(tail), "{tail:?}");
        }
    }

    #[test]
    fn an_undecodable_text_names_its_column_and_bytes() {
        assert_eq!(
            undecodable("c", b"a\xffb\0c"),
            "Could not decode to UTF-8 column 'c' with text 'a\u{fffd}b'"
        );
        assert_eq!(undecodable("c", &[b'x'; 300]).len(), 198);
    }
}
