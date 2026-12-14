use super::test_support::{checked, Fixture};
use super::*;

type TestResult = crate::db::Result<()>;

#[tokio::test]
async fn antigravity_routes_to_the_preassigned_owner_without_a_provider() -> TestResult {
    let fixture = Fixture::antigravity()?;
    let turn = {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        let db = &guard.connection;
        db.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES('other','Other','','');
             INSERT INTO channels(id,name,instructions,lead) VALUES('room','Room','','agent');
             INSERT INTO channel_members VALUES('room','agent'),('room','other');
             UPDATE turns SET channel='room',routing='pending',status='queued' WHERE id='root';",
        )?;
        checked(one(db, "SELECT * FROM turns WHERE id='root'", []))?.ok_or("No turn")?
    };
    checked(routing::route(&fixture.state, "root", &turn).await)?;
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
             WITH RECURSIVE history(seq) AS (VALUES(1) UNION ALL SELECT seq+1 FROM history WHERE seq<62)
             INSERT INTO turns(seq,id,agent,text,status,reply,created)
                 SELECT seq,'history-'||seq,'agent','Earlier request','done','Earlier answer','2026-11-22' FROM history;
             INSERT INTO compactions VALUES('agents:agent','original',1,'Prior summary');",
        )?;
    }
    let summary = checked(compaction::run(&fixture.state, "root").await)?
        .summary
        .ok_or("No compaction")?;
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

/// Gives the root turn to a new Antigravity agent `agent` with `count`
/// earlier done turns.
fn earlier_turns(fixture: &Fixture, agent: &str, count: i64) -> TestResult {
    let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
    let db = &guard.connection;
    db.execute(
        "INSERT INTO agents(id,name,model,instructions,provider_instance) VALUES(?,'Agent','model','','agy')",
        [agent],
    )?;
    db.execute("UPDATE turns SET seq=1000,agent=? WHERE id='root'", [agent])?;
    db.execute(
        "WITH RECURSIVE history(seq) AS (VALUES(1) UNION ALL SELECT seq+1 FROM history WHERE seq<?2)
         INSERT INTO turns(seq,id,agent,text,status,reply,created)
             SELECT seq,'history-'||seq,?1,'Earlier request','done','Earlier answer','2026-11-22' FROM history",
        rusqlite::params![agent, count],
    )?;
    Ok(())
}

fn summary_attempted(fixture: &Fixture) -> crate::db::Result<bool> {
    let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
    checked(exists(
        &guard.connection,
        "SELECT 1 FROM compaction_attempts WHERE turn='root'",
        [],
    ))
}

#[tokio::test]
async fn summaries_wait_for_a_whole_batch_past_the_window() -> TestResult {
    let fixture = Fixture::antigravity()?;
    earlier_turns(&fixture, &uuid::Uuid::new_v4().to_string(), 59)?;
    let history = checked(compaction::run(&fixture.state, "root").await)?;
    assert!(!summary_attempted(&fixture)?);
    // The turns past the window still go whole until a batch is due.
    assert_eq!(history.turns, compaction::HISTORY);

    let fixture = Fixture::antigravity()?;
    earlier_turns(&fixture, &uuid::Uuid::new_v4().to_string(), 60)?;
    checked(compaction::run(&fixture.state, "root").await)?;
    assert!(summary_attempted(&fixture)?);
    Ok(())
}

