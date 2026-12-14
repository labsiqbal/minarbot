//! Find in a conversation: which messages contain a text, newest first, and
//! the history page that shows each one with the messages around it.
//!
//! The client shows one page of a conversation at a time, so Find answers
//! with turn IDs rather than turns: the cost is one pass over the
//! conversation's text, whatever its length, and the answer stays small.

use super::*;
use conversations::{clause, owner};

/// Matches returned per request; older ones follow with `before`.
const PAGE: i64 = 100;
/// The turns a history page holds (`GET .../turns`).
const HISTORY_PAGE: i64 = 100;
/// Newer turns shown after a match on its history page.
const AFTER: i64 = 10;

/// `GET /api/{kind}/{id}/turns/find?q=<text>[&before=<seq>]`:
/// `{count, matches: [{id, seq, page}], more}`. `count` counts every
/// matching turn; `matches` holds up to [`PAGE`] of them older than
/// `before`, newest first. `page` is the `before` position of the history
/// page that shows the match, or `null` when the latest page shows it.
pub fn read(db: &Connection, kind: &str, id: &str, q: &[(String, String)]) -> Result<Value> {
    owner(db, kind, id)?;
    if q.iter()
        .any(|(key, _)| !matches!(key.as_str(), "q" | "before"))
        || ["q", "before"]
            .iter()
            .any(|name| q.iter().filter(|(key, _)| key == name).count() > 1)
    {
        return Err(error(400, "Invalid find parameters."));
    }
    let text = param(q, "q").unwrap_or("");
    if text.trim().is_empty() || text.encode_utf16().count() > 200 {
        return Err(error(400, "Find needs 1 to 200 characters."));
    }
    let before = match param(q, "before") {
        None => i64::MAX,
        Some(raw) => raw
            .parse::<i64>()
            .ok()
            .filter(|seq| *seq > 0)
            .ok_or_else(|| error(400, "Invalid find position."))?,
    };
    // One pass over the conversation in order: each turn's position from
    // the newest and the turn `AFTER` places later, then the matches.
    let sql = format!(
        "WITH conversation AS(SELECT id,seq,text,reply,lead(seq,{AFTER}) OVER(ORDER BY seq) AS after,\
         row_number() OVER(ORDER BY seq DESC) AS newer FROM turns WHERE {}),\
         hits AS(SELECT id,seq,after,newer FROM conversation WHERE instr(lower(text),lower(?1))>0 \
         OR instr(lower(coalesce(reply,'')),lower(?1))>0) \
         SELECT (SELECT count(*) FROM hits) AS count,id,seq,CASE WHEN newer<={HISTORY_PAGE} THEN NULL ELSE after END AS page \
         FROM hits WHERE seq<?3 ORDER BY seq DESC LIMIT ?4",
        clause(kind).replace("=?", "=?2")
    );
    let mut rows = all(db, &sql, rusqlite::params![text, id, before, PAGE + 1])?;
    let count = match rows.first() {
        Some(row) => row["count"].as_i64().unwrap_or(0),
        None if before == i64::MAX => 0,
        None => all(
            db,
            &format!(
                "SELECT count(*) AS count FROM turns WHERE {} AND(instr(lower(text),lower(?1))>0 \
                 OR instr(lower(coalesce(reply,'')),lower(?1))>0)",
                clause(kind).replace("=?", "=?2")
            ),
            rusqlite::params![text, id],
        )?
        .first()
        .and_then(|row| row["count"].as_i64())
        .unwrap_or(0),
    };
    let more = rows.len() as i64 > PAGE;
    rows.truncate(PAGE as usize);
    let matches = rows
        .into_iter()
        .map(|row| json!({"id": row["id"], "seq": row["seq"], "page": row["page"]}))
        .collect::<Vec<_>>();
    Ok(json!({"count": count, "matches": matches, "more": more}))
}
