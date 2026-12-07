use super::test_support::{checked, Fixture};
use super::*;

type TestResult = crate::db::Result<()>;

#[tokio::test]
async fn antigravity_routes_to_the_preassigned_owner_without_a_provider() -> TestResult {
    let fixture = Fixture::antigravity()?;
    let (turn, profile) = {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        let db = &guard.connection;
        db.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES('other','Other','','');
             INSERT INTO channels(id,name,instructions,lead) VALUES('room','Room','','agent');
             INSERT INTO channel_members VALUES('room','agent'),('room','other');
             UPDATE turns SET channel='room',routing='pending' WHERE id='root';",
        )?;
        (
            checked(one(db, "SELECT * FROM turns WHERE id='root'", []))?.ok_or("No turn")?,
            checked(data::agents::read(db, "agent"))?,
        )
    };
    checked(routing::route(&fixture.state, "root", &turn, &profile).await)?;
    let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
    let turn = checked(one(
        &guard.connection,
        "SELECT agent,status,routing,error FROM turns WHERE id='root'",
        [],
    ))?
    .ok_or("No turn")?;
    assert_eq!(
        turn,
        json!({"agent":"agent","status":"queued","routing":"assigned","error":null})
    );
    Ok(())
}

#[tokio::test]
async fn antigravity_keeps_previous_compaction_without_a_provider() -> TestResult {
    let fixture = Fixture::antigravity()?;
    {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        guard.connection.execute_batch(
            "UPDATE turns SET seq=1000 WHERE id='root';
             WITH RECURSIVE history(seq) AS (VALUES(1) UNION ALL SELECT seq+1 FROM history WHERE seq<42)
             INSERT INTO turns(seq,id,agent,text,status,reply,created)
                 SELECT seq,'history-'||seq,'agent','Earlier request','done','Earlier answer','2026-11-22' FROM history;
             INSERT INTO compactions VALUES('agents:agent','original',1,'Prior summary');",
        )?;
    }
    let summary = checked(compaction::run(&fixture.state, "root").await)?.ok_or("No compaction")?;
    assert_eq!(summary["summary"], "Prior summary");
    let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
    let attempt = checked(one(
        &guard.connection,
        "SELECT status FROM compaction_attempts WHERE turn='root'",
        [],
    ))?
    .ok_or("No attempt")?;
    assert_eq!(attempt["status"], "skipped");
    assert!(!checked(exists(
        &guard.connection,
        "SELECT 1 FROM provider_calls",
        []
    ))?);
    Ok(())
}

#[tokio::test]
async fn antigravity_reflect_returns_evidence_without_a_provider() -> TestResult {
    let fixture = Fixture::antigravity()?;
    {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        guard.connection.execute_batch(
            "INSERT INTO memory_units(bank,origin,source_id,kind,text,source)
             VALUES('agents:agent','retained','fact','world','The database is SQLite.','{}');",
        )?;
    }
    let answer = checked(
        memory::tool(
            &fixture.state,
            &json!({"id":"root","agent":"agent"}),
            "reflect",
            &json!({"query":"SQLite"}),
        )
        .await,
    )?;
    assert_eq!(answer["evidence"][0]["text"], "The database is SQLite.");
    assert_eq!(answer["answer"], provider::BACKGROUND_UNAVAILABLE);
    Ok(())
}
