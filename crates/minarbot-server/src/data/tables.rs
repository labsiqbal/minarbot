//! Which tables a connection has, answered from one read of its schema while
//! a page of turns is assembled. Each turn row asks about many tables, and
//! the schema table has no index on names.

use super::*;
use std::{cell::RefCell, collections::HashSet};

thread_local! {
    /// The connection being read (by address) and its tables.
    static KNOWN: RefCell<Option<(usize, HashSet<String>)>> = const { RefCell::new(None) };
}

/// While this lives, `table` answers for its connection from one lookup.
/// Hold it only for work that creates and drops no tables.
pub(crate) struct Known {
    previous: Option<(usize, HashSet<String>)>,
}

impl Drop for Known {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = KNOWN.try_with(|known| *known.borrow_mut() = previous);
    }
}

fn address(db: &Connection) -> usize {
    db as *const Connection as usize
}

pub(crate) fn remember(db: &Connection) -> Result<Known> {
    let names = all(db, "SELECT name FROM sqlite_schema WHERE type='table'", [])?
        .into_iter()
        .map(|row| string(&row, "name").to_owned())
        .collect();
    let previous = KNOWN
        .try_with(|known| known.borrow_mut().replace((address(db), names)))
        .ok()
        .flatten();
    Ok(Known { previous })
}

/// The remembered answer for `db`, if `remember` holds one.
pub(super) fn known(db: &Connection, name: &str) -> Option<bool> {
    KNOWN
        .try_with(|known| {
            known
                .borrow()
                .as_ref()
                .filter(|(at, _)| *at == address(db))
                .map(|(_, names)| names.contains(name))
        })
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::super::tests::setup_seeded_board;
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SCHEMA_READS: AtomicUsize = AtomicUsize::new(0);

    fn count(event: TraceEvent<'_>) {
        if matches!(event, TraceEvent::Stmt(_, sql) if sql.contains("sqlite_schema")) {
            SCHEMA_READS.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Reads a page of `turns` turns in one conversation and returns how
    /// often the page asked the schema table.
    fn schema_reads(turns: usize) -> crate::db::Result<usize> {
        let env = setup_seeded_board()?;
        let mut guard = env.1.database.lock()?;
        for n in 0..turns {
            guard.connection.execute(
                "INSERT INTO turns(id,agent,thread,text,reply,status,created) VALUES(?,'nadia','th-ask','Ask','Answer','done','2026-12-10T10:00Z')",
                [format!("page-turn-{n}")],
            )?;
        }
        guard
            .connection
            .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))?;
        let before = SCHEMA_READS.load(Ordering::Relaxed);
        let page = crate::data::history::read(&env.1, &guard.connection, "threads", "th-ask", &[])
            .map_err(|failure| failure.message)?;
        let reads = SCHEMA_READS.load(Ordering::Relaxed) - before;
        guard
            .connection
            .trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;
        assert!(page.to_string().contains("page-turn-0"), "{page}");
        Ok(reads)
    }

    #[test]
    fn a_page_of_turns_reads_the_schema_once_however_long_it_is() -> crate::db::Result<()> {
        let short = schema_reads(1)?;
        let long = schema_reads(40)?;
        assert_eq!(short, long, "schema reads grow with the page");
        assert!(long <= 2, "{long} schema reads for one page");
        Ok(())
    }
}
