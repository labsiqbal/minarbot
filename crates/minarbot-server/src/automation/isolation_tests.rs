//! One due routine that cannot start does not hold back the others.

use super::*;
use crate::turns::test_support::Fixture;

type TestResult<T = ()> = crate::db::Result<T>;

const EPOCH: i64 = 1_795_334_400_000;
const HOUR: i64 = 3_600_000;

fn checked<T>(value: Result<T>) -> TestResult<T> {
    value.map_err(|failure| failure.message.into())
}

/// Two agents on a ready provider instance, each with an hourly routine
/// that is due: `broken` (due first) and `healthy`.
fn due_routines() -> TestResult<Fixture> {
    let fixture = Fixture::open()?;
    fixture.state.database.lock()?.connection.execute_batch(&format!(
        "INSERT INTO provider_instances(id,kind,display_name,binary_path) VALUES('work','codex','Work','/bin/true');
         UPDATE agents SET provider_instance='work';
         INSERT INTO agents(id,name,model,instructions,provider_instance) VALUES('other','Other','model','','work');
         INSERT INTO routines(id,agent,name,prompt,next_at,interval_ms,enabled) VALUES
           ('broken','agent','Broken','Check A',{},{HOUR},1),
           ('healthy','other','Healthy','Check B',{},{HOUR},1);",
        EPOCH - 2000,
        EPOCH - 1000,
    ))?;
    Ok(fixture)
}

/// Each run of `routine` as (turn status, turn error).
fn runs(db: &Connection, routine: &str) -> TestResult<Vec<(String, Option<String>)>> {
    let mut statement = db.prepare(
        "SELECT t.status,t.error FROM routine_runs r JOIN turns t ON t.id=r.turn
         JOIN threads h ON h.id=t.thread WHERE r.routine=? ORDER BY t.seq",
    )?;
    let rows = statement
        .query_map([routine], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn next_at(db: &Connection, routine: &str) -> TestResult<i64> {
    Ok(db.query_row(
        "SELECT next_at FROM routines WHERE id=?",
        [routine],
        |row| row.get(0),
    )?)
}

#[test]
fn a_routine_that_panics_fails_alone_once_per_scheduled_run() -> TestResult {
    crate::supervisor::install_hook();
    let fixture = due_routines()?;
    let state = &fixture.state;
    let guard = state.database.lock()?;
    let db = &guard.connection;
    let fire = |state: &AppState, db: &Connection, r: &Value| {
        if r["id"] == "broken" {
            panic!("routine panic 5c2e");
        }
        routines::fire(state, db, r)
    };
    checked(routines::tick_with(state, db, fire))?;
    assert_eq!(runs(db, "healthy")?, [("queued".to_owned(), None)]);
    assert_eq!(
        runs(db, "broken")?,
        [(
            "failed".to_owned(),
            Some(crate::supervisor::INTERNAL_ERROR.to_owned())
        )]
    );
    assert_eq!(next_at(db, "broken")?, EPOCH - 2000 + HOUR);
    checked(routines::tick_with(state, db, fire))?;
    assert_eq!(
        runs(db, "broken")?.len(),
        1,
        "failed again before its next run"
    );
    assert_eq!(runs(db, "healthy")?.len(), 1);
    Ok(())
}

fn count(db: &Connection, sql: &str) -> TestResult<i64> {
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

#[test]
fn an_item_that_fails_is_undone_and_its_failure_recorded() -> TestResult {
    let fixture = Fixture::open()?;
    let guard = fixture.state.database.lock()?;
    let db = &guard.connection;
    db.execute_batch("CREATE TABLE notes(text TEXT NOT NULL)")?;
    let outcome = checked(isolate::item(
        db,
        || -> Result<()> {
            db.execute("INSERT INTO notes VALUES('half done')", [])?;
            Err(error(503, "Agent is not ready."))
        },
        |reason| {
            db.execute("INSERT INTO notes VALUES(?)", [reason])?;
            Ok(())
        },
    ))?;
    assert_eq!(outcome, None);
    assert_eq!(
        db.query_row("SELECT group_concat(text) FROM notes", [], |row| row
            .get::<_, String>(0))?,
        "Agent is not ready."
    );
    Ok(())
}

#[test]
fn an_item_that_fails_to_save_is_undone_for_the_next_pass() -> TestResult {
    let fixture = Fixture::open()?;
    let guard = fixture.state.database.lock()?;
    let db = &guard.connection;
    db.execute_batch("CREATE TABLE notes(text TEXT NOT NULL)")?;
    let outcome = checked(isolate::item(
        db,
        || -> Result<()> {
            db.execute("INSERT INTO notes VALUES('half done')", [])?;
            Err(Failure::storage())
        },
        |reason| {
            db.execute("INSERT INTO notes VALUES(?)", [reason])?;
            Ok(())
        },
    ))?;
    assert_eq!(outcome, None);
    assert_eq!(count(db, "SELECT count(*) FROM notes")?, 0);
    Ok(())
}

#[test]
fn an_item_whose_failure_cannot_be_recorded_is_undone_and_skipped() -> TestResult {
    crate::supervisor::install_hook();
    let fixture = Fixture::open()?;
    let guard = fixture.state.database.lock()?;
    let db = &guard.connection;
    db.execute_batch("CREATE TABLE notes(text TEXT NOT NULL)")?;
    let outcome = checked(isolate::item(
        db,
        || -> Result<()> { panic!("item panic 9d41") },
        |reason| {
            db.execute("INSERT INTO notes VALUES(?)", [reason])?;
            panic!("record panic 9d41")
        },
    ))?;
    assert_eq!(outcome, None);
    assert_eq!(count(db, "SELECT count(*) FROM notes")?, 0);
    let kept = checked(isolate::item(db, || Ok(7), |_| Ok(())))?;
    assert_eq!(kept, Some(7));
    Ok(())
}

#[test]
fn a_workflow_schedule_that_cannot_start_fails_alone() -> TestResult {
    let fixture = due_routines()?;
    let state = &fixture.state;
    {
        let guard = state.database.lock()?;
        // Saved before chat app triggers were removed: it can no longer run.
        guard.connection.execute_batch(&format!(
            r#"UPDATE routines SET enabled=0 WHERE id='broken';
             INSERT INTO workflows(id,agent,name,revision) VALUES('chat','agent','Chat digest',1);
             INSERT INTO workflow_versions VALUES('chat',1,'{{"trigger":{{"kind":"chat"}},"entry":"out","maxSteps":5,"nodes":[{{"id":"out","kind":"output"}}]}}');
             INSERT INTO workflow_schedules VALUES('chat',1,{},{HOUR},'',1);"#,
            EPOCH - 3000,
        ))?;
    }
    checked(pass(state))?;
    let guard = state.database.lock()?;
    let db = &guard.connection;
    assert_eq!(runs(db, "healthy")?, [("queued".to_owned(), None)]);
    let (status, error): (String, String) = db.query_row(
        "SELECT r.status,r.error FROM workflow_occurrences o JOIN workflow_runs r ON r.id=o.run WHERE o.workflow='chat' AND o.scheduled_at=?",
        [EPOCH - 3000],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(
        (status.as_str(), error.as_str()),
        ("failed", workflows::validation::REMOVED_CONNECTION)
    );
    assert_eq!(
        count(
            db,
            "SELECT next_at FROM workflow_schedules WHERE workflow='chat'"
        )?,
        EPOCH - 3000 + HOUR
    );
    Ok(())
}
