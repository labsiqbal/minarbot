//! Timestamp parsing and duration formatting for turn timelines.

pub(super) fn parse_ms(ts: Option<&str>) -> Option<f64> {
    let ts = ts.filter(|s| !s.is_empty())?;
    #[cfg(target_arch = "wasm32")]
    {
        let ms = js_sys::Date::parse(ts);
        ms.is_finite().then_some(ms)
    }
    #[cfg(not(target_arch = "wasm32"))]
    parse_iso_utc_ms(ts)
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_iso_utc_ms(ts: &str) -> Option<f64> {
    let ts = ts.trim();
    let (date, rest) = ts.split_once('T')?;
    let mut dp = date.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: i64 = dp.next()?.parse().ok()?;
    let day: i64 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_part = rest
        .strip_suffix('Z')
        .or_else(|| rest.strip_suffix("+00:00"))?;
    let (hms, frac) = match time_part.split_once('.') {
        Some((h, f)) => (h, f),
        None => (time_part, ""),
    };
    let mut tp = hms.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp.next()?.parse().ok()?;
    if tp.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        let mut padded = frac.chars().take(3).collect::<String>();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded.parse().ok()?
    };
    // Howard Hinnant's civil-from-days inverse for UTC epoch seconds.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total_ms = ((days * 86_400 + hour * 3_600 + min * 60 + sec) * 1000) + ms;
    Some(total_ms as f64)
}

pub(super) fn earlier_ts(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ms(Some(&a)), parse_ms(Some(&b))) {
            (Some(am), Some(bm)) if bm < am => Some(b),
            _ => Some(a),
        },
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub(super) fn later_ts(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => match (parse_ms(Some(&a)), parse_ms(Some(&b))) {
            (Some(am), Some(bm)) if bm > am => Some(b),
            _ => Some(a),
        },
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub(in crate::conversation) fn format_duration_ms(elapsed_ms: f64) -> Option<String> {
    if !elapsed_ms.is_finite() {
        return None;
    }
    let seconds = (elapsed_ms / 1000.0).max(0.0).floor() as u64;
    Some(match seconds {
        0 => "<1s".to_owned(),
        1..=59 => format!("{seconds}s"),
        60..=3599 => {
            let mins = seconds / 60;
            let rem = seconds % 60;
            if rem == 0 {
                format!("{mins}m")
            } else {
                format!("{mins}m {rem}s")
            }
        }
        _ => format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60),
    })
}
