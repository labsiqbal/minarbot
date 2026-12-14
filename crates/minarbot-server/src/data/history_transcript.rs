//! The transcript snapshot a new conversation or a fork starts from.

use super::*;

pub(super) fn bounded(v: &str, max: usize, truncated: &mut bool) -> usize {
    let mut length = v.encode_utf16().count();
    while super::wire::slice(v, 0..length).len() > max {
        length /= 2;
        *truncated = true;
    }
    length
}
pub fn transcript(db: &Connection, kind: &str, id: &str, cutoff: i64) -> Result<String> {
    let rows=all(db,&format!("SELECT id,agent,text,coalesce(reply,(SELECT s.text FROM provider_streams s JOIN provider_calls c ON c.seq=s.call WHERE c.turn=turns.id AND s.text<>'' ORDER BY c.seq DESC LIMIT 1)) AS reply,status,created FROM turns WHERE {} AND seq<=? AND status IN('done','failed','cancelled','interrupted') ORDER BY seq DESC LIMIT 41",clause(kind)),rusqlite::params![id,cutoff])?;
    let truncated = rows.len() > 40;
    let mut turns = rows.into_iter().take(40).collect::<Vec<_>>();
    turns.reverse();
    for t in &mut turns {
        let guidance=all(db,"SELECT id,text,attachments FROM turns WHERE dispatch_target=? AND dispatch_mode='steer' AND status='done' ORDER BY seq",[string(t,"id")])?;
        t["guidance"] = json!(guidance).to_string().into();
    }
    let scope = format!("{kind}:{id}");
    let summary = if table(db, "compaction_sources")?
        && exists(
            db,
            "SELECT 1 FROM compaction_sources s LEFT JOIN turns t ON t.seq=s.seq WHERE s.scope=? AND(s.seq>? OR t.seq IS NULL OR t.revision<>s.revision OR t.status<>s.status) LIMIT 1",
            rusqlite::params![scope, cutoff],
        )? {
        Value::Null
    } else {
        row(
            db,
            "compactions",
            "SELECT summary FROM compactions WHERE scope=? AND through<?",
            rusqlite::params![scope, cutoff + 1],
        )?["summary"]
            .clone()
    };
    let inherited = if kind == "threads" {
        one(
            db,
            "SELECT transcript FROM context_transfers WHERE target_thread=?",
            [id],
        )?
    } else {
        None
    };
    let inherited = inherited
        .map(|v| v["transcript"].clone())
        .unwrap_or(Value::Null);
    Ok(fit(&turns, &summary, &inherited, truncated))
}
/// Encodes the transcript snapshot of `turns` (oldest first, the cutoff turn
/// last): each text is bounded, then the oldest turns are left out until the
/// snapshot fits in 128 KiB. The cutoff turn always stays.
pub(super) fn fit(
    turns: &[Value],
    summary: &Value,
    inherited: &Value,
    mut truncated: bool,
) -> String {
    // Bound each text once: leaving out older turns never changes a bound.
    const LIMITS: [(&str, usize); 3] = [("text", 16000), ("reply", 24000), ("guidance", 16000)];
    let mut bounds = Vec::new();
    for turn in turns {
        let mut lengths = [None; 3];
        for (length, (key, max)) in lengths.iter_mut().zip(LIMITS) {
            *length = turn[key]
                .as_str()
                .map(|text| bounded(text, max, &mut truncated));
        }
        bounds.push(lengths);
    }
    let inherited_length = inherited
        .as_str()
        .map(|text| bounded(text, 24000, &mut truncated));
    // The snapshot without the turns before `start`.
    let encode = |start: usize| {
        let snapshot = json!({"summary":summary,"inherited":inherited,"turns":turns[start..],"truncated":truncated || start > 0});
        let mut rules = Vec::new();
        for (turn, lengths) in snapshot["turns"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(&bounds[start..])
        {
            for ((key, _), length) in LIMITS.iter().zip(lengths) {
                if let Some(length) = length {
                    rules.push((&turn[*key], 0..*length));
                }
            }
        }
        if let Some(length) = inherited_length {
            rules.push((&snapshot["inherited"], 0..length));
        }
        super::wire::json(&snapshot, &rules)
    };
    // Each left-out turn shortens the snapshot, so a binary search finds the
    // first start that fits instead of encoding every shorter snapshot.
    let starts = (0..turns.len().saturating_sub(1)).collect::<Vec<_>>();
    let start = starts.partition_point(|&start| encode(start).len() > 128 * 1024);
    encode(start)
}
