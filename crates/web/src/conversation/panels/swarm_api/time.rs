use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub(in super::super) fn normalize_timestamp_ms(raw: i64) -> i64 {
    if raw == 0 {
        0
    } else if raw.abs() > 1_000_000_000_000 {
        raw
    } else {
        raw.saturating_mul(1000)
    }
}

pub(super) fn de_timestamp_ms<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = opt else {
        return Ok(0);
    };
    if let Some(n) = value.as_i64() {
        return Ok(normalize_timestamp_ms(n));
    }
    if let Some(n) = value.as_u64() {
        return Ok(normalize_timestamp_ms(n.min(i64::MAX as u64) as i64));
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() {
            return Ok(normalize_timestamp_ms(f as i64));
        }
    }
    if let Some(raw) = value.as_str() {
        let trimmed = raw.trim();
        if let Ok(parsed) = trimmed.parse::<i64>() {
            return Ok(normalize_timestamp_ms(parsed));
        }
        return Ok(parse_iso_ms(trimmed).unwrap_or(0));
    }
    Ok(0)
}

#[cfg(target_arch = "wasm32")]
pub(in super::super) fn parse_iso_ms(raw: &str) -> Option<i64> {
    let parsed = js_sys::Date::parse(raw);
    parsed.is_finite().then_some(parsed as i64)
}

#[cfg(not(target_arch = "wasm32"))]
pub(in super::super) fn parse_iso_ms(raw: &str) -> Option<i64> {
    // Minimal RFC3339 parser for native unit tests (YYYY-MM-DDTHH:MM:SSZ).
    let (date, rest) = raw.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time = rest.trim_end_matches('Z').split('.').next()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    let days = (year - 1970) * 365 + (month - 1) * 30 + (day - 1);
    Some(((days * 86_400) + hour * 3600 + min * 60 + sec) * 1000)
}

pub(in super::super) fn format_clock_ms(ms: i64) -> String {
    let norm = normalize_timestamp_ms(ms);
    if norm <= 0 {
        return "--:--".into();
    }
    #[cfg(target_arch = "wasm32")]
    let (h24, mins) = {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(norm as f64));
        (date.get_hours(), date.get_minutes())
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (h24, mins) = {
        let total_secs = (norm / 1000).rem_euclid(86_400);
        (
            (total_secs / 3600) as u32,
            ((total_secs % 3600) / 60) as u32,
        )
    };
    let (h12, suffix) = match h24 {
        0 => (12, "AM"),
        1..=11 => (h24, "AM"),
        12 => (12, "PM"),
        _ => (h24 - 12, "PM"),
    };
    format!("{h12}:{mins:02} {suffix}")
}

pub(in super::super) fn format_elapsed_ms(delta_ms: i64) -> String {
    let secs = (delta_ms.max(0)) / 1000;
    if secs < 60 {
        format!("+{secs}s")
    } else if secs < 3600 {
        format!("+{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("+{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_seconds_and_milliseconds_and_formats_elapsed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_timestamp_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(normalize_timestamp_ms(1_700_000_000_123), 1_700_000_000_123);
        assert_eq!(format_elapsed_ms(0), "+0s");
        assert_eq!(format_elapsed_ms(14_500), "+14s");
        assert_eq!(format_elapsed_ms(78_000), "+1m 18s");
        assert_eq!(format_elapsed_ms(3_840_000), "+1h 04m");
        Ok(())
    }
}
