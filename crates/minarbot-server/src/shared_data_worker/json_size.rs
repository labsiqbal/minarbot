//! The size limits on a worker answer count the answer's JSON text as the
//! limits were first written: `", "` and `": "` between items, every
//! character outside printable ASCII escaped (`\uXXXX`, two of them past the
//! Basic Multilingual Plane), and floats in their shortest form with a
//! decimal point or an exponent (`1.0`, `1e+16`, `1e-05`). Counting this
//! text, not the more compact text the worker writes, keeps the limits where
//! they were for every result.

use serde_json::Value;

/// The length of `text` as a JSON string, quotes included.
pub(super) fn string(text: &str) -> usize {
    2 + text
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
            ' '..='~' => 1,
            c if u32::from(c) > 0xffff => 12,
            _ => 6,
        })
        .sum::<usize>()
}

/// The length of a list of items of the given lengths.
pub(super) fn list(items: impl IntoIterator<Item = usize>) -> usize {
    let (count, total) = items
        .into_iter()
        .fold((0_usize, 0_usize), |(count, total), item| {
            (count + 1, total + item)
        });
    2 + total + 2 * count.saturating_sub(1)
}

/// The length of an object with the given keys and value lengths.
pub(super) fn object<'a>(entries: impl IntoIterator<Item = (&'a str, usize)>) -> usize {
    list(
        entries
            .into_iter()
            .map(|(key, value)| string(key) + 2 + value),
    )
}

/// The length of an integer.
pub(super) fn integer(value: i128) -> usize {
    value.to_string().len()
}

/// A float as the limits count it, infinities included.
pub(super) fn float_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    // Rust writes the shortest digits that read back as the same float.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits = mantissa.replace('.', "");
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    if !(-4 < point && point <= 16) {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent = point - 1;
        let sign_of_exponent = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{first}{fraction}e{sign_of_exponent}{:02}",
            exponent.abs()
        );
    }
    if point <= 0 {
        let zeros = "0".repeat(usize::try_from(-point).unwrap_or(0));
        format!("{sign}0.{zeros}{digits}")
    } else if point >= count {
        let zeros = "0".repeat(usize::try_from(point - count).unwrap_or(0));
        format!("{sign}{digits}{zeros}.0")
    } else {
        let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or(0));
        format!("{sign}{whole}.{fraction}")
    }
}

/// The length of a JSON value.
pub(super) fn value(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => {
            if let Some(n) = number.as_i64() {
                integer(n.into())
            } else if let Some(n) = number.as_u64() {
                integer(n.into())
            } else {
                float_text(number.as_f64().unwrap_or(0.0)).len()
            }
        }
        Value::String(text) => string(text),
        Value::Array(items) => list(items.iter().map(self::value)),
        Value::Object(entries) => object(entries.iter().map(|(k, v)| (k.as_str(), self::value(v)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_read_as_their_shortest_form() {
        for (value, text) in [
            (1.0, "1.0"),
            (-0.0, "-0.0"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (123_456_789_012_345_680.0, "1.2345678901234568e+17"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1.25e-7, "1.25e-07"),
            (1e100, "1e+100"),
            (f64::MAX, "1.7976931348623157e+308"),
            (5e-324, "5e-324"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_eq!(float_text(value), text);
        }
    }

    #[test]
    fn text_counts_escapes() {
        assert_eq!(
            string("a\"\\\n\u{1}\u{7f}é😀"),
            2 + 1 + 2 + 2 + 2 + 6 + 6 + 6 + 12
        );
    }

    #[test]
    fn containers_count_separators() {
        let value_ = json!({"columns": ["a", "b"], "rows": [], "x": {}, "n": null, "t": true});
        assert_eq!(
            value(&value_),
            r#"{"columns": ["a", "b"], "rows": [], "x": {}, "n": null, "t": true}"#.len()
        );
    }
}
