//! Keeping the latest page of a conversation true without reading it whole:
//! a page remembers the cursor it was read at, the conversation stream
//! announces each change with a newer cursor, and a read from the cursor
//! answers only the turns that changed.

use serde::Deserialize;

/// A row of a page, as the merge needs it.
pub(super) trait Row: Clone {
    fn id(&self) -> &str;
    fn seq(&self) -> u64;
    /// An open room discussion, which a page keeps however old it is.
    fn kept(&self) -> bool;
}

/// What a page read answers: the whole page, as older servers send it, or
/// the changes since a cursor.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Answer<T> {
    Whole(Vec<T>),
    Changes(Changes<T>),
}

#[derive(Deserialize)]
pub(super) struct Changes<T> {
    /// Empty when the server keeps no change notes.
    pub cursor: String,
    #[serde(default)]
    full: bool,
    /// The position of the page's oldest turn, when anything changed.
    floor: Option<u64>,
    turns: Vec<T>,
    #[serde(default)]
    removed: Vec<String>,
}

/// The page after `answer`, and the cursor it is current at (`None` when the
/// next read has to be whole).
pub(super) fn apply<T: Row>(rows: &[T], answer: Answer<T>) -> (Vec<T>, Option<String>) {
    let changes = match answer {
        Answer::Whole(rows) => return (rows, None),
        Answer::Changes(changes) => changes,
    };
    let cursor = Some(changes.cursor).filter(|cursor| !cursor.is_empty());
    if changes.full {
        return (changes.turns, cursor);
    }
    let mut page: Vec<T> = rows
        .iter()
        .filter(|row| {
            !changes.removed.iter().any(|id| id == row.id())
                && !changes.turns.iter().any(|turn| turn.id() == row.id())
        })
        .cloned()
        .collect();
    page.extend(changes.turns);
    if let Some(floor) = changes.floor {
        page.retain(|row| row.seq() >= floor || row.kept());
    }
    page.sort_by_key(Row::seq);
    (page, cursor)
}

/// The epoch and revision a cursor names.
fn position(cursor: &str) -> Option<(&str, u64)> {
    let (epoch, revision) = cursor.split_once('.')?;
    Some((epoch, revision.parse().ok()?))
}

/// Whether a page read at `applied` misses the change `announced` names.
pub(super) fn behind(applied: Option<&str>, announced: &str) -> bool {
    match (applied.and_then(position), position(announced)) {
        (Some((epoch, revision)), Some((now, newest))) => epoch != now || newest > revision,
        // A page read without a cursor, or a notice it cannot read: read.
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Deserialize)]
    struct Turn {
        id: String,
        seq: u64,
        #[serde(default)]
        text: String,
        history_page: Option<u8>,
    }

    impl Row for Turn {
        fn id(&self) -> &str {
            &self.id
        }
        fn seq(&self) -> u64 {
            self.seq
        }
        fn kept(&self) -> bool {
            self.history_page == Some(0)
        }
    }

    fn answer(raw: &str) -> Result<Answer<Turn>, serde_json::Error> {
        serde_json::from_str(raw)
    }

    fn ids(rows: &[Turn]) -> Vec<&str> {
        rows.iter().map(|turn| turn.id.as_str()).collect()
    }

    #[test]
    fn changes_replace_add_remove_and_age_out_turns() -> Result<(), serde_json::Error> {
        let (page, cursor) = apply(
            &[],
            answer(
                r#"{"cursor":"e.4","full":true,"turns":[{"id":"a","seq":1},{"id":"b","seq":2},{"id":"c","seq":3,"history_page":0}]}"#,
            )?,
        );
        assert_eq!(ids(&page), ["a", "b", "c"]);
        assert_eq!(cursor.as_deref(), Some("e.4"));
        let (page, cursor) = apply(
            &page,
            answer(
                r#"{"cursor":"e.7","full":false,"floor":2,"turns":[{"id":"d","seq":4},{"id":"b","seq":2,"text":"edited"}],"removed":["missing"]}"#,
            )?,
        );
        // `a` aged out below the floor; the open discussion `c` stays.
        assert_eq!(ids(&page), ["b", "c", "d"]);
        assert_eq!(page[0].text, "edited");
        assert_eq!(cursor.as_deref(), Some("e.7"));
        let (page, _) = apply(
            &page,
            answer(r#"{"cursor":"e.8","full":false,"turns":[],"removed":["c"]}"#)?,
        );
        assert_eq!(ids(&page), ["b", "d"]);
        Ok(())
    }

    #[test]
    fn an_older_server_answers_the_whole_page_and_no_cursor() -> Result<(), serde_json::Error> {
        let (page, cursor) = apply(&[], answer(r#"[{"id":"a","seq":1},{"id":"b","seq":2}]"#)?);
        assert_eq!(ids(&page), ["a", "b"]);
        assert_eq!(cursor, None);
        // A server without change notes answers whole pages with an empty one.
        let (_, cursor) = apply(&page, answer(r#"{"cursor":"","full":true,"turns":[]}"#)?);
        assert_eq!(cursor, None);
        Ok(())
    }

    #[test]
    fn a_page_reads_again_only_when_a_notice_is_newer_or_from_another_database() {
        assert!(!behind(Some("e.7"), "e.7"));
        assert!(!behind(Some("e.7"), "e.5"));
        assert!(behind(Some("e.7"), "e.8"));
        // The server's database was replaced, as by a restore.
        assert!(behind(Some("e.7"), "f.2"));
        assert!(behind(None, "e.1"));
        assert!(behind(Some("e.7"), "nonsense"));
    }
}
