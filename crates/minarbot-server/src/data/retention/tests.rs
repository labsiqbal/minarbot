use super::*;
use crate::data::tests::setup_seeded_board;
use serde_json::Value;

type TestResult = crate::db::Result<()>;

/// 2026-12-15T00:00Z.
const NOW: i64 = 1_797_292_800_000;

async fn no_pause() {}

fn count(db: &Connection, sql: &str) -> crate::db::Result<i64> {
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

/// The values of a one-column query, as text, sorted.
fn column(db: &Connection, sql: &str) -> crate::db::Result<Vec<String>> {
    let mut values = db
        .prepare(sql)?
        .query_map([], |row| {
            Ok(match row.get_ref(0)? {
                rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                other => other.as_str().unwrap_or_default().to_owned(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    values.sort();
    Ok(values)
}

/// A thread's page as an open conversation first reads it.
fn page(env: &crate::data::tests::TestEnv, db: &Connection) -> crate::db::Result<Value> {
    crate::data::history::read(&env.1, db, "threads", "th-rout", &[])
        .map_err(|failure| failure.message.into())
}

/// What changed in the thread since `cursor`.
fn delta(
    env: &crate::data::tests::TestEnv,
    db: &Connection,
    cursor: &str,
) -> crate::db::Result<Value> {
    crate::data::history::read(
        &env.1,
        db,
        "threads",
        "th-rout",
        &[("after".to_owned(), cursor.to_owned())],
    )
    .map_err(|failure| failure.message.into())
}

/// A done turn from October with everything its row shows and every kind of
/// row the rules shed, an interrupted turn whose partial reply still shows,
/// and a turn done ten minutes ago.
const HISTORY: &str = "
INSERT INTO turns(id,agent,thread,text,reply,status,created,started_at,stopped_at) VALUES
  ('old-done','kira','th-rout','Ask','The whole answer','done','2026-10-01T10:00:00.000Z','2026-10-01T10:00:00.000Z','2026-10-01T10:01:00.000Z'),
  ('old-stopped','kira','th-rout','Ask again',NULL,'interrupted','2026-10-01T11:00:00.000Z','2026-10-01T11:00:00.000Z','2026-10-01T11:01:00.000Z'),
  ('new-done','kira','th-rout','Ask now','Fresh answer','done','2026-12-14T23:50:00.000Z','2026-12-14T23:50:00.000Z','2026-12-14T23:50:30.000Z');
INSERT INTO provider_calls(seq,turn,agent,model,origin,purpose,status,created,finished,input_tokens,output_tokens,total_tokens) VALUES
  (901,'old-done','kira','sonnet','harness','completion','received','2026-10-01T10:00:00.000Z','2026-10-01T10:01:00.000Z',11,7,18),
  (902,'old-stopped','kira','sonnet','harness','completion','interrupted','2026-10-01T11:00:00.000Z','2026-10-01T11:01:00.000Z',NULL,NULL,NULL),
  (903,'new-done','kira','sonnet','harness','completion','received','2026-12-14T23:50:00.000Z','2026-12-14T23:50:30.000Z',11,7,18);
INSERT INTO provider_streams(call,text) VALUES(901,'The whole answer'),(902,'Half an ans'),(903,'Fresh answer');
INSERT INTO provider_stream_segments(call,ordinal,id,kind,text,state,final,revision,started,finished) VALUES
  (901,0,'text-0','text','Looking first','',0,3,'2026-10-01T10:00:01.000Z','2026-10-01T10:00:02.000Z'),
  (901,1,'tool-s1','tool','Read','done',0,3,'2026-10-01T10:00:02.000Z','2026-10-01T10:00:03.000Z'),
  (901,2,'text-2','text','The whole answer','',1,3,'2026-10-01T10:00:03.000Z','2026-10-01T10:01:00.000Z'),
  (902,0,'text-0','text','Half an ans','',0,1,'2026-10-01T11:00:01.000Z','2026-10-01T11:00:02.000Z'),
  (903,0,'text-0','text','Fresh answer','',1,1,'2026-12-14T23:50:01.000Z','2026-12-14T23:50:30.000Z');
INSERT INTO harness_steps(turn,id,name,state) VALUES('old-done','s1','Read','done');
INSERT INTO turn_step_diagnostics(turn,id,started,finished,arguments,result,failed) VALUES
  ('old-done','s1','2026-10-01T10:00:02.000Z','2026-10-01T10:00:03.000Z','{\"file_path\":\"src/main.rs\"}','fn main() {}',0);
INSERT INTO workspace_checkpoints(agent,turn,directory,ref,hash,state,created) VALUES('kira','old-done','/tmp/project','refs/minarbot/checkpoints/old-done','0123456789abcdef0123456789abcdef01234567','done',1790000000000);
INSERT INTO mcp_server_tokens(id,token_hash,kind,name,agent,turn,scopes,created,request_digest,revoked) VALUES
  ('session-old','hash-old','session','','kira','old-done','[]',1790000000000,'',1790000060000),
  ('session-new','hash-new','session','','kira','new-done','[]',1797292200000,'',1797292230000),
  ('session-live','hash-live','session','','kira','new-done','[]',1797292200000,'',NULL);
INSERT INTO dispatch_commands(id,request,result) VALUES
  ('old-done','{}','{\"id\":\"old-done\"}'),('new-done','{}','{\"id\":\"new-done\"}'),('gone-turn','{}','{}');
INSERT INTO agent_reply_captures(turn) VALUES('old-done'),('old-stopped'),('new-done');
";

fn seed(db: &Connection) -> TestResult {
    crate::mcp::initialize(db).map_err(|failure| failure.message)?;
    crate::push::initialize(db).map_err(|failure| failure.message)?;
    db.execute_batch(HISTORY)?;
    Ok(())
}

#[test]
fn no_rule_prunes_a_table_a_conversation_page_reads() {
    let page_tables = crate::data::changes::turn_change_tables();
    for rule in RULES {
        assert!(
            !page_tables.contains(&rule.table),
            "{} is read by conversation pages: pruning it would note turns as changed",
            rule.table
        );
        assert!(rule.lifetime > 0, "{}", rule.table);
    }
}

#[tokio::test]
async fn pruning_leaves_every_page_as_it_was_and_wakes_nobody() -> TestResult {
    let env = setup_seeded_board()?;
    let state = &env.1;
    state.events.watch(&state.database)?;
    let (before, cursor, revision) = {
        let guard = state.database.lock()?;
        seed(&guard.connection)?;
        let before = page(&env, &guard.connection)?;
        let cursor = delta(&env, &guard.connection, "")?["cursor"].clone();
        let revision = count(
            &guard.connection,
            "SELECT coalesce(max(revision),0) FROM turn_changes",
        )?;
        (before, cursor, revision)
    };
    let mut changes = state.events.subscribe();

    let report = pass(&state.database, NOW, no_pause).await;

    assert!(changes.try_recv().is_err(), "pruning announced a change");
    assert_eq!(
        report.removed,
        [
            ("provider_streams", 1),
            ("mcp_server_tokens", 1),
            ("dispatch_commands", 2),
            ("agent_reply_captures", 1)
        ]
    );
    let guard = state.database.lock()?;
    let db = &guard.connection;
    assert_eq!(page(&env, db)?, before, "a page changed");
    let since = delta(&env, db, cursor.as_str().unwrap_or_default())?;
    assert_eq!(since["turns"], serde_json::json!([]), "{since}");
    assert_eq!(since["cursor"], cursor);
    assert_eq!(
        count(db, "SELECT coalesce(max(revision),0) FROM turn_changes")?,
        revision
    );
    // What a page or a turn that runs again still reads stays.
    assert_eq!(
        column(db, "SELECT call FROM provider_streams")?,
        ["902", "903"]
    );
    assert_eq!(
        column(db, "SELECT id FROM mcp_server_tokens")?,
        ["session-live", "session-new"]
    );
    assert_eq!(
        column(db, "SELECT id FROM dispatch_commands")?,
        ["new-done"]
    );
    assert_eq!(
        column(db, "SELECT turn FROM agent_reply_captures")?,
        ["new-done", "old-stopped"]
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM turn_step_diagnostics WHERE turn='old-done'"
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_question_waiting_for_months_keeps_its_push_mark() -> TestResult {
    let env = setup_seeded_board()?;
    let state = &env.1;
    let month = 30 * DAY;
    {
        let guard = state.database.lock()?;
        let db = &guard.connection;
        crate::push::initialize(db).map_err(|failure| failure.message)?;
        // `t-ask` waits for the owner to answer `q1`.
        assert_eq!(
            count(
                db,
                "SELECT count(*) FROM conversation_attention WHERE kind||':'||turn||':'||request='question:t-ask:q1'"
            )?,
            1
        );
        db.execute(
            "INSERT INTO push_events(key,created) VALUES('question:t-ask:q1',?1),('question:t-old:q9',?1),('finished:t-old',?1),('finished:t-direct',?2)",
            [NOW - 2 * month, NOW - DAY],
        )?;
    }

    let report = pass(&state.database, NOW, no_pause).await;

    assert_eq!(report.removed, [("push_events", 2)]);
    let guard = state.database.lock()?;
    assert_eq!(
        column(&guard.connection, "SELECT key FROM push_events")?,
        ["finished:t-direct", "question:t-ask:q1"]
    );
    Ok(())
}

#[tokio::test]
async fn pruning_takes_small_steps_and_a_second_pass_writes_nothing() -> TestResult {
    let env = setup_seeded_board()?;
    let state = &env.1;
    let spent = 2 * BATCH + 7;
    {
        let guard = state.database.lock()?;
        let db = &guard.connection;
        crate::mcp::initialize(db).map_err(|failure| failure.message)?;
        db.execute(
            "WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO mcp_server_tokens(id,token_hash,kind,name,scopes,created,request_digest,revoked)
             SELECT 'spent-'||i,'hash-'||i,'session','','[]',?2,'',?2 FROM n",
            [spent, NOW - 2 * DAY],
        )?;
        let rule = RULES
            .iter()
            .find(|rule| rule.table == "mcp_server_tokens")
            .ok_or("no token rule")?;
        assert_eq!(prune(db, rule, NOW)?, BATCH as usize);
    }
    let mut pauses = 0;
    let report = pass(&state.database, NOW, || {
        pauses += 1;
        no_pause()
    })
    .await;
    assert_eq!(
        report.removed,
        [("mcp_server_tokens", (spent - BATCH) as usize)]
    );
    // Every hold after the first waits its turn.
    assert_eq!(pauses, report.holds - 1);
    assert!(report.holds > (spent / BATCH) as usize);

    // Nothing left: the next pass commits nothing anyone could see.
    let path = state.config.database.clone();
    let other = Connection::open(&path)?;
    let version = |db: &Connection| -> crate::db::Result<i64> {
        Ok(db.pragma_query_value(None, "data_version", |row| row.get(0))?)
    };
    let seen = version(&other)?;
    let changes = state.database.lock()?.connection.total_changes();
    let again = pass(&state.database, NOW, no_pause).await;
    assert_eq!(again.removed, []);
    assert_eq!(again.returned, 0);
    assert_eq!(state.database.lock()?.connection.total_changes(), changes);
    assert_eq!(version(&other)?, seen, "a pass with nothing to do wrote");
    Ok(())
}

#[tokio::test]
async fn a_new_database_returns_free_pages_and_an_old_one_is_not_rewritten() -> TestResult {
    let directory = std::env::temp_dir().join(format!("minarbot-upkeep-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory)?;
    let old = directory.join("old.sqlite");
    {
        // A database from a release before incremental vacuuming.
        let made = Connection::open(&old)?;
        minarbot_launcher::data_format::adopt(&made)?;
        made.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE kept(value TEXT)")?;
    }
    let old = crate::db::open(&old, false, 0)?;
    let mode = |db: &Connection| -> crate::db::Result<i64> {
        Ok(db.pragma_query_value(None, "auto_vacuum", |row| row.get(0))?)
    };
    assert_eq!(mode(&old.connection)?, 0);
    let new = crate::db::open(&directory.join("new.sqlite"), false, 0)?;
    assert_eq!(mode(&new.connection)?, 2);
    let limit: i64 = new
        .connection
        .pragma_query_value(None, "journal_size_limit", |row| row.get(0))?;
    assert_eq!(limit, 16 * 1024 * 1024);
    new.connection.execute_batch(
        "CREATE TABLE bulk(value BLOB);
         WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<3000)
         INSERT INTO bulk SELECT randomblob(3000) FROM n;
         DELETE FROM bulk;",
    )?;
    let free = |db: &Connection| -> crate::db::Result<i64> {
        Ok(db.pragma_query_value(None, "freelist_count", |row| row.get(0))?)
    };
    let freed = free(&new.connection)?;
    assert!(freed > 2 * SLACK_PAGES, "{freed} free pages");
    let shared = Shared::new(new);
    let report = pass(&shared, NOW, no_pause).await;
    assert_eq!(report.returned, freed - SLACK_PAGES);
    // Each hold returns up to `VACUUM_PAGES`, plus the holds that prune.
    let pages = freed - SLACK_PAGES;
    let vacuums = (pages + VACUUM_PAGES - 1) / VACUUM_PAGES;
    assert!(
        report.holds as i64 <= vacuums + RULES.len() as i64 + 2,
        "{} holds for {pages} pages",
        report.holds
    );
    assert_eq!(free(&shared.lock()?.connection)?, SLACK_PAGES);
    drop(shared);
    drop(old);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
