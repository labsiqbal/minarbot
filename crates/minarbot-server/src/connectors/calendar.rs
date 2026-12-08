use super::*;
use chrono::{DateTime, Datelike, Utc};
use chrono_tz::Tz;
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace("\r\n", "\\n")
        .replace(['\r', '\n'], "\\n")
        .replace(',', "\\,")
        .replace(';', "\\;")
}
fn parse_u8(raw: &str, max: u8) -> Option<u8> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u8>().ok().filter(|v| *v <= max)
}
/// Parses simple daily (`M H * * *`), weekday (`M H * * 1-5`), or weekly
/// (`M H * * D[,D...]`) 5-field or 6-field cron expressions.
/// Returns `(five_field_expr, weekdays)` where `weekdays` is `None` for daily.
fn parse_simple_cron(expression: &str) -> Option<(String, Option<[bool; 7]>)> {
    let parts: Vec<&str> = expression.split_whitespace().collect();
    let (min_s, hour_s, dom, mon, dow) = match parts.as_slice() {
        [m, h, dom, mon, dow] => (*m, *h, *dom, *mon, *dow),
        [sec, m, h, dom, mon, dow] => {
            parse_u8(sec, 59)?;
            (*m, *h, *dom, *mon, *dow)
        }
        _ => return None,
    };
    parse_u8(min_s, 59)?;
    parse_u8(hour_s, 23)?;
    if dom != "*" || mon != "*" {
        return None;
    }
    let five = format!("{min_s} {hour_s} {dom} {mon} {dow}");
    if dow == "*" {
        return Some((five, None));
    }
    let mut days = [false; 7];
    for term in dow.split(',') {
        if term.is_empty() || term.contains('/') {
            return None;
        }
        if let Some((a, b)) = term.split_once('-') {
            let start = parse_u8(a, 7)?;
            let end = parse_u8(b, 7)?;
            if start > end {
                return None;
            }
            for d in start..=end {
                days[(d % 7) as usize] = true;
            }
        } else {
            let d = parse_u8(term, 7)?;
            days[(d % 7) as usize] = true;
        }
    }
    if days.iter().all(|v| *v) {
        Some((five, None))
    } else if days.iter().any(|v| *v) {
        Some((five, Some(days)))
    } else {
        None
    }
}
fn cron_rrule(days: Option<[bool; 7]>, at: i64, zone_name: &str) -> String {
    let Some(days) = days else {
        return "FREQ=DAILY".to_owned();
    };
    let shift = match (
        DateTime::<Utc>::from_timestamp_millis(at),
        zone_name.parse::<Tz>(),
    ) {
        (Some(utc_dt), Ok(tz)) => {
            let utc_dow = utc_dt.weekday().num_days_from_sunday() as i32;
            let local_dow = utc_dt.with_timezone(&tz).weekday().num_days_from_sunday() as i32;
            (utc_dow - local_dow).rem_euclid(7) as usize
        }
        _ => 0,
    };
    let mut shifted = [false; 7];
    for (idx, active) in days.iter().enumerate() {
        if *active {
            shifted[(idx + shift) % 7] = true;
        }
    }
    const ORDER: [(usize, &str); 7] = [
        (1, "MO"),
        (2, "TU"),
        (3, "WE"),
        (4, "TH"),
        (5, "FR"),
        (6, "SA"),
        (0, "SU"),
    ];
    let byday = ORDER
        .iter()
        .filter_map(|(idx, label)| shifted[*idx].then_some(*label))
        .collect::<Vec<_>>()
        .join(",");
    format!("FREQ=WEEKLY;BYDAY={byday}")
}
pub fn render(db: &Connection, entries: &[Value], now: i64) -> Result<String> {
    let stamp = |at| {
        db.query_row(
            "SELECT strftime('%Y%m%dT%H%M%SZ',?/1000.0,'unixepoch')",
            [at],
            |r| r.get::<_, String>(0),
        )
        .map_err(Failure::from)
    };
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//Minarbot//Routines//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
    ];
    let mut notes = vec![];
    for row in entries {
        let spec = if row["schedule_json"].is_string() {
            crate::data::json(&row["schedule_json"])?
        } else {
            row["schedule"].clone()
        };
        let (at, rrule) = if spec["kind"] == "cron" {
            let expr = string(&spec, "expression");
            let Some((five_field, days)) = parse_simple_cron(expr) else {
                notes.push(format!(
                    "Omitted cron routine \"{}\": cron recurrence cannot be represented safely.",
                    string(row, "name")
                ));
                continue;
            };
            let zone_name = row["zone"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| string(row, "schedule_zone"));
            let at = match row["pendingDueAt"]
                .as_i64()
                .or_else(|| row["next_at"].as_i64())
                .or_else(|| {
                    let tz = if zone_name.is_empty() {
                        "UTC"
                    } else {
                        zone_name
                    };
                    crate::automation::schedule::next_cron(&five_field, tz, now, true).ok()
                }) {
                Some(at) => at,
                None => {
                    notes.push(format!(
                        "Omitted cron routine \"{}\": cron recurrence cannot be represented safely.",
                        string(row, "name")
                    ));
                    continue;
                }
            };
            (at, Some(cron_rrule(days, at, zone_name)))
        } else {
            let interval = row["interval_ms"].as_i64().unwrap_or(0);
            if interval > 2147483647_i64 * 1000 {
                notes.push(format!(
                    "Omitted routine \"{}\": interval exceeds the calendar limit.",
                    string(row, "name")
                ));
                continue;
            }
            let at = if spec["kind"] == "once" {
                match row["pendingDueAt"].as_i64().or_else(|| {
                    crate::automation::schedule::once(
                        &spec,
                        row["zone"]
                            .as_str()
                            .unwrap_or_else(|| string(row, "schedule_zone")),
                    )
                    .ok()
                }) {
                    Some(at) => at,
                    None => {
                        notes.push(format!("Omitted routine \"{}\": home device time zone cannot resolve its schedule.",string(row,"name")));
                        continue;
                    }
                }
            } else {
                row["next_at"].as_i64().ok_or_else(Failure::storage)?
            };
            let rule = (interval != 0)
                .then(|| format!("FREQ=SECONDLY;INTERVAL={}", interval as f64 / 1000.0));
            (at, rule)
        };
        lines.extend([
            "BEGIN:VEVENT".to_owned(),
            // An existing calendar import identifies this event by its full UID.
            format!("UID:{}@minarbot.local", string(row, "id")),
            format!("DTSTAMP:{}", stamp(now)?),
            format!("SEQUENCE:{}", row["revision"]),
            format!("DTSTART:{}", stamp(at)?),
            format!("SUMMARY:{}", escape(string(row, "name"))),
        ]);
        if let Some(rule) = rrule {
            lines.push(format!("RRULE:{rule}"));
        }
        lines.push("END:VEVENT".to_owned());
    }
    if !notes.is_empty() {
        lines.push(format!("X-WR-CALDESC:{}", escape(&notes.join(" "))));
    }
    lines.push("END:VCALENDAR".to_owned());
    let mut body = String::new();
    for line in lines {
        let mut width = 0;
        for c in line.chars() {
            if width + c.len_utf8() > 75 {
                body.push_str("\r\n ");
                width = 1;
            }
            body.push(c);
            width += c.len_utf8();
        }
        body.push_str("\r\n");
    }
    Ok(body)
}
pub fn export(db: &Connection, owner: &str, now: i64) -> Result<Response> {
    crate::data::agents::read(db, owner)?;
    let entries=all(db,"SELECT * FROM routines WHERE agent=? AND enabled=1 AND trigger='schedule' ORDER BY next_at",[owner])?;
    download(db, &entries, now)
}
pub fn download(db: &Connection, entries: &[Value], now: i64) -> Result<Response> {
    Response::builder()
        .header("Content-Type", "text/calendar; charset=utf-8")
        .header(
            "Content-Disposition",
            "attachment; filename=\"minarbot-routines.ics\"",
        )
        .body(axum::body::Body::from(render(db, entries, now)?))
        .map_err(|_| Failure::storage())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_exports_current_home_clock_or_retained_pending_time() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let mut entry = json!({
            "id": "schedule",
            "name": "First check",
            "revision": 2,
            "next_at": 1_710_037_800_000_i64,
            "schedule": {"kind": "once", "date": "2024-03-10", "time": "02:30"},
            "zone": "America/New_York",
        });
        let render = |entry: &Value| super::render(&db, std::slice::from_ref(entry), 0);
        assert!(render(&entry)?.contains("DTSTART:20240310T070000Z"));
        entry["zone"] = json!("UTC");
        assert!(render(&entry)?.contains("DTSTART:20240310T023000Z"));
        entry["pendingDueAt"] = json!(1_710_037_800_000_i64);
        entry["zone"] = json!("America/New_York");
        assert!(render(&entry)?.contains("DTSTART:20240310T023000Z"));
        Ok(())
    }

    #[test]
    fn cron_exports_daily_weekdays_and_weekly_rrules() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let entries = vec![
            json!({
                "id": "daily-5",
                "name": "Daily idea",
                "revision": 1,
                "next_at": 1_773_021_600_000_i64, // 2026-03-09T02:00:00Z (09:00 Asia/Jakarta Mon)
                "schedule": {"kind": "cron", "expression": "0 9 * * *"},
                "zone": "Asia/Jakarta"
            }),
            json!({
                "id": "daily-6",
                "name": "Daily 6-field",
                "revision": 1,
                "next_at": 1_773_021_600_000_i64,
                "schedule": {"kind": "cron", "expression": "0 0 9 * * *"},
                "zone": "UTC"
            }),
            json!({
                "id": "weekdays",
                "name": "Standup",
                "revision": 1,
                "next_at": 1_773_021_600_000_i64,
                "schedule": {"kind": "cron", "expression": "0 9 * * 1-5"},
                "zone": "Asia/Jakarta"
            }),
            json!({
                "id": "weekly-shift",
                "name": "Early Monday Jakarta",
                "revision": 1,
                "next_at": 1_772_996_400_000_i64, // 2026-03-08T19:00:00Z (Sun UTC = Mon 02:00 +07)
                "schedule": {"kind": "cron", "expression": "0 2 * * 1"},
                "zone": "Asia/Jakarta"
            }),
            json!({
                "id": "monthly",
                "name": "First of month",
                "revision": 1,
                "next_at": 1_773_021_600_000_i64,
                "schedule": {"kind": "cron", "expression": "0 9 1 * *"},
                "zone": "UTC"
            }),
        ];
        let body = super::render(&db, &entries, 0)?;
        assert!(body.contains("UID:daily-5@minarbot.local\r\n"));
        assert!(body.contains("UID:daily-6@minarbot.local\r\n"));
        assert!(body.contains("RRULE:FREQ=DAILY\r\n"));
        assert!(body.contains("RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR\r\n"));
        assert!(body.contains("UID:weekly-shift@minarbot.local\r\n"));
        assert!(body.contains("RRULE:FREQ=WEEKLY;BYDAY=SU\r\n"));
        assert!(!body.contains("UID:monthly@minarbot.local\r\n"));
        assert!(body.contains("Omitted cron routine \"First of month\""));
        Ok(())
    }
}
