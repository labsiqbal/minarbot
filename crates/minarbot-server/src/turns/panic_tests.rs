use super::*;

#[test]
fn a_panic_while_the_running_turns_are_held_leaves_them_usable() -> crate::db::Result<()> {
    let runtime = Runtime::new()?;
    let held = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _active = runtime.active.lock();
        panic!("panic while the running turns are held");
    }));
    assert!(held.is_err());
    let stopped = runtime
        .private_inputs("turn")
        .err()
        .ok_or("A turn that is not running has no inputs")?;
    assert_eq!(
        (stopped.status, stopped.message.as_str()),
        (409, "The task has stopped.")
    );
    assert!(checked(runtime.running("turn"))?.is_none());
    Ok(())
}

fn checked<T>(value: Result<T>) -> crate::db::Result<T> {
    value.map_err(|failure| failure.message.into())
}

#[tokio::test]
async fn a_turn_that_panics_ends_as_failed_and_frees_its_slot() -> crate::db::Result<()> {
    crate::supervisor::install_hook();
    let fixture = super::test_support::Fixture::open()?;
    let state = &fixture.state;
    state
        .database
        .lock()?
        .connection
        .execute("UPDATE turns SET status='running' WHERE id='root'", [])?;
    let task = {
        let mut active = state.turns.active.lock();
        running::run_reserved_with(state, &mut active, "root".to_owned(), panicking_turn)
    };
    task.await?;
    let (status, error): (String, String) = state.database.lock()?.connection.query_row(
        "SELECT status,error FROM turns WHERE id='root'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(
        (status.as_str(), error.as_str()),
        ("failed", crate::supervisor::INTERNAL_ERROR)
    );
    assert!(state.turns.active.lock().is_empty());
    Ok(())
}

/// A turn whose failure cannot be saved says so in the log instead of
/// staying "running" without a word.
#[tokio::test]
async fn a_failure_that_cannot_be_saved_is_logged() -> crate::db::Result<()> {
    let fixture = super::test_support::Fixture::open()?;
    let state = &fixture.state;
    state.database.lock()?.connection.execute_batch(
        "UPDATE turns SET status='running' WHERE id='root';
         CREATE TRIGGER refuse_failure BEFORE UPDATE OF status ON turns WHEN NEW.status='failed'
         BEGIN SELECT RAISE(ABORT,'running_rs_refused_failure'); END;",
    )?;
    let task = {
        let mut active = state.turns.active.lock();
        running::run_reserved_with(state, &mut active, "root".to_owned(), |_, _| async {
            Err(error(500, "The engine stopped."))
        })
    };
    task.await?;
    let logged = crate::web::tests::logged("running_rs_refused_failure");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("turns/running.rs"), "{logged:?}");
    assert!(state.turns.active.lock().is_empty());
    Ok(())
}

async fn panicking_turn(_: AppState, _: String) -> Result<()> {
    panic!("turn panic 6be1")
}
