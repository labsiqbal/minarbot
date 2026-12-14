//! The latest page of a conversation read from a cursor: only the turns that
//! changed since it, so an open conversation that is current reads none.
//!
//! The answer names the new `cursor`. With `full`, `turns` is the whole
//! latest page. Otherwise `turns` holds the changed turns of the page,
//! `removed` the turns that left it, and `floor` (when anything changed) the
//! position of its oldest turn: a page keeps a turn below it only when the
//! turn is an open room discussion (`history_page` 0), as a whole page would.

use super::*;
use crate::data::changes::{self, Since};

pub(super) fn read(
    state: &AppState,
    db: &Connection,
    kind: &str,
    id: &str,
    after: &str,
) -> Result<Value> {
    let (cursor, since) = changes::since(db, &changes::conversation(kind, id), after)?;
    let (changed, mut removed) = match since {
        Since::Full => {
            let turns = super::page(state, db, kind, id, &[])?;
            return Ok(json!({"cursor":cursor,"full":true,"turns":turns}));
        }
        Since::Turns { changed, removed } => (changed, removed),
    };
    if changed.is_empty() && removed.is_empty() {
        return Ok(json!({"cursor":cursor,"full":false,"turns":[],"removed":[]}));
    }
    let floor = floor(db, kind, id)?;
    let mut turns = Vec::new();
    if !changed.is_empty() {
        let rows = changed_rows(db, kind, id, &changed)?;
        let below = rows.iter().any(|row| row["seq"].as_i64() < Some(floor));
        let open = if kind == "channels" && below {
            open_discussions(db, id)?
        } else {
            Vec::new()
        };
        for mut row in rows {
            let turn = string(&row, "id").to_owned();
            if row["seq"].as_i64() >= Some(floor) {
                if kind == "channels" {
                    row["history_page"] = json!(1);
                }
                turns.push(row);
            } else if open.contains(&turn) {
                row["history_page"] = json!(0);
                turns.push(row);
            } else {
                removed.push(turn);
            }
        }
        super::decorate_page(state, db, kind, id, &mut turns)?;
    }
    Ok(json!({"cursor":cursor,"full":false,"floor":floor,"turns":turns,"removed":removed}))
}

/// The position of the oldest turn of the latest page, or 0 when the
/// conversation has fewer turns than a page.
fn floor(db: &Connection, kind: &str, id: &str) -> Result<i64> {
    Ok(one(
        db,
        &format!(
            "SELECT seq FROM turns WHERE {} ORDER BY seq DESC LIMIT 1 OFFSET 99",
            clause(kind)
        ),
        [id],
    )?
    .and_then(|row| row["seq"].as_i64())
    .unwrap_or(0))
}

/// The turns of `ids` that are in this conversation, oldest first.
fn changed_rows(db: &Connection, kind: &str, id: &str, ids: &[String]) -> Result<Vec<Value>> {
    let ids = json!(ids).to_string();
    if kind == "channels" {
        all(db, "SELECT turns.*,coalesce(agents.name,'Deleted agent') AS agent_name FROM turns LEFT JOIN agents ON agents.id=turns.agent WHERE turns.id IN(SELECT value FROM json_each(?)) AND turns.channel=? ORDER BY turns.seq", rusqlite::params![ids, id])
    } else {
        all(
            db,
            &format!(
                "SELECT * FROM turns WHERE id IN(SELECT value FROM json_each(?)) AND {} ORDER BY seq",
                clause(kind)
            ),
            rusqlite::params![ids, id],
        )
    }
}

/// The room discussions of a channel with work still open, which its latest
/// page shows however old they are.
fn open_discussions(db: &Connection, channel: &str) -> Result<Vec<String>> {
    Ok(all(db, "SELECT turns.id FROM turns WHERE turns.channel=? AND(turns.status IN('queued','running') OR turns.id IN(SELECT root FROM room_turns JOIN turns t ON t.id=room_turns.turn WHERE t.channel=? AND t.status IN('queued','running')))", [channel, channel])?
        .into_iter()
        .map(|row| string(&row, "id").to_owned())
        .collect())
}
