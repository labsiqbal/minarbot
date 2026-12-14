//! `wait_task`: a turn waits in place for a task it delegated.

use super::{
    features::authorize,
    {error, one, string, AppState, Failure},
};
use crate::turns::messaging;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Failure>;

/// Waits up to `a.timeoutSeconds` for the task `a.taskId` that `turn`
/// delegated, and returns its status. The turn is marked waiting meanwhile
/// and is back in its real state on every way out of the wait.
pub(super) async fn wait(
    state: &AppState,
    c: &Value,
    name: &str,
    a: &Value,
    turn: &Value,
) -> Result<Value> {
    // Registered before the durable row exists, so `messaging::settle`
    // leaves this wait to the call until it returns.
    let _blocking = messaging::BlockingWait::start(string(a, "taskId"));
    let secs = a["timeoutSeconds"].as_u64().unwrap_or(30).clamp(1, 300);
    let mut parked = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let delivery = one(
            db,
            "SELECT delivery FROM delegation_tasks WHERE id=?",
            [string(a, "taskId")],
        )?
        .ok_or_else(|| error(404, "Task not found."))?;
        let mut parked = Parked {
            state,
            turn: string(turn, "id").to_owned(),
            task: string(a, "taskId").to_owned(),
            delivery: string(&delivery, "delivery").to_owned(),
            wait: uuid::Uuid::new_v4().to_string(),
            parked: false,
            open: true,
        };
        parked.parked = db.execute(
            "UPDATE turns SET status='queued',paused=1,waiting_for=?,revision=revision+1 WHERE id=? AND status='running'",
            params![parked.delivery, parked.turn],
        )? == 1;
        db.execute(
            "INSERT INTO delegation_waits(id,turn,call_id,call,task,deadline,status,after_output,after_action) VALUES(?,?,?,?,?,?,'waiting',0,0)",
            params![parked.wait, parked.turn, string(a, "requestId"), json!({"function":{"name":"wait_task"}}).to_string(), parked.task, state.config.now() + (secs as i64) * 1000],
        )?;
        parked
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        let status = {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            authorize(state, &guard.connection, c, name, a)?;
            messaging::status(&guard.connection, turn, string(a, "taskId"))?
        };
        let timed_out = tokio::time::Instant::now() >= deadline;
        if ["done", "failed", "cancelled", "uncertain"].contains(&string(&status, "status"))
            || timed_out
        {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            parked.close(&guard.connection, !timed_out)?;
            let mut status = status;
            if timed_out {
                status["timedOut"] = json!(true);
            }
            return Ok(status);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// A turn parked by `wait_task` and its durable wait. Dropped before
/// [`Parked::close`] ran (the wait failed, panicked or the call was
/// dropped), it closes the wait as without a result.
struct Parked<'a> {
    state: &'a AppState,
    turn: String,
    task: String,
    delivery: String,
    wait: String,
    /// Whether this wait moved the turn from running to waiting.
    parked: bool,
    open: bool,
}

impl Parked<'_> {
    /// Ends the wait. While the turn's run goes on, the wait is removed and
    /// the turn is running again; `delivered` marks the task's result as
    /// handed to it. Once the run has stopped, the wait stays for
    /// `messaging::settle`, which resumes the turn when the task ends.
    fn close(&mut self, db: &Connection, delivered: bool) -> Result<()> {
        self.open = false;
        if !self.state.turns.live(&self.turn) {
            return Ok(());
        }
        db.execute("DELETE FROM delegation_waits WHERE id=?", [&self.wait])?;
        if delivered {
            db.execute(
                "UPDATE delegation_tasks SET wake_delivered=1 WHERE id=?",
                [&self.task],
            )?;
        }
        if self.parked {
            db.execute(
                "UPDATE turns SET status='running',paused=0,waiting_for=NULL,revision=revision+1 WHERE id=? AND status='queued' AND paused=1 AND (waiting_for=? OR waiting_for IS NULL)",
                params![self.turn, self.delivery],
            )?;
        }
        Ok(())
    }
}

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        let state = self.state;
        let closed = match state.database.lock() {
            Ok(guard) => self.close(&guard.connection, false).is_ok(),
            Err(_) => false,
        };
        if !closed {
            eprintln!("A wait for a delegated task could not be closed.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::test_support::Fixture;
    use futures_util::FutureExt;
    use rusqlite::OptionalExtension;

    type TestResult<T = ()> = crate::db::Result<T>;

    /// `root` is running and has delegated `task`, which its child turn is
    /// still working on. Returns the session `root` calls tools with.
    fn delegated(db: &Connection) -> TestResult<Value> {
        db.execute_batch(
            "UPDATE turns SET status='running' WHERE id='root';
             INSERT INTO turns(id,agent,text,status,created,parent) VALUES('child','agent','Sub task','running','2026-11-22','root');
             INSERT INTO agent_requests(id,turn,call_id,expects_reply) VALUES('request','root','call',1);
             INSERT INTO delegation_tasks(id,creator_turn,request,delivery,wait,created) VALUES('task','root','request','child',1,0);
             INSERT INTO mcp_server_tokens(id,token_hash,kind,name,agent,turn,scopes,created,request_digest)
               VALUES('session','hash','session','','agent','root','[]',0,'');",
        )?;
        Ok(db.query_row(
            "SELECT * FROM mcp_server_tokens WHERE id='session'",
            [],
            |row| {
                Ok(json!({"id": row.get::<_, String>("id")?, "kind": "session",
                "agent": row.get::<_, String>("agent")?, "turn": row.get::<_, String>("turn")?}))
            },
        )?)
    }

    /// `root`'s (status, paused, waiting_for) and whether a wait is open.
    fn root(db: &Connection) -> TestResult<(String, i64, Option<String>, bool)> {
        let (status, paused, waiting) = db.query_row(
            "SELECT status,paused,waiting_for FROM turns WHERE id='root'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let open = db
            .query_row(
                "SELECT 1 FROM delegation_waits WHERE turn='root' AND status='waiting'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        Ok((status, paused, waiting, open))
    }

    fn running() -> (String, i64, Option<String>, bool) {
        ("running".to_owned(), 0, None, false)
    }

    fn arguments() -> Value {
        json!({"taskId": "task", "timeoutSeconds": 5, "requestId": "wait-1"})
    }

    #[tokio::test]
    async fn a_wait_whose_check_fails_puts_its_turn_back() -> TestResult {
        let fixture = Fixture::open()?;
        fixture.run_here("root");
        let state = &fixture.state;
        let (c, turn) = {
            let guard = state.database.lock()?;
            let c = delegated(&guard.connection)?;
            guard
                .connection
                .execute("UPDATE mcp_server_tokens SET revoked=1", [])?;
            let turn = one(&guard.connection, "SELECT * FROM turns WHERE id='root'", [])
                .map_err(|failure| failure.message)?
                .ok_or("root")?;
            (c, turn)
        };
        let waited = wait(state, &c, "wait_task", &arguments(), &turn).await;
        assert!(waited.is_err(), "{waited:?}");
        let guard = state.database.lock()?;
        let db = &guard.connection;
        assert_eq!(root(db)?, running());
        // The run is still going: when the task ends, the turn must not be
        // queued to start a second time.
        db.execute("UPDATE turns SET status='done' WHERE id='child'", [])?;
        crate::turns::messaging::settle(state, db).map_err(|failure| failure.message)?;
        assert_eq!(root(db)?, running());
        Ok(())
    }

    #[tokio::test]
    async fn a_wait_that_is_dropped_puts_its_turn_back() -> TestResult {
        let fixture = Fixture::open()?;
        fixture.run_here("root");
        let state = &fixture.state;
        let (c, turn) = {
            let guard = state.database.lock()?;
            let c = delegated(&guard.connection)?;
            let turn = one(&guard.connection, "SELECT * FROM turns WHERE id='root'", [])
                .map_err(|failure| failure.message)?
                .ok_or("root")?;
            (c, turn)
        };
        let waited = wait(state, &c, "wait_task", &arguments(), &turn).now_or_never();
        assert!(waited.is_none(), "the task is still running: {waited:?}");
        assert_eq!(root(&state.database.lock()?.connection)?, running());
        Ok(())
    }

    #[tokio::test]
    async fn a_wait_whose_run_stopped_stays_for_its_resume() -> TestResult {
        let fixture = Fixture::open()?;
        fixture.run_here("root");
        let state = &fixture.state;
        let (c, turn) = {
            let guard = state.database.lock()?;
            let c = delegated(&guard.connection)?;
            let turn = one(&guard.connection, "SELECT * FROM turns WHERE id='root'", [])
                .map_err(|failure| failure.message)?
                .ok_or("root")?;
            (c, turn)
        };
        let args = arguments();
        let mut waiting = Box::pin(wait(state, &c, "wait_task", &args, &turn));
        assert!((&mut waiting).now_or_never().is_none());
        state.turns.cancel("root");
        drop(waiting);
        let guard = state.database.lock()?;
        assert_eq!(
            root(&guard.connection)?,
            ("queued".to_owned(), 1, Some("child".to_owned()), true)
        );
        Ok(())
    }
}
