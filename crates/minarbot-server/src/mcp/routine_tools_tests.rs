//! An agent pauses, resumes and updates a loop it created.

use super::*;
use crate::turns::test_support::Fixture;
use serde_json::{json, Value};

type TestResult<T = ()> = crate::db::Result<T>;

const LOOP: &str = "6f1d2c3b-4a5e-4f60-8a7b-9c0d1e2f3a4b";
const HOUR: i64 = 3_600_000;

/// `root` is running with a session, and its agent owns an hourly loop.
fn hourly_loop(fixture: &Fixture) -> TestResult<Value> {
    let guard = fixture.state.database.lock()?;
    initialize(&guard.connection).map_err(|failure| failure.message)?;
    guard.connection.execute_batch(&format!(
        "UPDATE turns SET status='running' WHERE id='root';
         INSERT INTO mcp_server_tokens(id,token_hash,kind,name,agent,turn,scopes,created,request_digest)
           VALUES('session','hash','session','','agent','root','[]',0,'');
         INSERT INTO routines(id,agent,name,prompt,next_at,interval_ms,enabled) VALUES('{LOOP}','agent','Loop · Check','Check',{},{HOUR},1);
         INSERT INTO routine_loops(routine,request,max_runs) VALUES('{LOOP}','{{}}',20);",
        1_795_334_400_000 + HOUR,
    ))?;
    Ok(json!({"id": "session", "kind": "session", "agent": "agent", "turn": "root"}))
}

/// The loop's (enabled, interval_ms, name, revision).
fn current(fixture: &Fixture) -> TestResult<(i64, i64, String, i64)> {
    Ok(fixture.state.database.lock()?.connection.query_row(
        "SELECT enabled,interval_ms,name,revision FROM routines WHERE id=?",
        [LOOP],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?)
}

async fn call(fixture: &Fixture, c: &Value, name: &str, a: Value) -> TestResult<Value> {
    features::run(&fixture.state, c, name, &a)
        .await
        .map_err(|failure| format!("{name}: {}", failure.message).into())
}

#[tokio::test]
async fn an_agent_pauses_resumes_and_updates_its_loop() -> TestResult {
    let fixture = Fixture::open()?;
    let c = hourly_loop(&fixture)?;
    let request = |n: u8| format!("0000000{n}-0000-4000-8000-000000000000");
    call(
        &fixture,
        &c,
        "pause_routine",
        json!({"requestId": request(1), "routine": LOOP, "revision": 1}),
    )
    .await?;
    assert_eq!(current(&fixture)?, (0, HOUR, "Loop · Check".to_owned(), 2));
    call(
        &fixture,
        &c,
        "resume_routine",
        json!({"requestId": request(2), "routine": LOOP, "revision": 2}),
    )
    .await?;
    assert_eq!(current(&fixture)?, (1, HOUR, "Loop · Check".to_owned(), 3));
    call(
        &fixture,
        &c,
        "update_routine",
        json!({"requestId": request(3), "routine": LOOP, "revision": 3, "name": "Loop · Recheck"}),
    )
    .await?;
    assert_eq!(
        current(&fixture)?,
        (1, HOUR, "Loop · Recheck".to_owned(), 4)
    );
    Ok(())
}
