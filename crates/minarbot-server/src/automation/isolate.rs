//! One item of an automation pass, such as a due routine or a workflow run,
//! is handled on its own, so an item that cannot go ahead does not hold
//! back the rest of the pass.

use super::Result;
use rusqlite::Connection;

/// Runs `work` for one item inside its own savepoint. When `work` fails or
/// panics, everything it wrote is undone and `failed` records the reason on
/// the item, so the next pass does not meet it again. A failure that asks
/// to be repeated, such as a failed save, is only undone: the next pass
/// tries the item again. The rest of the pass goes ahead either way.
/// Returns what `work` returned, or `None` when it failed. Only a failing
/// savepoint, which means the database itself is unusable, ends the pass.
pub(super) fn item<T>(
    db: &Connection,
    work: impl FnOnce() -> Result<T>,
    failed: impl FnOnce(&str) -> Result<()>,
) -> Result<Option<T>> {
    db.execute_batch("SAVEPOINT automation_item")?;
    let reason = match crate::supervisor::caught_sync(work) {
        Some(Ok(value)) => {
            db.execute_batch("RELEASE automation_item")?;
            return Ok(Some(value));
        }
        Some(Err(failure)) if failure.retryable => {
            db.execute_batch("ROLLBACK TO automation_item; RELEASE automation_item")?;
            eprintln!("Automation will try an item again: {}", failure.message);
            return Ok(None);
        }
        Some(Err(failure)) => failure.message,
        None => crate::supervisor::INTERNAL_ERROR.to_owned(),
    };
    db.execute_batch("ROLLBACK TO automation_item")?;
    if !matches!(
        crate::supervisor::caught_sync(|| failed(&reason)),
        Some(Ok(()))
    ) {
        db.execute_batch("ROLLBACK TO automation_item")?;
        eprintln!("Automation could not record why an item failed: {reason}");
    }
    db.execute_batch("RELEASE automation_item")?;
    Ok(None)
}