#[tokio::test]
async fn a_saved_session_that_holds_the_turns_needs_no_summary() -> TestResult {
    let fixture = Fixture::antigravity()?;
    let agent = uuid::Uuid::new_v4().to_string();
    earlier_turns(&fixture, &agent, 80)?;
    {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        let db = &guard.connection;
        let turn = checked(one(db, "SELECT * FROM turns WHERE id='root'", []))?.ok_or("No turn")?;
        let workspace =
            checked(super::harness::workspace(&fixture.state, db, &turn))?.ok_or("No workspace")?;
        checked(crate::harness::initialize(db))?;
        db.execute(
            "INSERT INTO harness_sessions VALUES(?,'direct','antigravity',?,'saved')",
            rusqlite::params![agent, workspace.directory.to_str()],
        )?;
        db.execute(
            "INSERT INTO harness_session_context SELECT 'saved','turn:'||id FROM turns WHERE id<>'root'",
            [],
        )?;
    }
    let history = checked(compaction::run(&fixture.state, "root").await)?;
    assert!(!summary_attempted(&fixture)?);
    // Should the session be lost, its replacement gets every turn.
    assert_eq!(history.turns, compaction::HELD_HISTORY);

    // A session that misses one of the turns gets the summary.
    {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        guard.connection.execute(
            "DELETE FROM harness_session_context WHERE key='turn:history-1'",
            [],
        )?;
    }
    let history = checked(compaction::run(&fixture.state, "root").await)?;
    assert!(summary_attempted(&fixture)?);
    assert_eq!(history.turns, compaction::HISTORY);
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

#[test]
fn delegated_subtasks_inherit_project_threads_and_readonly_tool_gates() -> TestResult {
    let fixture = Fixture::open()?;
    let project_dir = std::env::temp_dir().join(format!("minarbot-proj-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&project_dir)?;
    let folder = project_dir.canonicalize()?.to_string_lossy().into_owned();
    let editor_id = uuid::Uuid::new_v4().to_string();
    let reader_id = uuid::Uuid::new_v4().to_string();
    let project_id = uuid::Uuid::new_v4().to_string();
    let parent_thread = uuid::Uuid::new_v4().to_string();
    let section_channel = uuid::Uuid::new_v4().to_string();
    let section_turn = uuid::Uuid::new_v4().to_string();

    {
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        let db = &guard.connection;
        db.execute(
            "INSERT INTO agents(id,name,model,instructions) VALUES(?,'Editor','model','')",
            [&editor_id],
        )?;
        db.execute(
            "INSERT INTO agents(id,name,model,instructions) VALUES(?,'Reader','model','')",
            [&reader_id],
        )?;
        db.execute(
            "INSERT INTO local_projects(id,name,description,channel,created,updated) VALUES(?,'Proj','',?,1,1)",
            [&project_id, &section_channel],
        )?;
        db.execute(
            "INSERT INTO channels(id,name,instructions,lead,project) VALUES(?,'general','','agent',?)",
            [&section_channel, &project_id],
        )?;
        db.execute(
            "INSERT INTO local_project_folders(project,directory) VALUES(?,?)",
            [&project_id, &folder],
        )?;
        for (member, write) in [("agent", 1i64), (&editor_id, 1), (&reader_id, 0)] {
            db.execute(
                "INSERT INTO local_project_members(project,agent,write) VALUES(?,?,?)",
                params![&project_id, member, write],
            )?;
            db.execute(
                "INSERT INTO channel_members(channel,agent) VALUES(?,?)",
                params![&section_channel, member],
            )?;
        }
        db.execute(
            "INSERT INTO threads(id,agent,name) VALUES(?,'agent','Project conversation')",
            [&parent_thread],
        )?;
        db.execute(
            "INSERT INTO local_project_threads(thread,project,folder) VALUES(?,?,?)",
            [&parent_thread, &project_id, &folder],
        )?;
        db.execute(
            "UPDATE turns SET thread=?,status='running' WHERE id='root'",
            [&parent_thread],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,channel,text,status,created) VALUES(?,'agent',?,'Section task','running','2026-11-22')",
            [&section_turn, &section_channel],
        )?;

        // 1) Delegate from project thread to Can edit member.
        let parent = checked(one(db, "SELECT * FROM turns WHERE id='root'", []))?.ok_or("root")?;
        let call = json!({"id":"call-edit","function":{"name":"delegate_task"}});
        let editor_res = checked(messaging::run(
            &fixture.state,
            db,
            &parent,
            &call,
            &json!({"agent": editor_id, "task": "Implement landing page"}),
        ))?;
        let editor_delivery = db.query_row(
            "SELECT delivery FROM delegation_tasks WHERE id=?",
            [string(&editor_res, "taskId")],
            |r| r.get::<_, String>(0),
        )?;
        let editor_turn = checked(one(
            db,
            "SELECT * FROM turns WHERE id=?",
            [&editor_delivery],
        ))?
        .ok_or("editor turn")?;
        let editor_ws = checked(tools::workspace(&fixture.state, db, &editor_turn))?
            .ok_or("editor workspace")?;
        assert_eq!(editor_ws.directory.to_string_lossy(), folder);
        assert!(editor_ws.write);

        // 2) Delegate from project section channel to Read only member -> inherits default folder + write:false.
        let sec_parent = checked(one(db, "SELECT * FROM turns WHERE id=?", [&section_turn]))?
            .ok_or("section turn")?;
        let call_ro = json!({"id":"call-ro","function":{"name":"delegate_task"}});
        let reader_res = checked(messaging::run(
            &fixture.state,
            db,
            &sec_parent,
            &call_ro,
            &json!({"agent": reader_id, "task": "Review landing page"}),
        ))?;
        let reader_delivery = db.query_row(
            "SELECT delivery FROM delegation_tasks WHERE id=?",
            [string(&reader_res, "taskId")],
            |r| r.get::<_, String>(0),
        )?;
        let reader_turn = checked(one(
            db,
            "SELECT * FROM turns WHERE id=?",
            [&reader_delivery],
        ))?
        .ok_or("reader turn")?;
        let reader_ws = checked(tools::workspace(&fixture.state, db, &reader_turn))?
            .ok_or("reader workspace")?;
        assert_eq!(reader_ws.directory.to_string_lossy(), folder);
        assert!(!reader_ws.write);

        // Read-only project member still withholds git commit/branch mutations while
        // workspace file tools fail closed with 403 at execution (per pd_local_projects).
        let offered = checked(tools::offered(&fixture.state, db, &reader_turn))?;
        let names: Vec<&str> = offered
            .iter()
            .map(|t| string(&t["function"], "name"))
            .collect();
        assert!(names.contains(&"read_workspace_file"));
        assert!(!names.contains(&"git_commit"));
        assert!(!names.contains(&"git_create_branch"));
    }

    let _ = std::fs::remove_dir_all(&project_dir);
    Ok(())
}

/// The scheduler looks for queued turns that may start on every pass while
/// one waits, so the look must not cost more as the agent's history grows.
#[test]
fn choosing_queued_turns_reads_no_history() -> TestResult {
    let directory = std::env::temp_dir().join(format!("minarbot-queued-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory)?;
    let database = crate::db::open(&directory.join("queued.sqlite"), false, 0)?;
    crate::initialize_local(&database)?;
    let db = &database.connection;
    db.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES('agent','Agent','model','');
         INSERT INTO turns(id,agent,text,status,created) VALUES('waiting','agent','Next','queued','2026-12-02');",
    )?;
    let history = |count: i64| {
        db.execute(
            "WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO turns(id,agent,text,reply,status,created)
               SELECT 'done-'||(SELECT count(*) FROM turns)||'-'||i,'agent','Ask','Answer','done','2026-12-01' FROM n",
            [count],
        )
    };
    let steps = || -> crate::db::Result<(usize, i32)> {
        let mut statement = db.prepare(QUEUED)?;
        let queued = statement.query_map([], |_| Ok(()))?.count();
        Ok((
            queued,
            statement.get_status(rusqlite::StatementStatus::VmStep),
        ))
    };
    history(100)?;
    let (queued, short) = steps()?;
    assert_eq!(queued, 1);
    history(3000)?;
    let (queued, long) = steps()?;
    assert_eq!(queued, 1);
    assert_eq!(long, short, "choosing read more turns as the history grew");
    drop(database);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
