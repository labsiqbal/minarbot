//! Locks for state that requests and tasks share.
//!
//! A `std` lock is poisoned when a thread panics while holding it, and every
//! later `lock` then fails. In a server that runs for weeks that turns one bug
//! into a lasting outage of whatever the lock guards, so these locks ignore
//! poisoning: the next caller gets the data as the panicking holder left it.
//! Critical sections in the server change their data in one step or leave it
//! valid between steps. A lock whose data a half-finished update can corrupt
//! repairs it itself, as `db::Shared` does by rolling back an open transaction.
#![allow(clippy::disallowed_types)]

use std::sync::{MutexGuard, PoisonError, RwLockReadGuard, RwLockWriteGuard, TryLockError};

#[derive(Default, Debug)]
pub(crate) struct Mutex<T: ?Sized>(std::sync::Mutex<T>);

impl<T> Mutex<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self(std::sync::Mutex::new(value))
    }
}

impl<T: ?Sized> Mutex<T> {
    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The guard, or `None` while another holder has the lock.
    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        match self.0.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct RwLock<T: ?Sized>(std::sync::RwLock<T>);

impl<T: ?Sized> RwLock<T> {
    pub(crate) fn read(&self) -> RwLockReadGuard<'_, T> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn write(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_while_a_lock_is_held_leaves_its_data_usable() {
        let counter = Mutex::new(1);
        let names = RwLock::<Vec<&str>>::default();
        names.write().push("first");
        let outcome = std::panic::catch_unwind(|| {
            *counter.lock() += 1;
            let mut written = names.write();
            written.push("second");
            let _counted = counter.lock();
            panic!("panic while both locks are held");
        });
        assert!(outcome.is_err());
        *counter.lock() += 1;
        names.write().push("third");
        assert_eq!(*counter.lock(), 3);
        assert_eq!(*names.read(), ["first", "second", "third"]);
    }
}
