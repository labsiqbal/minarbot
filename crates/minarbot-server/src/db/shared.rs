//! The server's one database connection, shared by every request and task.
#![allow(clippy::disallowed_types)]

use super::Database;
use rusqlite::Connection;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, MutexGuard, OnceLock, PoisonError,
};

thread_local! {
    /// Addresses of the `Shared` databases this thread holds.
    static HELD: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The server's database behind a mutex that refuses a second lock from the
/// thread already holding it. A plain `std::sync::Mutex` deadlocks there, and
/// with two runtime workers one stuck lock stops every request.
///
/// A panic while the database is held costs only the work that panicked: the
/// guard rolls back a transaction left open, by rusqlite or by hand, and the
/// next caller gets the connection as if the work had never started.
pub struct Shared {
    database: std::sync::Mutex<Database>,
    changes: Changes,
}

/// What `Shared::on_change` needs to tell a change from a commit that
/// changed nothing.
#[derive(Default)]
struct Changes {
    listener: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// Set by the connection's commit hook.
    committed: Arc<AtomicBool>,
    /// The connection's `total_changes()` when a lock was last released.
    seen: AtomicU64,
}

#[derive(Debug)]
pub enum LockError {
    Reentered(&'static std::panic::Location<'static>),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reentered(at) => write!(f, "database lock re-entered at {at}"),
        }
    }
}

impl std::error::Error for LockError {}

impl Shared {
    pub fn new(database: Database) -> Self {
        Self {
            database: std::sync::Mutex::new(database),
            changes: Changes::default(),
        }
    }

    /// Calls `listener` when a lock is released after work under it
    /// committed a change. A commit that changed no row calls nothing, so a
    /// background loop that finds nothing to do wakes nobody. Rows changed
    /// and rolled back call nothing either. Only the first listener counts.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> super::Result<()> {
        let mut guard = self.lock()?;
        let committed = self.changes.committed.clone();
        guard.connection.commit_hook(Some(move || {
            committed.store(true, Ordering::Relaxed);
            false
        }))?;
        self.changes
            .seen
            .store(guard.connection.total_changes(), Ordering::Relaxed);
        let _ = self.changes.listener.set(Box::new(listener));
        Ok(())
    }

    pub fn into_inner(self) -> Database {
        let database = self
            .database
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        recover(&database.connection);
        database
    }

    #[track_caller]
    pub fn lock(&self) -> std::result::Result<Guard<'_>, LockError> {
        self.hold(true)
    }

    /// A lock whose commits call no `on_change` listener: for upkeep that
    /// only removes or rearranges what no reader shows, so nobody wakes to
    /// look for a change that is not there.
    #[track_caller]
    pub fn lock_unannounced(&self) -> std::result::Result<Guard<'_>, LockError> {
        self.hold(false)
    }

    #[track_caller]
    fn hold(&self, announce: bool) -> std::result::Result<Guard<'_>, LockError> {
        let address = self as *const Self as usize;
        if HELD
            .try_with(|held| held.borrow().contains(&address))
            .unwrap_or(false)
        {
            let error = LockError::Reentered(std::panic::Location::caller());
            // Tests fail on the spot; a release server fails one request.
            if cfg!(debug_assertions) {
                panic!("{error}");
            }
            eprintln!("Minarbot: {error}");
            return Err(error);
        }
        let guard = self.database.lock().unwrap_or_else(|poisoned| {
            // The panicking holder's guard rolled back already; this repeats
            // it in case that rollback failed, then forgets the panic.
            let guard = poisoned.into_inner();
            recover(&guard.connection);
            self.database.clear_poison();
            guard
        });
        let _ = HELD.try_with(|held| held.borrow_mut().push(address));
        Ok(Guard {
            guard,
            address,
            changes: &self.changes,
            announce,
        })
    }
}

/// Undoes what a panic left on the connection: an open transaction, and
/// foreign keys that a migration turned off for its duration.
fn recover(connection: &Connection) {
    if !connection.is_autocommit() {
        let _ = connection.execute_batch("ROLLBACK");
    }
    let _ = connection.execute_batch("PRAGMA foreign_keys=ON");
}

pub struct Guard<'a> {
    guard: MutexGuard<'a, Database>,
    address: usize,
    changes: &'a Changes,
    /// Whether a change committed under this guard calls the listener.
    announce: bool,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            recover(&self.guard.connection);
        }
        if let Some(listener) = self.changes.listener.get() {
            let total = self.guard.connection.total_changes();
            let changed = self.changes.seen.swap(total, Ordering::Relaxed) != total;
            if self.changes.committed.swap(false, Ordering::Relaxed) && changed && self.announce {
                listener();
            }
        }
        let _ = HELD.try_with(|held| {
            let mut held = held.borrow_mut();
            if let Some(index) = held.iter().rposition(|address| *address == self.address) {
                held.swap_remove(index);
            }
        });
    }
}

impl std::ops::Deref for Guard<'_> {
    type Target = Database;
    fn deref(&self) -> &Database {
        &self.guard
    }
}

impl std::ops::DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Database {
        &mut self.guard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Result;

    fn shared_memory() -> Result<Shared> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE notes(value TEXT)")?;
        Ok(Shared::new(Database {
            connection,
            _guard: None,
        }))
    }

    fn notes(shared: &Shared) -> Result<i64> {
        let guard = shared.lock()?;
        Ok(guard
            .connection
            .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))?)
    }

    #[test]
    fn a_panic_while_the_database_is_held_leaves_a_working_connection() -> Result<()> {
        let shared = shared_memory()?;
        let by_hand = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(guard) = shared.lock() {
                let _ = guard.connection.execute_batch(
                    "PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE; INSERT INTO notes VALUES('by hand')",
                );
                panic!("panic inside a transaction begun by hand");
            }
        }));
        assert!(by_hand.is_err());
        {
            let guard = shared.lock()?;
            assert!(guard.connection.is_autocommit());
            let foreign_keys: i64 =
                guard
                    .connection
                    .pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
            assert_eq!(foreign_keys, 1);
        }
        assert_eq!(notes(&shared)?, 0);

        let guarded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(mut guard) = shared.lock() {
                if let Ok(transaction) = guard.connection.transaction() {
                    let _ = transaction.execute("INSERT INTO notes VALUES('guarded')", []);
                    panic!("panic inside a rusqlite transaction");
                }
            }
        }));
        assert!(guarded.is_err());
        assert!(shared.lock()?.connection.is_autocommit());
        assert_eq!(notes(&shared)?, 0);

        shared
            .lock()?
            .connection
            .execute("INSERT INTO notes VALUES('after')", [])?;
        assert_eq!(notes(&shared)?, 1);
        assert_eq!(
            shared
                .into_inner()
                .connection
                .query_row("SELECT count(*) FROM notes", [], |row| row.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn upkeep_under_an_unannounced_lock_wakes_nobody() -> Result<()> {
        let shared = shared_memory()?;
        let calls = std::sync::Arc::new(AtomicU64::new(0));
        let counted = calls.clone();
        shared.on_change(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        })?;
        shared
            .lock_unannounced()?
            .connection
            .execute("INSERT INTO notes VALUES('quiet')", [])?;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        // The quiet change is not announced later either.
        drop(shared.lock()?);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        shared
            .lock()?
            .connection
            .execute("INSERT INTO notes VALUES('seen')", [])?;
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        Ok(())
    }
}
