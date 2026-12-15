//! What a request gets back: a page of rows or a list of tables, checked
//! against the size limits and written as JSON.

use super::json_size;
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::types::ValueRef;
use serde_json::{json, Value};
use std::io::{self, Write};

/// The largest integer a JavaScript number holds exactly; larger ones are
/// sent as text.
const EXACT_INTEGER: i64 = 9_007_199_254_740_991;

/// One value of a result row.
pub(super) enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    /// Base64 of a blob.
    Blob(String),
}

impl Cell {
    /// The cell for a SQLite value, or the raw bytes of a text that is not
    /// UTF-8.
    pub(super) fn new(value: ValueRef<'_>) -> Result<Self, &[u8]> {
        Ok(match value {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(n) => Self::Integer(n),
            ValueRef::Real(n) => Self::Real(n),
            ValueRef::Text(bytes) => {
                Self::Text(std::str::from_utf8(bytes).map_err(|_| bytes)?.to_owned())
            }
            ValueRef::Blob(bytes) => Self::Blob(STANDARD.encode(bytes)),
        })
    }

    /// The cell's size as the limits count it.
    pub(super) fn size(&self) -> usize {
        match self {
            Self::Null => 4,
            Self::Integer(n) if n.unsigned_abs() > EXACT_INTEGER.unsigned_abs() => {
                json_size::object([("integer", json_size::string(&n.to_string()))])
            }
            Self::Integer(n) => json_size::integer((*n).into()),
            Self::Real(n) => json_size::float_text(*n).len(),
            Self::Text(text) => json_size::string(text),
            Self::Blob(text) => json_size::object([("base64", json_size::string(text))]),
        }
    }

    fn json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Integer(n) if n.unsigned_abs() > EXACT_INTEGER.unsigned_abs() => {
                json!({"integer": n.to_string()})
            }
            Self::Integer(n) => json!(n),
            Self::Real(n) => json!(n),
            Self::Text(text) => json!(text),
            Self::Blob(text) => json!({"base64": text}),
        }
    }
}

/// A statement's columns, its first rows and how many rows it changed.
pub(super) struct Rows {
    pub(super) columns: Vec<String>,
    pub(super) rows: Vec<Vec<Cell>>,
    pub(super) truncated: bool,
    pub(super) changes: u64,
}

/// A request's result.
pub(super) enum Answer {
    Rows(Rows),
    /// A page of tables, with no floats to check.
    Tables(Value),
}

impl Answer {
    /// The result's size as the limits count it.
    pub(super) fn size(&self) -> usize {
        match self {
            Self::Rows(rows) => json_size::object([
                (
                    "columns",
                    json_size::list(rows.columns.iter().map(|c| json_size::string(c))),
                ),
                (
                    "rows",
                    json_size::list(
                        rows.rows
                            .iter()
                            .map(|row| json_size::list(row.iter().map(Cell::size))),
                    ),
                ),
                ("truncated", if rows.truncated { 4 } else { 5 }),
                ("changes", json_size::integer(rows.changes.into())),
            ]),
            Self::Tables(value) => json_size::value(value),
        }
    }

    /// The first value JSON cannot hold, in the order the result lists them.
    pub(super) fn unwritable(&self) -> Option<String> {
        let Self::Rows(rows) = self else {
            return None;
        };
        rows.rows.iter().flatten().find_map(|cell| match cell {
            Cell::Real(n) if !n.is_finite() => Some(format!(
                "Out of range float values are not JSON compliant: {}",
                if n.is_nan() {
                    "nan"
                } else if *n > 0.0 {
                    "inf"
                } else {
                    "-inf"
                }
            )),
            _ => None,
        })
    }

    fn json(&self) -> Value {
        match self {
            Self::Rows(rows) => json!({
                "columns": rows.columns,
                "rows": rows.rows.iter().map(|row| row.iter().map(Cell::json).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "truncated": rows.truncated,
                "changes": rows.changes,
            }),
            Self::Tables(value) => value.clone(),
        }
    }

    /// Writes `{"result": ..., "image": ...}`, the image as base64 or null.
    pub(super) fn write(&self, image: Option<&[u8]>, out: &mut impl Write) -> io::Result<()> {
        out.write_all(b"{\"result\":")?;
        serde_json::to_writer(&mut *out, &self.json())?;
        out.write_all(b",\"image\":")?;
        match image {
            Some(image) => {
                out.write_all(b"\"")?;
                let mut encoder = base64::write::EncoderWriter::new(&mut *out, &STANDARD);
                encoder.write_all(image)?;
                encoder.finish()?;
                drop(encoder);
                out.write_all(b"\"")?;
            }
            None => out.write_all(b"null")?,
        }
        out.write_all(b"}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_counts_its_size_and_writes_large_integers_as_text(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let answer = Answer::Rows(Rows {
            columns: vec!["a".into(), "b".into()],
            rows: vec![vec![
                Cell::Integer(EXACT_INTEGER + 1),
                Cell::Real(1e16),
                Cell::Text("é".into()),
                Cell::Blob("AA==".into()),
                Cell::Null,
            ]],
            truncated: false,
            changes: 0,
        });
        let counted = r#"{"columns": ["a", "b"], "rows": [[{"integer": "9007199254740992"}, 1e+16, "\u00e9", {"base64": "AA=="}, null]], "truncated": false, "changes": 0}"#;
        assert_eq!(answer.size(), counted.len());
        let mut out = Vec::new();
        answer.write(Some(b"\x01"), &mut out)?;
        let written: Value = serde_json::from_slice(&out)?;
        assert_eq!(
            written,
            json!({"result": {"columns": ["a", "b"], "rows": [[{"integer": "9007199254740992"}, 1e16, "é", {"base64": "AA=="}, null]], "truncated": false, "changes": 0}, "image": "AQ=="})
        );
        Ok(())
    }
}
